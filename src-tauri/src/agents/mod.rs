//! Watching the coding agents on this PC (Claude Code, Codex, Gemini CLI,
//! Copilot CLI, Cursor, Windsurf, OpenCode): the PC stays awake while any of
//! them works, and when one finishes or needs you a notification drops from
//! the top of the screen saying which, where Aevalsistant puts its own and
//! looking the same. Clicking it, or Alt+Tab while it shows, jumps to that
//! agent's window. Ported from Aevalsistant.
//!
//! Nothing here runs until the person turns it on: connecting agents edits
//! their config files (`specs`), so it is theirs to decide. Hook calls
//! arrive from `hook` over a named pipe; `sessions` keeps them; this
//! file wires them to the power request, the notification window and
//! Settings.
//!
//! The rest of what Aevalsistant does sits beside it. Agents ask for things
//! from the shell (`cli`, answered through `cmd`): to keep the PC awake past
//! their turn (`holds`), to put it to sleep (`power`), to show a
//! notification. Apps the person picks count as work while they are open
//! (`apps`), the time worked is added up (`worktime`), and each
//! notification has its chime (`sound`).
//!
//! Nothing ticks while there is nothing to look after: the `agents-tick`
//! thread exists only while a notification is up, a countdown runs, or
//! there are sessions, holds or watched apps to look over.

mod chats;
pub mod hook;
pub mod ipc;
mod native;
mod power;
pub mod sessions;
pub mod specs;
mod splice;

// Aevalsistant's core: the command line, holds, watched apps, time worked
// and the chimes.
mod apps;
pub mod cli;
mod cmd;
mod holds;
mod sound;
mod worktime;

// L4: Freebuff's threads, the note for agents in CLAUDE.md, taking over
// from Aevalsistant, and what an uninstall undoes.
mod freebuff;
mod guide;
mod takeover;
pub mod uninstall;

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Once, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use parking_lot::{Condvar, Mutex};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use self::apps::WatchedApp;
use self::holds::Holds;
use self::power::{Countdown, PowerKind};
use self::sessions::{CardKind, CardRequest, HookEvent, Session, SessionBook, TranscriptProbe};
use crate::capture::{self, PxRect};
use crate::desktop::win;
use crate::shell::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};
use crate::state::Rect;

/// The notification's window.
pub const LABEL: &str = "agents";
/// The card is 420 wide, as Aevalsistant's (Toast.cs, ToastArt.W). The
/// native window is the card itself, so it is that wide. DIPs.
const CARD_WIDTH: f64 = 420.0;
/// How far below the top of the work area the card hangs, DIPs.
const CARD_TOP: f64 = 16.0;
/// The countdown runs only while the person is at the keyboard.
const AWAY_AFTER_MS: u64 = 20_000;
/// How often a notification's countdown is moved on while one is up.
const TICK_MS: u64 = 250;
/// How often sessions, holds and watched apps are looked over while any of
/// them is at work.
const SWEEP_MS: u64 = 5_000;
/// The same look while nothing is at work: sessions that are idle, and
/// watched apps that may open. Once a minute: an agent that starts work
/// says so through its hook and wakes the look at once, so this pace is
/// only for what never says anything (an app opening, an idle agent's
/// terminal closing), and neither needs noticing within seconds. A PC
/// with watching on and nothing running is left alone in between.
const QUIET_SWEEP_MS: u64 = 60_000;
/// How often a notification is looked at while nobody is at the keyboard:
/// its countdown is paused then, so there is little to do.
const AWAY_TICK_MS: u64 = 1_000;
/// After the person calls off a sleep, restart or shutdown, agents are
/// refused another for this long.
const CANCEL_COOLDOWN_MS: u64 = 5 * 60_000;
/// How long a lid setting that could not be changed is left alone before
/// it is tried again.
const LID_RETRY: Duration = Duration::from_secs(300);
/// How many hook calls are read at once; more than this are dropped.
const MAX_HOOK_CALLS: usize = 16;
/// No notification goes sooner than this, whatever Settings says.
const MIN_CARD_MS: u64 = 5_000;
/// The app's offer to turn watching on waits longer for its answer.
const OFFER_MS: u64 = 20_000;
/// A Stop hook can fire a moment before the reply is on disk.
const SNIPPET_WAIT_MS: u64 = 300;
/// Rows under the head, subagents included: a handful of sessions with
/// what they started. The rest are counted.
const MAX_ROWS: usize = 12;
/// Sessions the tray menu lists, as many as Aevalsistant's; the rest are
/// counted.
pub const TRAY_ROWS: usize = 14;
const TAIL_BYTES: u64 = 256 * 1024;
/// How long after the last agent stops a PC with its lid shut goes to sleep.
const LID_SLEEP_AFTER_MS: u64 = 60_000;
/// The time worked is written to the settings file this often while it
/// changes, and when the app quits.
const TIME_SAVE_MS: u64 = 60_000;
/// `minTurn` 0 to 3: a turn shorter than this gets no "finished"
/// notification.
const MIN_TURN_MS: [u64; 4] = [0, 60_000, 300_000, 900_000];
/// `remindAfter` 0 to 2: how long an agent waits on you before it says so
/// again.
const REMIND_MS: [u64; 3] = [120_000, 300_000, 600_000];
/// How often the agents' hooks are checked again: agents installed since,
/// or hooks another tool rewrote.
const RESYNC_EVERY: Duration = Duration::from_secs(600);

/// `agents` in aevaleron.json.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Prefs {
    /// Watch coding agents at all. Off until the person turns it on.
    pub enabled: bool,
    /// Agent ids switched off one by one.
    pub agents_off: Vec<String>,
    /// Also watch the Claude and ChatGPT desktop apps (`chats`).
    pub chats: bool,
    pub keep_awake: bool,
    pub display_on: bool,
    pub lid_awake: bool,
    /// `scheme|ac|dc` while the lid override is in effect, so a crash is
    /// repaired on the next start.
    pub lid_saved: String,
    pub notify_done: bool,
    pub notify_background_done: bool,
    pub notify_needs_you: bool,
    pub notify_background_needs_you: bool,
    pub sound: bool,
    pub expand_on_hover: bool,
    pub alt_tab: bool,
    /// 0 short, 1 normal, 2 long.
    pub card_time: u8,
    /// List subagents and child sessions under their session.
    pub show_children: bool,
    /// The one-time offer to turn this on has been shown.
    pub offered: bool,
    /// No notification about the window you are already looking at.
    pub notify_away: bool,
    /// No "finished" notification for a turn shorter than this: 0 any
    /// length, 1 a minute, 2 five minutes, 3 fifteen.
    pub min_turn: u8,
    /// Say it again when an agent has waited on you for a while.
    pub remind: bool,
    /// After how long: 0 two minutes, 1 five, 2 ten.
    pub remind_after: u8,
    /// 0 Glass, 1 Marimba, 2 Bell, 3 Harp, 4 Blip.
    pub sound_style: u8,
    /// 0 Quiet, 1 Soft, 2 Normal, 3 Loud, 4 Max.
    pub volume: u8,
    /// Apps that count as work while they are open.
    pub watch_apps: Vec<WatchedApp>,
    pub watch_apps_on: bool,
    /// Agents may keep the PC awake past their turn (`--awake`).
    pub agent_awake: bool,
    /// Agents may put the PC to sleep (`--sleep`).
    pub agent_sleep: bool,
    /// Agents may restart the PC or shut it down.
    pub agent_power: bool,
    /// A sleep, restart or shutdown an agent asks for may also go ahead
    /// while nobody is at the keyboard to cancel it.
    pub agent_power_away: bool,
    /// "Finished" notifications are left to the agent, which sends its own.
    pub agent_decides: bool,
    /// Keep the note in `~/.claude/CLAUDE.md` that tells agents all this.
    pub agent_guide: bool,
    /// Also watch Freebuff.
    pub freebuff: bool,
    /// This app has taken over from Aevalsistant.
    pub taken_over: bool,
    /// This app's section is, or may be, in `~/.claude/CLAUDE.md`. While
    /// it never was, a start with the guide off does not open that file.
    pub guide_written: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            enabled: false,
            agents_off: Vec::new(),
            chats: false,
            keep_awake: true,
            display_on: false,
            lid_awake: false,
            lid_saved: String::new(),
            notify_done: true,
            notify_background_done: false,
            notify_needs_you: true,
            notify_background_needs_you: true,
            sound: true,
            expand_on_hover: true,
            alt_tab: true,
            card_time: 1,
            show_children: true,
            offered: false,
            notify_away: false,
            min_turn: 0,
            remind: false,
            remind_after: 1,
            sound_style: 0,
            volume: 2,
            watch_apps: apps::defaults(),
            watch_apps_on: true,
            agent_awake: true,
            agent_sleep: true,
            agent_power: false,
            agent_power_away: false,
            agent_decides: false,
            agent_guide: true,
            freebuff: true,
            taken_over: false,
            guide_written: false,
        }
    }
}

impl Prefs {
    /// Whether a card should show for this request. Background cards also
    /// need their parent setting on, a short turn can be left without one,
    /// and what an agent sends itself shows unless notifications are off
    /// altogether.
    pub fn wants(&self, r: &CardRequest) -> bool {
        if r.kind != CardKind::Info && r.from_agent {
            return self.notify_done || self.notify_needs_you;
        }
        match r.kind {
            CardKind::Info => true,
            CardKind::NeedsYou => {
                self.notify_needs_you && (!r.background || self.notify_background_needs_you)
            }
            CardKind::Done => {
                let least = MIN_TURN_MS[usize::from(self.min_turn.min(3))];
                let short = least > 0 && r.turn_ms > 0 && r.turn_ms < least;
                self.notify_done && (!r.background || self.notify_background_done) && !short
            }
        }
    }

    /// How long a card stays up while you are at the keyboard.
    pub fn card_ms(&self, kind: CardKind) -> u64 {
        let normal: u64 = match kind {
            CardKind::NeedsYou => 10_000,
            CardKind::Info => 5_000,
            CardKind::Done => 8_000,
        };
        match self.card_time {
            0 => normal * 6 / 10,
            2 => normal * 7 / 4,
            _ => normal,
        }
    }

    /// The one choice Settings shows for three switches: 0 always, 1 only
    /// when an agent needs you, 2 the agent decides, 3 never.
    pub fn notify_mode(&self) -> usize {
        if !self.notify_needs_you && !self.notify_done {
            3
        } else if !self.notify_done && self.agent_decides {
            2
        } else if !self.notify_done {
            1
        } else {
            0
        }
    }

    pub fn set_notify_mode(&mut self, mode: usize) {
        self.notify_done = mode == 0;
        self.notify_needs_you = mode != 3;
        self.agent_decides = mode == 2;
    }

    /// The settings as they are kept: every choice inside its range, and
    /// the watched apps tidy.
    fn tidied(mut self) -> Prefs {
        self.card_time = self.card_time.min(2);
        self.min_turn = self.min_turn.min(3);
        self.remind_after = self.remind_after.min(2);
        self.sound_style = self.sound_style.min(4);
        self.volume = self.volume.min(4);
        self.watch_apps = apps::tidy(std::mem::take(&mut self.watch_apps));
        self
    }
}

/// The app's own bookkeeping, which Settings cannot write.
const OWN_KEYS: [&str; 4] = ["lidSaved", "offered", "takenOver", "guideWritten"];

/// `now` with the fields of `patch` Settings may change. `notifyMode` (0 to
/// 3) stands for the three switches behind that one choice.
fn merged(now: &Prefs, patch: &Value) -> Prefs {
    let (Ok(Value::Object(mut all)), Some(patch)) = (serde_json::to_value(now), patch.as_object())
    else {
        return now.clone();
    };
    for (k, v) in patch {
        if !OWN_KEYS.contains(&k.as_str()) && all.contains_key(k) {
            all.insert(k.clone(), v.clone());
        }
    }
    let Ok(mut next) = serde_json::from_value::<Prefs>(Value::Object(all)) else {
        return now.clone();
    };
    if let Some(mode) = patch.get("notifyMode").and_then(Value::as_u64) {
        if mode <= 3 {
            next.set_notify_mode(mode as usize);
        }
    }
    next.tidied()
}

/// The settings as last read or written, so they are parsed once per
/// change and not on every look.
fn cached() -> &'static Mutex<Option<Prefs>> {
    static C: OnceLock<Mutex<Option<Prefs>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

/// The settings as the store holds them. None before the store is open.
fn stored() -> Option<Prefs> {
    let store = crate::store::try_get()?;
    let p: Prefs = store
        .raw("agents")
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    Some(p.tidied())
}

pub fn prefs() -> Prefs {
    let mut kept = cached().lock();
    if let Some(p) = kept.as_ref() {
        return p.clone();
    }
    match stored() {
        Some(p) => {
            *kept = Some(p.clone());
            p
        }
        // Before the store is open, and in unit tests: nothing is kept.
        None => Prefs::default(),
    }
}

/// One change to the settings in `slot`: read (`load` when nothing is
/// kept yet), changed and written (`save`) under the slot's lock, so two
/// changes made at once never lose each other's. Returns the settings
/// before and after.
fn update_in(
    slot: &Mutex<Option<Prefs>>,
    load: impl FnOnce() -> Option<Prefs>,
    save: impl FnOnce(&Prefs),
    change: impl FnOnce(&mut Prefs),
) -> (Prefs, Prefs) {
    let mut kept = slot.lock();
    let before = match kept.as_ref() {
        Some(p) => p.clone(),
        None => match load() {
            Some(p) => p,
            // Nothing to read from: nothing is kept either.
            None => {
                let before = Prefs::default();
                let mut after = before.clone();
                change(&mut after);
                return (before, after);
            }
        },
    };
    let mut after = before.clone();
    change(&mut after);
    if after != before {
        save(&after);
    }
    *kept = Some(after.clone());
    (before, after)
}

/// Every write of the settings goes through here: the hook pipe, the
/// command pipe, the tick thread and Settings all change them, and a
/// write that read its copy a moment earlier would put back what another
/// had just changed (the saved lid setting, most of all). `change` must
/// not read the settings itself.
fn update_prefs(change: impl FnOnce(&mut Prefs)) -> (Prefs, Prefs) {
    let save = |p: &Prefs| {
        if let Some(store) = crate::store::try_get() {
            store.set_raw("agents", json!(p));
        }
    };
    update_in(cached(), stored, save, change)
}

/// What a notification on the queue is, beyond its words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    /// An agent's news, or the app's own.
    Plain,
    /// The app's offer to turn agent watching on: a click opens Settings.
    Offer,
    /// The countdown to a sleep, restart or shutdown: a click calls it off.
    Power,
}

/// A notification waiting its turn. The newest ready one is on screen; the
/// others come back when it is withdrawn (Aevalsistant's queue).
struct Pending {
    id: u64,
    card: CardRequest,
    role: Role,
    /// False while the reply is read from the transcript.
    ready: bool,
}

/// The notification window while it is up.
struct Up {
    elapsed: u64,
    total: u64,
    /// The page has measured it and the window is up.
    placed: bool,
    /// The display it went up on, kept until it goes.
    spot: Option<Spot>,
    /// What the page was last sent, so an unchanged notification is not
    /// sent again.
    sent: String,
    /// When the countdown was last moved on.
    ticked: Option<Instant>,
}

/// A display's work area in physical pixels, and its scale.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Spot {
    work: Rect,
    scale: f64,
}

struct State {
    book: SessionBook,
    awake: power::Awake,
    pending: Vec<Pending>,
    next_id: u64,
    up: Option<Up>,
    hover: bool,
    /// `Prefs::alt_tab`, kept here so the keyboard hook never reads the
    /// store.
    alt_tab: bool,
    /// Why an agent's hooks could not be written, by agent id.
    errors: HashMap<&'static str, String>,
    /// What the tray menu was last asked to show.
    tray: TrayView,
    /// Agents keeping the PC awake past their own turn.
    holds: Holds,
    /// The watched apps that are open.
    open: apps::Open,
    time: worktime::TimeLog,
    /// When the time worked was last written to the settings file, and
    /// what was written, so a change made elsewhere is noticed.
    time_saved: u64,
    time_written: Value,
    /// A sleep, restart or shutdown that is counting down.
    countdown: Option<Countdown>,
    /// Why the lid setting could not be changed.
    lid_problem: String,
    /// When changing the lid setting may be tried again after it failed.
    lid_retry: Option<Instant>,
    /// When the countdown to a sleep, restart or shutdown was last moved
    /// on.
    count_ticked: Option<Instant>,
    /// When the person last called such a countdown off.
    power_cancelled: Option<u64>,
    /// An agent was connected during this run: its sessions that were
    /// already open do not report yet.
    fresh: bool,
    /// An update is waiting for a busy agent or a notification.
    holding_update: bool,
}

impl State {
    fn new() -> State {
        State {
            book: SessionBook::default(),
            awake: power::Awake::new(),
            pending: Vec::new(),
            next_id: 0,
            up: None,
            hover: false,
            alt_tab: true,
            errors: HashMap::new(),
            tray: TrayView::default(),
            holds: Holds::default(),
            open: apps::Open::default(),
            time: worktime::TimeLog::default(),
            time_saved: 0,
            time_written: Value::Null,
            countdown: None,
            lid_problem: String::new(),
            lid_retry: None,
            count_ticked: None,
            power_cancelled: None,
            fresh: false,
            holding_update: false,
        }
    }
}

fn state() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(State::new()))
}

static APP: OnceLock<AppHandle> = OnceLock::new();

/// The app is on its way out: the lid setting has been put back and the
/// PC may sleep again, and nothing that arrives now takes either back.
static QUITTING: AtomicBool = AtomicBool::new(false);

fn quitting() -> bool {
    QUITTING.load(SeqCst)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// A test profile or a CI check never touches the real agents' hooks, and
/// never shares the pipe with the real app.
fn out_of_bounds() -> bool {
    [
        "AEVAL_USERDATA",
        "AEVAL_SMOKE",
        "AEVAL_SHOT",
        "AEVAL_CAPTURE_CHECK",
        "AEVAL_DESKTOP_CHECK",
    ]
    .iter()
    .any(|k| std::env::var_os(k).is_some())
}

/// Starts following the lid, once, when agent watching is first on in this
/// run. While it is off nothing asks where the lid is.
fn watch_lid_once() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        if power::has_lid() {
            power::watch_lid();
        }
    });
}

/// Called once from the app's setup.
pub fn setup(app: &AppHandle) {
    if out_of_bounds() || APP.set(app.clone()).is_err() {
        return;
    }
    let p = prefs();
    {
        let mut st = state().lock();
        st.alt_tab = p.alt_tab;
        let stored = stored_time();
        st.time = worktime::TimeLog::from_json(&stored);
        st.time_written = stored;
    }
    // A lid override left behind by a crash or a power cut.
    if !p.lid_saved.is_empty() && power::restore_lid(&p.lid_saved) {
        update_prefs(|p| p.lid_saved.clear());
    }
    crate::shell::async_runtime::spawn(serve());
    // The commands agents run from a shell, beside the hook pipe.
    crate::shell::async_runtime::spawn(cmd::serve(cmd::pipe_name(), Arc::new(on_command)));
    chats::set(p.enabled && p.chats);
    // L4: Freebuff and the note in CLAUDE.md follow the settings too.
    guide::follow(&p);
    if p.enabled {
        watch_lid_once();
        sync_soon();
        resync_later();
        // Watched apps that are already open.
        kick();
    } else if !p.offered {
        offer_later();
    }
}

// -------------------------------------------------------------------- pipe

fn pipe(first: bool) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeServer> {
    let mut options = tokio::net::windows::named_pipe::ServerOptions::new();
    options.first_pipe_instance(first);
    cmd::secured(&options, &hook::pipe_name())
}

/// Takes hook calls for the life of the app. Each connection is one
/// envelope, read on its own task, so a slow client never holds the next.
async fn serve() {
    let mut server = match pipe(true) {
        Ok(s) => s,
        Err(e) => {
            crate::crash::write("agents-pipe", &e.to_string());
            return;
        }
    };
    loop {
        let connected = server.connect().await.is_ok();
        let next = loop {
            match pipe(false) {
                Ok(s) => break s,
                Err(_) => tokio::time::sleep(Duration::from_secs(1)).await,
            }
        };
        let client = std::mem::replace(&mut server, next);
        if !connected {
            continue;
        }
        // Each call holds memory and a wait: past this many at once the
        // newest is dropped, and its agent carries on without us.
        static CALLS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(MAX_HOOK_CALLS);
        if let Ok(slot) = CALLS.try_acquire() {
            crate::shell::async_runtime::spawn(async move {
                read_one(client).await;
                drop(slot);
            });
        }
    }
}

/// Where hook calls go once read: one thread takes them in the order they
/// arrived, so a permission prompt is never applied after the stop that
/// followed it. The thread waits on the channel and costs nothing between
/// calls.
fn events() -> &'static std::sync::mpsc::Sender<String> {
    static TX: OnceLock<std::sync::mpsc::Sender<String>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        let _ = std::thread::Builder::new()
            .name("agents-events".into())
            .spawn(move || {
                while let Ok(text) = rx.recv() {
                    let _ = crate::crash::guard("agents-event", || on_envelope(&text));
                }
            });
        tx
    })
}

async fn read_one(mut client: tokio::net::windows::named_pipe::NamedPipeServer) {
    use tokio::io::AsyncReadExt;
    let mut buf = Vec::new();
    let read = async {
        let mut chunk = [0u8; 16 * 1024];
        // The client reads its stdin before it writes, then closes.
        while let Ok(n) = client.read(&mut chunk).await {
            if n == 0 || buf.len() > (8 << 20) {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(10), read).await;
    let text = String::from_utf8_lossy(&buf).into_owned();
    let _ = events().send(text);
}

fn on_envelope(text: &str) {
    if let Some(e) = HookEvent::from_envelope(text) {
        on_event(&e);
    }
}

/// One hook event: the session book, the power request, and a card when the
/// event calls for one.
fn on_event(e: &HookEvent) {
    let p = prefs();
    // A chat sample that was under way when chat watching was switched off.
    if !p.enabled || (e.agent == "chat" && !p.chats) || quitting() {
        return;
    }
    let now = now_ms();
    let request = {
        let mut st = state().lock();
        // The time up to now belongs to what was at work before this event.
        credit(&mut st, now);
        st.book.apply(e, now)
    };
    refresh_power(&p);
    // A new prompt or the end of a session: its news is old.
    if e.name == "UserPromptSubmit" || e.name == "SessionEnd" {
        withdraw(&e.session_id, &p);
    }
    match request {
        Some(card) if wanted(&p, &card) => enqueue(card, Role::Plain, &p),
        _ => refresh_card(&p),
    }
    sync_tray();
    note_update_hold();
    kick();
}

/// Whether a window is the one in front. Never for no window.
fn in_front(hwnd: i64) -> bool {
    hwnd != 0 && native::root(native::foreground()) == hwnd
}

/// Whether the settings let this card show: its kind is wanted, and with
/// "not when I am already looking" its window is not the one in front.
fn wanted(p: &Prefs, card: &CardRequest) -> bool {
    cmd::unwanted(p, card, in_front(card.hwnd)).is_none()
}

// ---------------------------------------------------------------- commands

/// One command from an agent's shell (`cli`): the answer it prints, and
/// what follows from it here.
fn on_command(text: &str) -> String {
    crate::crash::guard("agents-command", || command(text))
        .unwrap_or_else(|| "Refused: the command ran into an error.".to_string())
}

fn command(text: &str) -> String {
    let Some(req) = cmd::Request::from_json(text) else {
        return "Refused: not an agent command.".to_string();
    };
    if quitting() {
        return "Refused: Aevaleron is closing.".to_string();
    }
    // The installer asks a running copy to close before it replaces the
    // exe, instead of ending every process of that name.
    if req.action == "quit" {
        if let Some(app) = APP.get() {
            // An update that was waiting is not started beside the
            // installer that is asking.
            crate::updater::installer_took_over();
            let app = app.clone();
            std::thread::spawn(move || app.exit(0));
        }
        return "Closing.".to_string();
    }
    let p = prefs();
    let now = now_ms();
    let front = native::root(native::foreground());
    let present = native::idle_ms() < AWAY_AFTER_MS && !native::locked();
    let (answer, counting) = {
        let mut guard = state().lock();
        let st = &mut *guard;
        // The time up to now belongs to what was at work before this.
        credit(st, now);
        let mut world = cmd::World {
            prefs: &p,
            book: &st.book,
            holds: &mut st.holds,
            open: &st.open,
            pending: st.countdown.as_ref().map(|c| c.kind),
            now,
            present,
            cancelled: st
                .power_cancelled
                .filter(|at| now.saturating_sub(*at) < CANCEL_COOLDOWN_MS),
        };
        let mut answer = cmd::answer(&req, &mut world, |hwnd| hwnd != 0 && hwnd == front);
        // The countdown and its card start under the same lock that found
        // nothing pending, so two requests cannot both start one.
        let counting = answer.countdown.take().map(|mut c| {
            st.next_id += 1;
            c.card = st.next_id;
            st.pending.push(Pending {
                id: c.card,
                card: power_card(&c),
                role: Role::Power,
                ready: true,
            });
            st.countdown = Some(c);
            st.count_ticked = None;
        });
        (answer, counting.is_some())
    };
    if answer.changed {
        refresh_power(&p);
    }
    if let Some(card) = answer.card {
        enqueue(card, Role::Plain, &p);
    }
    if counting {
        // The PC is about to go down: this one is always heard as urgent.
        if p.sound {
            sound::play(true, p.sound_style, p.volume);
        }
        show_top(true, &p);
    }
    sync_tray();
    kick();
    answer.reply
}

/// The card that counts down to a sleep, restart or shutdown.
fn power_card(c: &Countdown) -> CardRequest {
    let mut card = info(
        c.kind.card_title(),
        &format!(
            "{} asked for it. Press Esc or click this card to cancel.",
            asked_by(&c.agent, &c.label)
        ),
    );
    card.agent = c.agent.clone();
    card
}

/// Who asked, agent first and then the project: "Claude Code (rover)". A
/// folder name alone does not say that an agent is behind it.
fn asked_by(agent: &str, project: &str) -> String {
    if agent.is_empty() || agent == project {
        project.to_string()
    } else if project.is_empty() {
        agent.to_string()
    } else {
        format!("{agent} ({project})")
    }
}

/// The countdown is over. What is busy is looked at again, and the
/// settings: only then does the PC go.
fn power_due() {
    let p = prefs();
    let (c, busy) = {
        let mut st = state().lock();
        let Some(c) = st.countdown.take() else {
            return;
        };
        st.pending.retain(|x| x.id != c.card);
        let busy = cmd::blockers(
            &st.book,
            &st.open,
            &p.watch_apps,
            &st.holds,
            c.pid,
            c.pid_start,
            c.asker.as_deref(),
            Some(&c.hold),
        );
        (c, busy)
    };
    let allowed = p.enabled
        && match c.kind {
            PowerKind::Sleep => p.agent_sleep,
            PowerKind::Restart | PowerKind::Shutdown => p.agent_power,
        };
    let note = if !allowed {
        // Switched off in Settings while it counted down.
        Some(cancelled(c.kind))
    } else {
        let before = || {
            // Whatever waited under the countdown is old news after it.
            hide_card();
            // Only now does the asker's own hold go: until here it kept
            // the PC from an ordinary idle sleep, which a refusal or a
            // cancel must not open the door to.
            state().lock().holds.release(&c.hold);
            if c.kind == PowerKind::Sleep {
                save_time(true);
            } else {
                // Windows may not give the app time to quit properly.
                on_exit();
            }
        };
        match power::at_expiry(c.kind, &busy, &power::Windows, before) {
            power::Expiry::Went => None,
            power::Expiry::Note(title, detail) => {
                // Windows refused: the app is not on its way out after all.
                QUITTING.store(false, SeqCst);
                Some(info(&title, &detail))
            }
        }
    };
    // The hold that went, and a PC that came back from sleep.
    refresh_power(&p);
    match note {
        Some(card) => enqueue(card, Role::Plain, &p),
        None => show_top(true, &p),
    }
    sync_tray();
}

/// A countdown that could not run: its card never came up, or nobody was
/// at the keyboard to see it. It is called off, and a note says so.
fn power_gave_up() {
    let kind = {
        let mut st = state().lock();
        let Some(c) = st.countdown.take() else {
            return;
        };
        st.pending.retain(|x| x.id != c.card);
        c.kind
    };
    crate::crash::write(
        "agents-power",
        "A countdown was called off: its card could not be shown to anyone.",
    );
    let note = info(
        &format!("Did not {}", kind.verb()),
        "Nobody was at this PC to cancel it, so it was called off.",
    );
    enqueue(note, Role::Plain, &prefs());
    sync_tray();
}

fn cancelled(kind: PowerKind) -> CardRequest {
    info("Cancelled", &format!("The {} was cancelled.", kind.word()))
}

/// Calls off a sleep, restart or shutdown that is counting down: a click
/// on its card, or the tray's "Cancel the sleep". False when none was.
pub fn cancel_power() -> bool {
    let kind = {
        let mut st = state().lock();
        let Some(c) = st.countdown.take() else {
            return false;
        };
        st.pending.retain(|x| x.id != c.card);
        // Asked again right away, an agent is refused for a while.
        st.power_cancelled = Some(now_ms());
        c.kind
    };
    enqueue(cancelled(kind), Role::Plain, &prefs());
    sync_tray();
    true
}

/// Esc, from the keyboard hook while a notification is up: calls off a
/// countdown whose card is on screen, which a click on the card also
/// does. It never waits (the hook must not), and the key is not taken
/// from the app it was typed in. False only when it could see there was
/// no countdown to call off; with the state busy the answer comes from
/// the worker, so the key is never lost to a tick or a hook call.
pub fn escape() -> bool {
    let seen = state().try_lock().map(|st| esc_cancels(&st));
    match esc_step(seen) {
        EscStep::Nothing => false,
        EscStep::Cancel => {
            std::thread::spawn(|| {
                let _ = crate::crash::guard("agents-escape", cancel_power);
            });
            true
        }
        EscStep::Recheck => {
            std::thread::spawn(|| {
                let _ = crate::crash::guard("agents-escape", || {
                    // `cancel_power` does not ask whether the card is
                    // shown, so that is asked again here, this time
                    // waiting for the state.
                    let shown = esc_cancels(&state().lock());
                    shown && cancel_power()
                });
            });
            true
        }
    }
}

/// Whether Esc has a countdown to call off: its card is the one on screen.
fn esc_cancels(st: &State) -> bool {
    let placed = st.up.as_ref().is_some_and(|u| u.placed);
    let counting = st.countdown.is_some() && top(st).is_some_and(|t| t.role == Role::Power);
    placed && counting
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum EscStep {
    /// The state was free and showed no countdown card.
    Nothing,
    /// The state was free and showed one.
    Cancel,
    /// The state was busy: look again off the hook's thread.
    Recheck,
}

fn esc_step(seen: Option<bool>) -> EscStep {
    match seen {
        Some(false) => EscStep::Nothing,
        Some(true) => EscStep::Cancel,
        None => EscStep::Recheck,
    }
}

/// Lets go of a hold from the tray or Settings, as `--awake off` does.
pub fn release_hold(key: &str) -> bool {
    let gone = state().lock().holds.release(key);
    if gone {
        refresh_power(&prefs());
        sync_tray();
        kick();
    }
    gone
}

// ------------------------------------------------------------------- chats

/// Whether a coding agent's hooks already report a busy session in this
/// window, so the chat watcher does not list it a second time.
fn hook_busy(hwnd: i64) -> bool {
    state().lock().book.hook_busy_in(hwnd)
}

/// Chat watching ended, by the setting or by itself: its sessions go, and
/// Settings hears why.
fn chats_stopped() {
    let had_any = state().lock().book.forget_agent("chat");
    if had_any {
        let p = prefs();
        refresh_power(&p);
        refresh_card(&p);
        sync_tray();
    }
    if let Some(app) = APP.get() {
        crate::windows::emit(app, crate::windows::SETTINGS, "agents:state", snapshot());
    }
}

// -------------------------------------------------------------- transcript

fn modified_ms(path: &str) -> Option<u64> {
    let at = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(at.duration_since(UNIX_EPOCH).ok()?.as_millis() as u64)
}

/// The whole lines in the last 256 KB of a transcript.
fn tail(path: &str) -> Vec<String> {
    let read = || -> std::io::Result<(Vec<u8>, u64)> {
        let mut f = std::fs::File::open(path)?;
        let len = f.metadata()?.len();
        let start = len.saturating_sub(TAIL_BYTES);
        f.seek(SeekFrom::Start(start))?;
        let mut buf = Vec::new();
        f.take(TAIL_BYTES).read_to_end(&mut buf)?;
        Ok((buf, start))
    };
    match read() {
        Ok((buf, start)) => sessions::tail_lines(&buf, start),
        Err(_) => Vec::new(),
    }
}

/// What a session last said, for a card whose hook did not carry it.
fn last_reply(session: Option<&str>) -> String {
    let path = session
        .and_then(|id| state().lock().book.get(id).map(|s| s.transcript.clone()))
        .unwrap_or_default();
    let reply = if path.is_empty() {
        String::new()
    } else {
        sessions::clean_snippet(&sessions::last_assistant_text(&tail(&path)))
    };
    if reply.is_empty() {
        "Ready for your next prompt.".to_string()
    } else {
        reply
    }
}

fn probe(s: &Session) -> Option<TranscriptProbe> {
    if s.agent != "claude" || s.transcript.is_empty() {
        return None;
    }
    let modified = modified_ms(&s.transcript)?;
    // The tail is read only when the file has been written since last time.
    let ends_in_interrupt =
        modified > s.transcript_seen && sessions::ends_in_interrupt(&tail(&s.transcript));
    Some(TranscriptProbe {
        modified,
        ends_in_interrupt,
    })
}

// ------------------------------------------------------------------- power

/// Nobody has touched the keyboard or the mouse for a while (the same
/// measure that pauses a card's countdown). For work that only matters
/// to someone looking at the screen.
pub fn nobody_here() -> bool {
    native::idle_ms() >= AWAY_AFTER_MS
}

/// How long since somebody touched the keyboard or the mouse.
pub fn idle_for() -> Duration {
    Duration::from_millis(native::idle_ms())
}

/// Whether anything is at work: a busy session, an open watched app, or an
/// agent's hold. Each of them keeps the PC awake, the screen on and the lid
/// from sleeping it, as the settings say.
fn active(st: &State, p: &Prefs) -> bool {
    p.enabled && (st.book.busy_count() > 0 || !st.open.is_empty() || !st.holds.is_empty())
}

/// The power request and the lid override follow whether anything is at
/// work.
fn refresh_power(p: &Prefs) {
    // One at a time: the hook pipe, the command pipe and the tick thread
    // all come here, and the lid setting must be read back as it was saved.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock();
    // On the way out the lid is back and the PC may sleep: a late hook
    // call must not take either again.
    if quitting() {
        return;
    }
    let busy = {
        let mut st = state().lock();
        let busy = active(&st, p);
        let keep = busy && p.keep_awake;
        st.awake.set(keep, keep && p.display_on);
        busy
    };
    let want_lid = busy && p.keep_awake && p.lid_awake;
    if want_lid {
        // Work again: a sleep that was waiting for its minute is off.
        power::cancel_lid_sleep();
    }
    // As it is now, not as the caller read it a moment ago.
    let saved = prefs().lid_saved;
    if want_lid && saved.is_empty() {
        if !power::has_lid() {
            return;
        }
        // A plan that refused (a policy locks it) refuses again: it is
        // left alone for a while, and a change in Settings tries at once.
        let wait = state().lock().lid_retry;
        if wait.is_some_and(|until| Instant::now() < until) {
            return;
        }
        let (problem, retry) = match power::override_lid() {
            Ok(saved) => {
                update_prefs(|p| p.lid_saved = saved);
                (String::new(), None)
            }
            Err(why) => (
                format!("The lid setting could not be changed: {why}"),
                Some(Instant::now() + LID_RETRY),
            ),
        };
        let mut st = state().lock();
        // Written down once, not at every try.
        if !problem.is_empty() && st.lid_problem != problem {
            crate::crash::write("agents-lid", &problem);
        }
        st.lid_problem = problem;
        st.lid_retry = retry;
    } else if !want_lid && !saved.is_empty() && power::restore_lid(&saved) {
        update_prefs(|p| p.lid_saved.clear());
        state().lock().lid_problem.clear();
        // The plan's own lid action only runs when the lid next moves. With
        // the lid already shut, the app carries it out a minute from now.
        let action = power::saved_action(&saved, power::on_battery());
        if let Some(how) = power::lid_plan(action, busy, power::lid_shut()) {
            sleep_later(how);
        }
    }
}

/// A minute after the last agent stopped with the lid shut: the sleep or
/// hibernate that closing the lid would have been. Checked again when the
/// minute is up, since the lid may have opened or an agent started.
fn sleep_later(how: power::LidSleep) {
    let token = power::plan_lid_sleep();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(LID_SLEEP_AFTER_MS));
        let _ = crate::crash::guard("agents-lid-sleep", || {
            let p = prefs();
            let check = power::LidCheck {
                on: p.enabled && p.keep_awake && p.lid_awake,
                busy: active(&state().lock(), &p),
                shut: power::lid_shut(),
                planned: power::lid_sleep_planned(token),
                in_use: native::idle_ms() < LID_SLEEP_AFTER_MS,
            };
            if power::lid_sleep_due(check) && !power::suspend(how) {
                crate::crash::write("agents-lid", "Windows refused to sleep.");
            }
        });
    });
}

// ------------------------------------------------------------- time worked

/// Credits the time since the last look to what was at work during it:
/// each kind of agent with a busy session, and each watched app that is
/// open. Called before anything changes who is at work.
fn credit(st: &mut State, now: u64) {
    let mut keys: Vec<String> = st
        .book
        .busy_agents()
        .into_iter()
        .map(worktime::agent_key)
        .collect();
    keys.extend(
        st.open
            .list()
            .iter()
            .map(|(name, _)| worktime::app_key(name)),
    );
    let step = st.time.tick(now, &worktime::today(), &keys);
    st.book.credit(step);
}

/// The time worked as the settings file holds it; null when it holds none.
fn stored_time() -> Value {
    crate::store::try_get()
        .and_then(|s| s.raw("agentsTime"))
        .unwrap_or(Value::Null)
}

/// Takes in a change to the stored time worked that was not made here
/// (taking over from Aevalsistant adds its times to the file), and keeps
/// what was credited here since the last save.
fn take_in_time() {
    if crate::store::try_get().is_none() {
        return;
    }
    let stored = stored_time();
    let mut guard = state().lock();
    let st = &mut *guard;
    if stored != st.time_written {
        st.time.rebase(&st.time_written, &stored);
        st.time_written = stored;
    }
}

/// Writes the time worked to the settings file when it has changed: once a
/// minute while it does, and at once with `now` (the app is quitting, the
/// PC is about to sleep, or nothing is left to look after).
fn save_time(now: bool) {
    let Some(store) = crate::store::try_get() else {
        return;
    };
    take_in_time();
    let log = {
        let mut st = state().lock();
        let at = now_ms();
        let due = now || at.saturating_sub(st.time_saved) >= TIME_SAVE_MS;
        if !due || !st.time.take_dirty() {
            return;
        }
        st.time_saved = at;
        let log = st.time.to_json();
        st.time_written = log.clone();
        log
    };
    store.set_raw("agentsTime", log);
}

/// What a time-worked key is called: the agent's name, or the app's label.
fn time_label(p: &Prefs, key: &str) -> String {
    if let Some(id) = key.strip_prefix("agent:") {
        let known = id == "freebuff" || id == "chat" || specs::ALL.iter().any(|a| a.id == id);
        if known {
            specs::name_of(id).to_string()
        } else {
            id.to_string()
        }
    } else if let Some(name) = key.strip_prefix("app:") {
        apps::label_of(&p.watch_apps, name)
    } else {
        key.to_string()
    }
}

/// `agents:time`: the time worked, for Settings. `day` is today's date;
/// today's column is empty when the log's day is an older one.
fn time_payload(p: &Prefs, log: &worktime::TimeLog, day: &str) -> Value {
    let current = log.day == day;
    let secs = |table: &std::collections::BTreeMap<String, u64>, key: &str| -> u64 {
        (table.get(key).copied().unwrap_or(0) + 500) / 1000
    };
    let mut keys: Vec<&String> = log.total.keys().chain(log.today.keys()).collect();
    keys.sort();
    keys.dedup();
    let rows: Vec<Value> = keys
        .into_iter()
        .map(|key| {
            json!({
                "key": key,
                "label": time_label(p, key),
                "kind": if key.starts_with("app:") { "app" } else { "agent" },
                "today": if current { secs(&log.today, key) } else { 0 },
                "total": secs(&log.total, key),
            })
        })
        .collect();
    let today = if current {
        worktime::summary(&log.today, |k| time_label(p, k))
    } else {
        String::new()
    };
    json!({
        "day": day,
        "todayText": today,
        "totalText": worktime::summary(&log.total, |k| time_label(p, k)),
        "rows": rows,
    })
}

fn time_now() -> Value {
    take_in_time();
    let p = prefs();
    let st = state().lock();
    time_payload(&p, &st.time, &worktime::today())
}

// ------------------------------------------------------------ notification

/// The rows under the notification's head, and how many more there are.
fn rows(book: &SessionBook, head: Option<&str>, nest: bool, now: u64) -> (Vec<Value>, usize) {
    let all = book.tree(head, nest);
    let more = all.len().saturating_sub(MAX_ROWS);
    let list = all
        .iter()
        .take(MAX_ROWS)
        .filter_map(|row| {
            let s = book.get(&row.session_id)?;
            let sub = row
                .subagent_id
                .as_ref()
                .and_then(|id| s.subagents.iter().find(|(k, _)| k == id));
            // A subagent's row goes to its session's window, since that is
            // where it runs.
            Some(match sub {
                Some((id, a)) => json!({
                    "session": s.id,
                    "subagent": id,
                    "depth": row.depth,
                    "name": Some(a.kind.as_str()).filter(|k| !k.is_empty()).unwrap_or("subagent"),
                    "place": "",
                    "state": "working",
                    "text": sessions::subagent_text(a, now),
                }),
                None => json!({
                    "session": s.id,
                    "depth": row.depth,
                    "name": s.project(),
                    "place": s.place(),
                    "state": sessions::state_of(s).as_str(),
                    "text": sessions::status_text(s, now),
                }),
            })
        })
        .collect();
    (list, more)
}

/// The notification on screen: the countdown to a sleep, restart or
/// shutdown while one runs, since nothing is more urgent; else the newest
/// one that is ready.
fn top_of(pending: &[Pending]) -> Option<&Pending> {
    let ready = || pending.iter().rev().filter(|p| p.ready);
    ready()
        .find(|p| p.role == Role::Power)
        .or_else(|| ready().next())
}

fn top(st: &State) -> Option<&Pending> {
    top_of(&st.pending)
}

/// Takes the notification that has had its turn (`seen`) off the queue,
/// and with it the finished-turn notices under it: the rows on the next
/// card already list those sessions. One that needs you is kept and comes
/// up next, as is a countdown, and one whose words are still being read.
fn settle(pending: &mut Vec<Pending>, seen: Option<u64>) {
    pending.retain(|x| {
        Some(x.id) != seen
            && (!x.ready || x.role == Role::Power || x.card.kind == CardKind::NeedsYou)
    });
}

/// The window a pending notification goes to: its session's newest window.
fn hwnd_of(st: &State, p: &Pending) -> i64 {
    p.card
        .session_id
        .as_deref()
        .and_then(|id| st.book.get(id))
        .map_or(p.card.hwnd, |s| s.hwnd)
}

/// Alt+Tab is taken over only when it would go somewhere new: with that
/// window already in front it stays the normal window switcher.
fn can_jump(hwnd: i64) -> bool {
    native::is_window(hwnd) && native::root(native::foreground()) != hwnd
}

/// `agents:card`: everything the page draws.
fn payload(st: &State, p: &Prefs) -> Value {
    let Some(top) = top(st).filter(|_| st.up.is_some()) else {
        return Value::Null;
    };
    let c = &top.card;
    let (list, more) = rows(&st.book, c.session_id.as_deref(), p.show_children, now_ms());
    // What a click on the head does.
    let action = match top.role {
        Role::Plain => "open",
        Role::Offer => "settings",
        Role::Power => "cancel",
    };
    let power = st
        .countdown
        .as_ref()
        .filter(|_| top.role == Role::Power)
        .map(|c| json!({ "kind": c.kind.word(), "due": c.due }));
    // Notifications that need you, waiting their turn under this one.
    let queued = st
        .pending
        .iter()
        .filter(|x| x.id != top.id && x.ready && x.card.kind == CardKind::NeedsYou)
        .count();
    json!({
        "kind": c.kind.as_str(),
        "title": c.title,
        "place": c.host,
        "detail": c.detail,
        "session": c.session_id,
        "altTab": p.alt_tab && can_jump(hwnd_of(st, top)),
        "expand": p.expand_on_hover,
        "rows": list,
        "more": more,
        "action": action,
        "power": power,
        "fromAgent": c.from_agent,
        // Who is behind the card, so one an agent wrote itself can say
        // "Claude Code" where it would say "agent's note".
        "agent": c.agent,
        "queued": queued,
    })
}

fn window(app: &AppHandle) -> Option<crate::shell::WebviewWindow> {
    if let Some(w) = app.get_webview_window(LABEL) {
        return Some(w);
    }
    let built =
        WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("renderer/agents.html".into()))
            .title("Aevaleron agents")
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
            .build();
    match built {
        Ok(w) => {
            let raw = capture::hwnd_of(&w);
            // Never takes the keyboard, and stays out of screenshots.
            win::tool_window(raw, true);
            capture::exclude_window(raw);
            // The shared window flags keep it that way. The window is
            // see-through and wider than the card by the card's shadow; the
            // page takes the mouse only while the pointer is on the card
            // (ui/cards.rs).
            let flags = crate::windows::flags::Meta::default();
            crate::windows::flags::adopt(app, &w, flags);
            crate::windows::flags::set_focusable(raw, false);
            Some(w)
        }
        Err(e) => {
            crate::crash::write("agents-card", &e.to_string());
            None
        }
    }
}

/// A new notification (Aevalsistant's Enqueue): it replaces any from the
/// same session and goes on top. One whose reply is still being written
/// waits a moment, unseen, and is read from the transcript then.
fn enqueue(card: CardRequest, role: Role, p: &Prefs) {
    let snippet = card.wants_snippet;
    let kind = card.kind;
    let id = {
        let mut st = state().lock();
        if let Some(sid) = card.session_id.clone() {
            st.pending
                .retain(|x| x.card.session_id.as_deref() != Some(sid.as_str()));
        }
        st.next_id += 1;
        let id = st.next_id;
        st.pending.push(Pending {
            id,
            card,
            role,
            ready: !snippet,
        });
        id
    };
    if snippet {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(SNIPPET_WAIT_MS));
            let _ = crate::crash::guard("agents-snippet", || fill_snippet(id));
        });
        return;
    }
    chime(kind, p);
    show_top(true, p);
}

/// The reply is on disk now: fill it in and show the notification, unless
/// it was withdrawn meanwhile.
fn fill_snippet(id: u64) {
    let session = {
        let st = state().lock();
        match st.pending.iter().find(|x| x.id == id) {
            Some(x) => x.card.session_id.clone(),
            None => return,
        }
    };
    let reply = last_reply(session.as_deref());
    let kind = {
        let mut st = state().lock();
        let Some(x) = st.pending.iter_mut().find(|x| x.id == id) else {
            return;
        };
        x.card.detail = reply;
        x.card.wants_snippet = false;
        x.ready = true;
        x.card.kind
    };
    let p = prefs();
    chime(kind, &p);
    show_top(true, &p);
}

/// The chime that comes with a card, in the style and at the volume
/// Settings has. The app's own messages are silent.
fn chime(kind: CardKind, p: &Prefs) {
    if p.sound && kind != CardKind::Info {
        sound::play(kind == CardKind::NeedsYou, p.sound_style, p.volume);
    }
}

/// Puts the notification whose turn it is up, or keeps it up with what
/// changed. `restart` starts its countdown again.
fn show_top(restart: bool, p: &Prefs) {
    let Some(app) = APP.get() else { return };
    let none = {
        let mut st = state().lock();
        let total = top(&st).map(|t| match t.role {
            Role::Offer => OFFER_MS,
            // The countdown's card stays for as long as the countdown.
            Role::Power => u64::MAX,
            Role::Plain => p.card_ms(t.card.kind).max(MIN_CARD_MS),
        });
        match total {
            None => true,
            Some(total) => {
                let up = st.up.get_or_insert(Up {
                    elapsed: 0,
                    total,
                    placed: false,
                    spot: None,
                    sent: String::new(),
                    ticked: None,
                });
                if restart {
                    up.elapsed = 0;
                    up.total = total;
                    up.ticked = None;
                }
                false
            }
        }
    };
    if none {
        // Nothing ready to show: the window goes, the queue stays.
        take_down();
        return;
    }
    // The countdown needs the tick thread, and an update waits.
    kick();
    note_update_hold();
    let a = app.clone();
    let p = p.clone();
    let _ = app.run_on_main_thread(move || {
        let _ = crate::crash::guard("agents-show", || {
            if window(&a).is_some() {
                send_card(&a, &p, false);
            }
        });
    });
}

/// Sends the notification on screen to the page (which answers with its
/// height), unless the page already has exactly that; `force` sends it
/// anyway (the page reloaded).
fn send_card(app: &AppHandle, p: &Prefs, force: bool) {
    let data = {
        let mut st = state().lock();
        let data = payload(&st, p);
        let text = data.to_string();
        match st.up.as_mut() {
            Some(up) if !data.is_null() && (force || up.sent != text) => {
                up.sent = text;
                data
            }
            _ => return,
        }
    };
    crate::windows::emit(app, LABEL, "agents:card", data);
}

/// The rows changed under a notification that is up.
fn refresh_card(p: &Prefs) {
    let Some(app) = APP.get() else { return };
    let placed = state().lock().up.as_ref().is_some_and(|u| u.placed);
    if placed {
        send_card(app, p, false);
    }
}

/// A session's news is old (a new prompt, or it ended): its notification
/// goes, and the one under it comes back.
fn withdraw(session: &str, p: &Prefs) {
    let (gone, left) = {
        let mut st = state().lock();
        let before = st.pending.len();
        st.pending
            .retain(|x| x.card.session_id.as_deref() != Some(session));
        (st.pending.len() != before, !st.pending.is_empty())
    };
    if !gone {
        return;
    }
    if left {
        show_top(false, p);
    } else {
        hide_card();
    }
}

/// The display under the pointer, as Aevalsistant picks it.
fn spot_now() -> Spot {
    let (x, y) = crate::windows::screen::cursor_px();
    let d = crate::windows::screen::matching_px(Rect::new(x, y, 1.0, 1.0));
    Spot {
        work: d.work_px,
        scale: d.scale,
    }
}

/// The window for a card `height` DIPs tall: centred on the work area, 16
/// DIPs below its top edge (so under a taskbar at the top), as
/// Aevalsistant's card hangs. Physical pixels.
fn place_px(spot: Spot, height: f64) -> PxRect {
    let width = (CARD_WIDTH * spot.scale).ceil();
    let x = spot.work.x + ((spot.work.width - width) / 2.0).trunc();
    let y = spot.work.y + (CARD_TOP * spot.scale).round();
    PxRect {
        x: x as i32,
        y: y as i32,
        width: width as i32,
        height: (height * spot.scale).ceil() as i32,
    }
}

/// The window for a card at `card`: larger by `margin` DIPs on every side,
/// where the card's shadow falls. The card stays where `place_px` put it.
fn with_margin(card: PxRect, margin: f64, scale: f64) -> PxRect {
    let m = (margin * scale).round() as i32;
    PxRect {
        x: card.x - m,
        y: card.y - m,
        width: card.width + 2 * m,
        height: card.height + 2 * m,
    }
}

/// `agents:size`: the page measured the notification (open, with its whole
/// message) and says how much room its shadow needs round it. The window
/// takes that size, with the card at the top of the display under the
/// pointer, and shows, without taking focus.
fn page_size(app: &AppHandle, p: &Value) -> Value {
    let height = p
        .get("height")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        .clamp(40.0, 900.0);
    let margin = p
        .get("margin")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        .clamp(0.0, 64.0);
    let Some(w) = app.get_webview_window(LABEL) else {
        return Value::Null;
    };
    let spot = {
        let mut st = state().lock();
        let Some(up) = st.up.as_mut() else {
            return Value::Null;
        };
        *up.spot.get_or_insert_with(spot_now)
    };
    win::place(&w, with_margin(place_px(spot, height), margin, spot.scale));
    let raw = capture::hwnd_of(&w);
    win::show_inactive(raw);
    win::raise(raw);
    if let Some(u) = state().lock().up.as_mut() {
        u.placed = true;
    }
    json!({ "ok": true })
}

/// `agents:pass`: the page says whether the pointer is off its card. The
/// page lets the mouse through its own window then (ui/cards.rs), so there
/// is nothing left to do here; still answered, as the page sends it.
fn page_pass() -> Value {
    json!({ "ok": true })
}

/// How long the window waits for the page to say `agents:hidden` before it
/// goes anyway. The card leaves over 220 ms and two frames; this only runs
/// out when the page cannot answer.
const HIDE_WAIT_MS: u64 = 600;

/// `agents:hidden`: the page has lifted the card away and painted the frame
/// without it, so the window can go with nothing on it.
fn page_hidden(app: &AppHandle) -> Value {
    // Unless another notification came up meanwhile.
    if state().lock().up.is_none() {
        if let Some(w) = app.get_webview_window(LABEL) {
            win::hide(capture::hwnd_of(&w));
        }
    }
    json!({ "ok": true })
}

/// Takes the notification down and forgets the queue, a countdown
/// included: agent watching was switched off, or the PC is going down.
fn hide_card() {
    {
        let mut st = state().lock();
        st.pending.clear();
        st.countdown = None;
    }
    take_down();
}

/// The notification on screen has had its turn: it ran out, was clicked or
/// was dismissed. It goes, and the next one that still matters comes up
/// (`settle`).
fn advance(p: &Prefs) {
    {
        let mut st = state().lock();
        let seen = top(&st).map(|t| t.id);
        settle(&mut st.pending, seen);
    }
    show_top(true, p);
}

/// `agents:dismiss`: a right click. The countdown's card has one meaning
/// for any click, which is to call it off.
fn dismiss() {
    let power = {
        let st = state().lock();
        top(&st).is_some_and(|t| t.role == Role::Power)
    };
    if power {
        cancel_power();
    } else {
        advance(&prefs());
    }
}

/// Takes the window down. The page lifts the card away first and says when
/// it is gone (`agents:hidden`); the window hides then.
fn take_down() {
    let Some(app) = APP.get() else { return };
    {
        let mut st = state().lock();
        if st.up.take().is_none() {
            return;
        }
        st.hover = false;
    }
    note_update_hold();
    crate::windows::emit(app, LABEL, "agents:hide", Value::Null);
    let a = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(HIDE_WAIT_MS));
        // Unless another notification came up meanwhile.
        if state().lock().up.is_some() {
            return;
        }
        let a2 = a.clone();
        let _ = a.run_on_main_thread(move || {
            if let Some(w) = a2.get_webview_window(LABEL) {
                win::hide(capture::hwnd_of(&w));
            }
        });
    });
}

/// The window a session lives in.
fn window_of(session: &str) -> i64 {
    let st = state().lock();
    st.book
        .get(session)
        .map(|s| s.hwnd)
        .or_else(|| {
            let p = st
                .pending
                .iter()
                .find(|x| x.card.session_id.as_deref() == Some(session))?;
            Some(p.card.hwnd)
        })
        .unwrap_or(0)
}

/// Brings a session's window to the front, as a click on its row does.
/// False when the window is gone.
pub fn jump(session: &str) -> bool {
    native::focus(window_of(session))
}

/// `agents:open`: a click on the head (no session) or on a row. The
/// notification has had its turn either way, then that window comes to the
/// front; the offer opens Settings, Agents instead, and a click on the
/// countdown calls it off.
fn open(p: &Value) -> Value {
    let session = p.get("session").and_then(Value::as_str);
    let (hwnd, role) = {
        let st = state().lock();
        let top = top(&st);
        let role = top.map_or(Role::Plain, |t| t.role);
        let hwnd = match session {
            Some(id) => st.book.get(id).map(|s| s.hwnd).unwrap_or_else(|| {
                let card = st
                    .pending
                    .iter()
                    .find(|x| x.card.session_id.as_deref() == Some(id));
                card.map_or(0, |x| x.card.hwnd)
            }),
            None => top.map_or(0, |t| hwnd_of(&st, t)),
        };
        (hwnd, role)
    };
    if role == Role::Power {
        // A row under the countdown goes to its window and the countdown
        // stays up; the head calls it off.
        return match session {
            Some(_) => json!({ "ok": native::focus(hwnd) }),
            None => json!({ "ok": cancel_power() }),
        };
    }
    if let Some(id) = session {
        // Going to a session answers whatever it had waiting.
        state()
            .lock()
            .pending
            .retain(|x| x.card.session_id.as_deref() != Some(id));
    }
    advance(&prefs());
    if role == Role::Offer && session.is_none() {
        if let Some(app) = APP.get() {
            crate::windows::open_settings(app, Some("sec-watch-agents"));
        }
        return json!({ "ok": true });
    }
    json!({ "ok": native::focus(hwnd) })
}

/// Alt+Tab while a notification with a window behind it is up: jump there.
/// Called from the keyboard hook, so it never waits; true swallows the key.
pub fn alt_tab() -> bool {
    let Some(st) = state().try_lock() else {
        return false;
    };
    let placed = st.up.as_ref().is_some_and(|u| u.placed);
    let hwnd = match top(&st) {
        Some(t) if placed && st.alt_tab => hwnd_of(&st, t),
        _ => 0,
    };
    drop(st);
    if !can_jump(hwnd) {
        return false;
    }
    std::thread::spawn(move || {
        advance(&prefs());
        native::focus(hwnd);
    });
    true
}

// -------------------------------------------------------------------- tick

/// What there is to look after over time, which sets how often the tick
/// thread looks, and whether there is such a thread at all.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Load {
    /// A notification is up or a countdown runs.
    card: bool,
    /// A session is busy, a watched app is open, or a hold is held.
    active: bool,
    /// Sessions are known, or watched apps may open.
    waiting: bool,
}

impl Load {
    fn of(st: &State, p: &Prefs) -> Load {
        Load {
            card: st.up.is_some() || st.countdown.is_some(),
            active: active(st, p),
            waiting: p.enabled
                && (!st.book.is_empty() || (p.watch_apps_on && apps::any_on(&p.watch_apps))),
        }
    }

    /// How often sessions, holds and watched apps are looked over. None
    /// when there are none.
    fn sweep_ms(self) -> Option<u64> {
        if self.active {
            Some(SWEEP_MS)
        } else if self.waiting {
            Some(QUIET_SWEEP_MS)
        } else {
            None
        }
    }

    /// How long until the next look. None when nothing is left to look
    /// after, and the thread ends.
    fn wait_ms(self, away: bool) -> Option<u64> {
        if self.card && away {
            // Its countdown is paused: a look a second is plenty.
            Some(AWAY_TICK_MS)
        } else if self.card {
            Some(TICK_MS)
        } else {
            self.sweep_ms()
        }
    }
}

struct Ticker {
    running: bool,
    /// Something changed since the thread last looked.
    kicked: bool,
}

fn ticker() -> &'static (Mutex<Ticker>, Condvar) {
    static T: OnceLock<(Mutex<Ticker>, Condvar)> = OnceLock::new();
    T.get_or_init(|| {
        let idle = Ticker {
            running: false,
            kicked: false,
        };
        (Mutex::new(idle), Condvar::new())
    })
}

/// Something changed that may need looking after over time: a notification
/// went up, a session started, a hold was taken, a setting changed. Starts
/// the tick thread when there is none, and wakes it when there is.
fn kick() {
    // Not in a test profile or a unit test, where nothing was set up.
    if APP.get().is_none() {
        return;
    }
    let (lock, wake) = ticker();
    let mut t = lock.lock();
    t.kicked = true;
    if t.running {
        wake.notify_one();
        return;
    }
    t.running = std::thread::Builder::new()
        .name("agents-tick".into())
        .spawn(tick_loop)
        .is_ok();
}

/// The notification's countdown and the look over sessions, holds and
/// watched apps, for as long as there is any of them. With none it ends,
/// and `kick` starts another when there is something again.
fn tick_loop() {
    let mut swept: Option<Instant> = None;
    loop {
        // A look that failed is tried again at the usual pace.
        let wait =
            crate::crash::guard("agents-tick", || tick(&mut swept)).unwrap_or(Some(SWEEP_MS));
        let (lock, wake) = ticker();
        let mut t = lock.lock();
        match wait {
            None if !t.kicked => {
                t.running = false;
                return;
            }
            None => {}
            Some(ms) if !t.kicked => {
                wake.wait_for(&mut t, Duration::from_millis(ms));
            }
            Some(_) => {}
        }
        t.kicked = false;
    }
}

/// One look. Returns how long to wait for the next, or None when there is
/// nothing left to look after.
fn tick(swept: &mut Option<Instant>) -> Option<u64> {
    let p = prefs();
    // Nobody at the keyboard, or the session is locked.
    let away = native::idle_ms() >= AWAY_AFTER_MS;
    let (expired, count, load) = {
        let mut st = state().lock();
        let hover = st.hover;
        let placed = st.up.as_ref().is_some_and(|u| u.placed);
        let power_on_top = top(&st).is_some_and(|t| t.role == Role::Power);
        // The countdown to a sleep, restart or shutdown runs on time that
        // was really spent with its card on screen in front of someone: a
        // clock that jumps, a card that never came up or an empty chair
        // must not let it through.
        let count = if st.countdown.is_some() {
            let now = Instant::now();
            let step = st
                .count_ticked
                .map_or(0, |last| now.duration_since(last).as_millis() as u64)
                .min(1_000);
            st.count_ticked = Some(now);
            let present = p.agent_power_away || !(away || native::locked());
            let shown = placed && power_on_top;
            st.countdown
                .as_mut()
                .map(|c| c.step(step, shown, present, now_ms()))
        } else {
            None
        };
        let expired = match st.up.as_mut() {
            Some(u) if u.placed => {
                let now = Instant::now();
                // The time since the last look, which a wait for something
                // else may have made long: a look counts a second at most.
                let step = u
                    .ticked
                    .map_or(0, |last| now.duration_since(last).as_millis() as u64)
                    .min(1_000);
                u.ticked = Some(now);
                // The countdown waits while the pointer is on the card and
                // while nobody is at the keyboard.
                if !hover && !away {
                    u.elapsed = u.elapsed.saturating_add(step);
                }
                u.elapsed >= u.total
            }
            _ => false,
        };
        (expired, count, Load::of(&st, &p))
    };
    match count {
        Some(power::Count::Due) => power_due(),
        Some(power::Count::GaveUp) => power_gave_up(),
        // The seconds on the card moved, or stood still.
        Some(_) => refresh_card(&p),
        None => {}
    }
    if expired {
        advance(&p);
    }
    if let Some(every) = load.sweep_ms() {
        let is_due = swept.is_none_or(|at| at.elapsed() >= Duration::from_millis(every));
        if is_due {
            *swept = Some(Instant::now());
            sweep();
            // The minutes in a row's text move on even when nothing else
            // does: the tray, and a notification that is up (sent only
            // when a row's time reads differently).
            sync_tray();
            refresh_card(&p);
            note_update_hold();
        }
    }
    // As things stand after this look.
    let load = Load::of(&state().lock(), &prefs());
    match load.wait_ms(away) {
        None => {
            // The thread is about to end: what was credited is written.
            save_time(true);
            None
        }
        Some(ms) => {
            // Not past the next look over sessions, when one is due sooner.
            let until_sweep = match (load.sweep_ms(), swept.as_ref()) {
                (Some(every), Some(at)) => every.saturating_sub(at.elapsed().as_millis() as u64),
                _ => ms,
            };
            Some(ms.min(until_sweep.max(50)))
        }
    }
}

/// One look over what moves by itself: sessions that ended without saying
/// so, holds that ran out, watched apps that opened or closed, agents that
/// have waited on you long enough to say so again, and the time worked.
fn sweep() {
    let p = prefs();
    if !p.enabled {
        return;
    }
    // The process list is read only when an app is watched, and before the
    // lock is taken.
    let open_now = if p.watch_apps_on && apps::any_on(&p.watch_apps) {
        apps::open_among(&p.watch_apps, &apps::running_names())
    } else {
        Vec::new()
    };
    if quitting() {
        return;
    }
    let now = now_ms();
    // Transcripts and the process list are read without the lock: the
    // card, the tray and every hook call wait on it, and a transcript on
    // a slow disk must not hold them up. What is to be looked at is
    // copied out first, and what was found is applied below.
    let (sessions, holds): (Vec<Session>, Vec<holds::Hold>) = {
        let st = state().lock();
        (
            st.book.all().into_iter().cloned().collect(),
            st.holds.all().to_vec(),
        )
    };
    let seen = Seen::look(&sessions, &holds);
    let (changed, dropped, left, reminders) = {
        let mut st = state().lock();
        // Before anything is taken off the books.
        credit(&mut st, now);
        let mut changed = !st.book.is_empty()
            && st.book.sweep(
                now,
                |s| seen.alive(s.pid, s.pid_start),
                |s| seen.probes.get(&s.id).copied().flatten(),
                |s, id| {
                    let key = (s.id.clone(), id.to_string());
                    seen.subagents.get(&key).copied().flatten()
                },
            );
        changed |= st.holds.sweep(now, |h| seen.alive(h.pid, h.pid_start));
        changed |= st.open.update(&open_now, now);
        let reminders = if p.remind {
            let every = REMIND_MS[usize::from(p.remind_after.min(2))];
            st.book.reminders(now, every)
        } else {
            Vec::new()
        };
        // Notifications for sessions that are gone go with them.
        let before = st.pending.len();
        let State { book, pending, .. } = &mut *st;
        pending.retain(|x| {
            x.card
                .session_id
                .as_deref()
                .is_none_or(|id| book.get(id).is_some())
        });
        (
            changed,
            pending.len() != before,
            !pending.is_empty(),
            reminders,
        )
    };
    if changed {
        refresh_power(&p);
    }
    if dropped && left {
        show_top(true, &p);
    } else if dropped {
        hide_card();
    } else if changed {
        refresh_card(&p);
    }
    for card in reminders {
        if wanted(&p, &card) {
            enqueue(card, Role::Plain, &p);
        }
    }
    save_time(false);
}

/// What one look found on disk and in the process list, read without the
/// state lock (`sweep`).
#[derive(Default)]
struct Seen {
    /// Whether an agent process still runs, by pid and start time.
    alive: HashMap<(u32, u64), bool>,
    /// A working session's transcript, by session id.
    probes: HashMap<String, Option<TranscriptProbe>>,
    /// When a subagent's transcript was last written, by session and
    /// subagent id.
    subagents: HashMap<(String, String), Option<u64>>,
}

impl Seen {
    fn look(sessions: &[Session], holds: &[holds::Hold]) -> Seen {
        let mut seen = Seen::default();
        let pids = sessions
            .iter()
            .map(|s| (s.pid, s.pid_start))
            .chain(holds.iter().map(|h| (h.pid, h.pid_start)));
        for (pid, start) in pids {
            if pid != 0 {
                seen.alive
                    .entry((pid, start))
                    .or_insert_with(|| native::is_alive(pid, start));
            }
        }
        for s in sessions {
            for (id, _) in &s.subagents {
                let wrote = s.subagent_transcript(id).and_then(|t| modified_ms(&t));
                seen.subagents.insert((s.id.clone(), id.clone()), wrote);
            }
            if s.working {
                seen.probes.insert(s.id.clone(), probe(s));
            }
        }
        seen
    }

    /// A process that appeared since the look counts as running: it is
    /// looked at next time.
    fn alive(&self, pid: u32, start: u64) -> bool {
        self.alive.get(&(pid, start)).copied().unwrap_or(true)
    }
}

// ------------------------------------------------------------------ update

/// Whether an update should wait: an agent is at work, or a notification
/// is on screen. Open watched apps and holds do not count, since they can
/// last for days.
pub fn holds_update() -> bool {
    let st = state().lock();
    st.up.is_some() || st.book.busy_count() > 0
}

/// Called whenever an agent may have finished or a notification gone: an
/// update that waited for them goes ahead now.
fn note_update_hold() {
    let Some(app) = APP.get() else { return };
    let freed = {
        let mut st = state().lock();
        let holding = st.up.is_some() || st.book.busy_count() > 0;
        std::mem::replace(&mut st.holding_update, holding) && !holding
    };
    if freed {
        crate::updater::idle(app);
    }
}

// -------------------------------------------------------------------- tray

/// One session as the tray menu lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayRow {
    pub session: String,
    /// The project and where it runs: "site · VS Code".
    pub label: String,
    /// "needs you", "working 12m · 1h 4m worked", "done 3m ago".
    pub status: String,
    /// Its window is still there to jump to.
    pub can_jump: bool,
}

/// One hold as the tray menu lists it; a click lets it go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayHold {
    pub key: String,
    /// "rover keeps awake · render".
    pub label: String,
    /// "1h 59m left", or "until released".
    pub left: String,
}

/// Everything the tray shows about the agents. All of it is empty while
/// agent watching is off.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrayView {
    /// "Idle. Sleep is allowed.", or what is keeping the PC awake.
    pub status: String,
    pub rows: Vec<TrayRow>,
    /// Sessions beyond the listed ones.
    pub more: usize,
    /// Watched apps that are open: "Blender · open", and for how long.
    pub apps: Vec<(String, String)>,
    pub holds: Vec<TrayHold>,
    /// "Today: Claude Code 2h 5m, Blender 1h 10m"; empty under a minute.
    pub today: String,
    /// What is wrong and worth a line, in plain words.
    pub problems: Vec<String>,
    /// "sleep", "restart" or "shutdown" while one counts down.
    pub cancel: Option<&'static str>,
    /// For the tooltip: "keeping awake, 2 agents working".
    pub tip: String,
}

/// "Idle. Sleep is allowed.", "Keeping awake: 2 agents working", or with
/// keep-awake switched off "2 agents working. Sleep is allowed."
fn status_line(reason: &str, keep_awake: bool) -> String {
    if reason.is_empty() {
        "Idle. Sleep is allowed.".to_string()
    } else if keep_awake {
        format!("Keeping awake: {reason}")
    } else {
        format!("{reason}. Sleep is allowed.")
    }
}

/// The same for the tray's tooltip; nothing while idle.
fn tip_text(reason: &str, keep_awake: bool) -> String {
    if reason.is_empty() {
        String::new()
    } else if keep_awake {
        format!("keeping awake, {reason}")
    } else {
        format!("{reason}, sleep allowed")
    }
}

/// The first sessions in the card's order (needs you, then done, then
/// working), and how many more there are. With `nest`, what a session
/// started sits under it, set in; its row goes to that session's window.
fn tray_list(
    book: &SessionBook,
    nest: bool,
    now: u64,
    has_window: impl Fn(i64) -> bool,
) -> (Vec<TrayRow>, usize) {
    let all = book.tree(None, nest);
    let more = all.len().saturating_sub(TRAY_ROWS);
    let list = all
        .iter()
        .take(TRAY_ROWS)
        .filter_map(|row| {
            let s = book.get(&row.session_id)?;
            let sub = row
                .subagent_id
                .as_ref()
                .and_then(|id| s.subagents.iter().find(|(k, _)| k == id));
            let (name, status) = match sub {
                Some((_, a)) => {
                    let kind = if a.kind.is_empty() {
                        "Subagent"
                    } else {
                        a.kind.as_str()
                    };
                    (kind.to_string(), sessions::subagent_text(a, now))
                }
                None => {
                    let place = s.place();
                    let name = if place.is_empty() {
                        s.project()
                    } else {
                        format!("{} \u{b7} {place}", s.project())
                    };
                    // With how long it has worked in all, once that is a
                    // minute or more.
                    let worked = sessions::worked_text(s);
                    let status = sessions::status_text(s, now);
                    let status = if worked.is_empty() {
                        status
                    } else {
                        format!("{status} \u{b7} {worked}")
                    };
                    (name, status)
                }
            };
            let label = if row.depth > 0 {
                format!("\u{2003}\u{2003}{name}")
            } else {
                name
            };
            Some(TrayRow {
                session: s.id.clone(),
                label,
                status,
                can_jump: has_window(s.hwnd),
            })
        })
        .collect();
    (list, more)
}

/// The parts of the state the tray and Settings read.
struct Scene<'a> {
    book: &'a SessionBook,
    open: &'a apps::Open,
    holds: &'a Holds,
    time: &'a worktime::TimeLog,
    countdown: Option<PowerKind>,
}

impl Scene<'_> {
    fn of(st: &State) -> Scene<'_> {
        Scene {
            book: &st.book,
            open: &st.open,
            holds: &st.holds,
            time: &st.time,
            countdown: st.countdown.as_ref().map(|c| c.kind),
        }
    }

    /// "2 agents working, Blender open, rover asked to stay awake (render)".
    fn reason(&self, p: &Prefs) -> String {
        cmd::awake_reason(self.book.busy_count(), self.open, &p.watch_apps, self.holds)
    }

    /// "Today: Claude Code 2h 5m, Blender 1h 10m", when the log's day is
    /// `day` and something reached a minute.
    fn today(&self, p: &Prefs, day: &str) -> String {
        if self.time.day != day {
            return String::new();
        }
        let text = worktime::summary(&self.time.today, |k| time_label(p, k));
        if text.is_empty() {
            text
        } else {
            format!("Today: {text}")
        }
    }
}

/// What is wrong and worth a line in the tray and in Settings: an agent
/// that could not be connected, the lid setting, chat watching that
/// stopped, and sessions that were open before their agent was connected.
fn problems(st: &State, chat: Option<String>) -> Vec<String> {
    let mut out: Vec<String> = specs::ALL
        .iter()
        .filter_map(|a| Some(format!("{}: {}", a.name, st.errors.get(a.id)?)))
        .collect();
    if !st.lid_problem.is_empty() {
        out.push(st.lid_problem.clone());
    }
    out.extend(chat);
    if st.fresh {
        out.push("Restart open agent sessions once to connect them".to_string());
    }
    out
}

fn tray_view_of(
    p: &Prefs,
    s: &Scene,
    problems: Vec<String>,
    now: u64,
    day: &str,
    has_window: impl Fn(i64) -> bool,
) -> TrayView {
    if !p.enabled {
        return TrayView::default();
    }
    let reason = s.reason(p);
    let (rows, more) = tray_list(s.book, p.show_children, now, has_window);
    let apps = s
        .open
        .list()
        .iter()
        .map(|(name, since)| {
            let secs = now.saturating_sub(*since) / 1000;
            let age = if secs < 60 {
                "just opened".to_string()
            } else {
                sessions::duration(secs)
            };
            let label = apps::label_of(&p.watch_apps, name);
            (format!("{label} \u{b7} open"), age)
        })
        .collect();
    let holds = s
        .holds
        .all()
        .iter()
        .map(|h| TrayHold {
            key: h.key.clone(),
            label: if h.reason.is_empty() {
                format!("{} keeps awake", h.label)
            } else {
                format!("{} keeps awake \u{b7} {}", h.label, h.reason)
            },
            left: holds::left_text(h, now),
        })
        .collect();
    TrayView {
        status: status_line(&reason, p.keep_awake),
        rows,
        more,
        apps,
        holds,
        today: s.today(p, day),
        problems,
        cancel: s.countdown.map(PowerKind::word),
        tip: tip_text(&reason, p.keep_awake),
    }
}

/// What the tray menu shows about the agents right now.
pub fn tray_view() -> TrayView {
    let p = prefs();
    if !p.enabled {
        return TrayView::default();
    }
    let chat = chats::problem();
    let st = state().lock();
    tray_view_of(
        &p,
        &Scene::of(&st),
        problems(&st, chat),
        now_ms(),
        &worktime::today(),
        native::is_window,
    )
}

/// Has the tray menu redrawn when what it shows about the agents is no
/// longer what it was last asked to show, and tells Settings the same.
fn sync_tray() {
    let Some(app) = APP.get() else { return };
    let view = tray_view();
    {
        let mut st = state().lock();
        if st.tray == view {
            return;
        }
        st.tray = view;
    }
    crate::tray::refresh(app);
    if app.get_webview_window(crate::windows::SETTINGS).is_some() {
        crate::windows::emit(app, crate::windows::SETTINGS, "agents:live", live(&prefs()));
    }
}

// ------------------------------------------------------------------- hooks

fn profile() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
}

/// `<exe> --hook`, with the exe path in a form every shell takes.
fn hook_base() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let exe = exe.to_string_lossy();
    let exe = exe.strip_prefix(r"\\?\").unwrap_or(&exe);
    Some(format!(
        "{} --hook",
        specs::hook_path(exe, native::short_path)
    ))
}

/// Adds (`want`) or removes this app's hooks for one agent under `home`.
/// `Ok(true)` when they are in place afterwards. An agent whose config
/// folder does not exist is not installed, and is left alone.
///
/// A config that is there but cannot be read (another program has it
/// open, or it is not UTF-8) is an error and is left exactly as it is: it
/// is never taken for a missing file and written over. The writing itself
/// is `specs::set_in`: a backup first, then the file replaced in one step.
fn sync_one(a: &specs::AgentSpec, home: &Path, base: &str, want: bool) -> Result<bool, String> {
    if !home.join(a.dir).is_dir() {
        return Ok(false);
    }
    let cmd = specs::command_for(a, base);
    // Already in place, which is the usual case: nothing is written. A
    // hooks file left from before the rename still has to go.
    let old = specs::old_file(a).is_some_and(|old| home.join(old).exists());
    if want && !old {
        match std::fs::read_to_string(home.join(a.file)) {
            Ok(text) if specs::is_installed(a, Some(&text), &cmd) => return Ok(true),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{} could not be read ({e}).", specs::shown(a))),
        }
    }
    specs::set_in(a, home, want.then_some(cmd.as_str()), false)?;
    Ok(want)
}

/// Whether an agent's hooks are in place right now. A file that cannot be
/// read is not known to be without them.
fn connected(a: &specs::AgentSpec, home: &Path, base: &str) -> bool {
    match std::fs::read_to_string(home.join(a.file)) {
        Ok(text) => specs::is_installed(a, Some(&text), &specs::command_for(a, base)),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

/// Brings every agent's hooks in line with the settings.
fn sync_hooks(p: &Prefs) {
    let (Some(home), Some(base)) = (profile(), hook_base()) else {
        return;
    };
    let mut errors = HashMap::new();
    let mut fresh = false;
    for a in &specs::ALL {
        let want = p.enabled && !p.agents_off.iter().any(|id| id == a.id);
        let was = want && connected(a, &home, &base);
        match sync_one(a, &home, &base, want) {
            // Connected by this call: its open sessions do not report yet.
            Ok(now) => fresh |= want && now && !was,
            Err(why) => {
                errors.insert(a.id, why);
            }
        }
    }
    {
        let mut st = state().lock();
        st.errors = errors;
        st.fresh |= fresh;
    }
    sync_tray();
    if let Some(app) = APP.get() {
        crate::windows::emit(app, crate::windows::SETTINGS, "agents:state", snapshot());
    }
}

fn sync_soon() {
    std::thread::spawn(|| {
        let _ = crate::crash::guard("agents-hooks", || sync_hooks(&prefs()));
    });
}

/// Checks the hooks again every ten minutes for as long as agent watching
/// is on. A timer, not a thread: nothing runs between two checks, and it
/// ends when watching is switched off.
fn resync_later() {
    static RUN: AtomicU64 = AtomicU64::new(0);
    let run = RUN.fetch_add(1, SeqCst) + 1;
    crate::shell::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(RESYNC_EVERY).await;
            // A newer timer took over, or watching was switched off.
            if RUN.load(SeqCst) != run || !prefs().enabled {
                return;
            }
            let check = crate::shell::async_runtime::spawn_blocking(|| {
                let _ = crate::crash::guard("agents-hooks", || sync_hooks(&prefs()));
            });
            let _ = check.await;
        }
    });
}

// ---------------------------------------------------------------- settings

/// What moves by itself: who is working, what keeps the PC awake, the
/// holds, the countdown. Part of `agents:get`, and sent alone to Settings
/// as `agents:live` when it changes.
fn live(p: &Prefs) -> Value {
    let chat = chats::problem();
    let now = now_ms();
    let st = state().lock();
    let scene = Scene::of(&st);
    let awake = st.awake.holding();
    let (reason, status, rows, more) = if p.enabled {
        let reason = scene.reason(p);
        let status = status_line(&reason, p.keep_awake);
        let (rows, more) = tray_list(&st.book, p.show_children, now, native::is_window);
        (reason, status, rows, more)
    } else {
        (String::new(), String::new(), Vec::new(), 0)
    };
    let sessions: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "session": r.session,
                "label": r.label,
                "status": r.status,
                "canJump": r.can_jump,
            })
        })
        .collect();
    let open: Vec<Value> = st
        .open
        .list()
        .iter()
        .map(|(name, since)| {
            json!({
                "name": name,
                "label": apps::label_of(&p.watch_apps, name),
                "since": since,
            })
        })
        .collect();
    let holds: Vec<Value> = st
        .holds
        .all()
        .iter()
        .map(|h| {
            json!({
                "key": h.key,
                "label": h.label,
                "reason": h.reason,
                "since": h.since,
                "until": h.until,
                "left": holds::left_text(h, now),
            })
        })
        .collect();
    let countdown = st
        .countdown
        .as_ref()
        .map(|c| json!({ "kind": c.kind.word(), "due": c.due, "label": c.label }));
    json!({
        "working": st.book.busy_count(),
        "awake": awake.0,
        "screenOn": awake.1,
        "status": status,
        "reason": reason,
        "sessions": sessions,
        "moreSessions": more,
        "openApps": open,
        "holds": holds,
        "countdown": countdown,
        "today": scene.today(p, &worktime::today()),
        "problems": problems(&st, chat),
    })
}

/// `agents:get`: everything Settings' Agents page shows.
fn snapshot() -> Value {
    let p = prefs();
    let home = profile();
    let base = hook_base().unwrap_or_default();
    let errors = state().lock().errors.clone();
    let agents: Vec<Value> = specs::ALL
        .iter()
        .map(|a| {
            let found = home.as_ref().is_some_and(|h| h.join(a.dir).is_dir());
            let text = home
                .as_ref()
                .filter(|_| found)
                .and_then(|h| std::fs::read_to_string(h.join(a.file)).ok());
            let cmd = specs::command_for(a, &base);
            json!({
                "id": a.id,
                "name": a.name,
                "found": found,
                "on": !p.agents_off.iter().any(|id| id == a.id),
                "connected": specs::is_installed(a, text.as_deref(), &cmd),
                "note": a.note,
                "error": errors.get(a.id),
            })
        })
        .collect();
    // Aevalsistant does the same job from the tray; with both running, each
    // shows its own card.
    let other = std::env::var_os("LOCALAPPDATA")
        .map(|d| {
            PathBuf::from(d)
                .join("Aevalsistant")
                .join("Aevalsistant.exe")
        })
        .is_some_and(|exe| exe.is_file());
    let mut out = json!({
        "prefs": p,
        "agents": agents,
        "aevalsistant": other,
        "chatProblem": chats::problem(),
        "hasLid": power::has_lid(),
        "notifyMode": p.notify_mode(),
        "notifyModes": cmd::NOTIFY_MODES,
        "soundStyles": sound::STYLES,
        "volumes": sound::VOLUMES,
        "time": time_now(),
    });
    if let (Value::Object(all), Value::Object(moving)) = (&mut out, live(&p)) {
        all.extend(moving);
    }
    out
}

/// `agents:set`: one or more settings changed. Applied at once.
fn set(patch: &Value) -> Value {
    // Read, merged and written under one lock: a lid setting saved by a
    // hook call in between is not written over with an older copy.
    let (before, after) = update_prefs(|p| *p = merged(p, patch));
    if after != before {
        {
            let mut st = state().lock();
            st.alt_tab = after.alt_tab;
            // A lid setting that refused is tried again at once.
            st.lid_retry = None;
            if !after.enabled {
                // Nothing is watched any more: let the PC sleep, and what
                // was credited so far is written below.
                credit(&mut st, now_ms());
                st.book = SessionBook::default();
                st.holds.clear();
                st.open = apps::Open::default();
            }
        }
        if !after.enabled {
            // Drop the notification, and a countdown with it.
            hide_card();
            save_time(true);
        } else if !before.enabled {
            watch_lid_once();
            resync_later();
        }
        refresh_power(&after);
        if after.enabled != before.enabled || after.agents_off != before.agents_off {
            sync_hooks(&after);
        }
        let chats_on = after.enabled && after.chats;
        if chats_on != (before.enabled && before.chats) {
            chats::set(chats_on);
            if !chats_on {
                chats_stopped();
            }
        }
        // L4: Freebuff and the note in CLAUDE.md follow the settings too.
        guide::follow(&after);
        // Watched apps that were just added, or are no longer watched.
        sweep();
        sync_tray();
        kick();
    }
    snapshot()
}

/// `agents:watch`: adds a watched app, changes its label or switch, or
/// removes it. `{name, label?, on?, remove?}`; answers like `agents:set`.
fn watch(p: &Value) -> Value {
    let name = apps::stem(p.get("name").and_then(Value::as_str).unwrap_or_default());
    if name.is_empty() {
        return snapshot();
    }
    let mut list = prefs().watch_apps;
    if p.get("remove").and_then(Value::as_bool).unwrap_or(false) {
        list.retain(|a| a.name != name);
    } else {
        let label = p
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|l| !l.is_empty());
        let on = p.get("on").and_then(Value::as_bool);
        match list.iter_mut().find(|a| a.name == name) {
            Some(a) => {
                if let Some(label) = label {
                    a.label = label.to_string();
                }
                if let Some(on) = on {
                    a.on = on;
                }
            }
            // An app with no label is named after its process.
            None => list.push(WatchedApp {
                name,
                label: label.unwrap_or_default().to_string(),
                on: on.unwrap_or(true),
            }),
        }
    }
    set(&json!({ "watchApps": list }))
}

/// `agents:apps`: the apps running now, for the picker in Settings: those
/// with a window, and with `background` every other process too. Each says
/// whether it is watched already. Reads the apps' files, so it is called
/// off the UI thread.
fn running_apps(p: &Value) -> Value {
    let background = p
        .get("background")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let watched = prefs().watch_apps;
    let list: Vec<Value> = apps::running(background)
        .into_iter()
        .map(|a| {
            json!({
                "watched": watched.iter().any(|w| apps::matches(&w.name, &a.name)),
                "name": a.name,
                "label": a.label,
                "windowed": a.windowed,
            })
        })
        .collect();
    json!({ "apps": list })
}

/// What Settings does beyond changing a setting, each under its own
/// channel in `ipc`: `apps` (the picker's list), `watch`, `time`,
/// `timeReset`, `release` (a hold, by `key`), `cancel` (a countdown) and
/// `chime` (plays one: `needsYou`, `style`, `volume`, each optional).
/// Null for a word that is none of these.
fn act(verb: &str, p: &Value) -> Value {
    match verb {
        "apps" => running_apps(p),
        "watch" => watch(p),
        "time" => time_now(),
        "timeReset" => {
            state().lock().time.reset();
            save_time(true);
            sync_tray();
            time_now()
        }
        "release" => {
            let key = p.get("key").and_then(Value::as_str).unwrap_or_default();
            json!({ "ok": release_hold(key) })
        }
        "cancel" => json!({ "ok": cancel_power() }),
        "awake" => keep_awake_now(p),
        "chime" => {
            let now = prefs();
            let step = |key: &str, kept: u8| -> u8 {
                p.get(key)
                    .and_then(Value::as_u64)
                    .map_or(kept, |v| v.min(4) as u8)
            };
            let needs_you = p.get("needsYou").and_then(Value::as_bool).unwrap_or(false);
            sound::play(
                needs_you,
                step("style", now.sound_style),
                step("volume", now.volume),
            );
            json!({ "ok": true })
        }
        _ => Value::Null,
    }
}

/// The key the person's own hold is kept under ("Keep awake now" in
/// Settings); agents' holds are keyed by process or folder.
const OWN_HOLD: &str = "you";

/// `agents:awake`: "Keep awake now" in Settings. A hold in the person's
/// own name for `minutes` (0 or none: until released), with `reason`.
/// It does not depend on whether agents may keep the PC awake: that
/// setting is about what agents may ask for. Answers `{ok, key}`, or
/// `{ok: false, error}` with what to switch on first.
fn keep_awake_now(p: &Value) -> Value {
    let prefs = prefs();
    let refuse = |why: &str| json!({ "ok": false, "error": why });
    if !prefs.enabled {
        return refuse("Turn on agent watching first, then try again.");
    }
    if !prefs.keep_awake {
        return refuse("Keeping this PC awake is switched off. Turn it on first, then try again.");
    }
    let minutes = p
        .get("minutes")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(u64::from(cmd::MAX_MINUTES));
    let reason = p.get("reason").and_then(Value::as_str).unwrap_or_default();
    let now = now_ms();
    {
        let mut st = state().lock();
        // The time up to now belongs to what was at work before this.
        credit(&mut st, now);
        st.holds.add(holds::Hold {
            key: OWN_HOLD.to_string(),
            label: "You".to_string(),
            reason: cmd::clip(reason, cmd::MAX_REASON),
            since: now,
            until: (minutes > 0).then(|| now + minutes * 60_000),
            pid: 0,
            pid_start: 0,
        });
    }
    refresh_power(&prefs);
    sync_tray();
    kick();
    json!({ "ok": true, "key": OWN_HOLD, "minutes": minutes })
}

/// On the way out: the lid setting goes back to the person's own, the PC
/// may sleep again, and the time worked is written.
pub fn on_exit() {
    if APP.get().is_none() {
        return;
    }
    // From here on nothing takes the lid or the awake request again.
    QUITTING.store(true, SeqCst);
    let p = prefs();
    if !p.lid_saved.is_empty() && power::restore_lid(&p.lid_saved) {
        update_prefs(|p| p.lid_saved.clear());
    }
    {
        let mut st = state().lock();
        credit(&mut st, now_ms());
        st.awake.set(false, false);
    }
    save_time(true);
}

fn info(title: &str, detail: &str) -> CardRequest {
    CardRequest {
        session_id: None,
        hwnd: 0,
        host: String::new(),
        kind: CardKind::Info,
        title: title.to_string(),
        detail: detail.to_string(),
        wants_snippet: false,
        background: false,
        turn_ms: 0,
        from_agent: false,
        agent: String::new(),
    }
}

/// `agents:test`: a notification as a finished agent's would look.
fn test_card() -> Value {
    let mut card = info(
        "rover finished",
        "This is what you see when an agent finishes. Click it to jump to that window.",
    );
    card.kind = CardKind::Done;
    card.host = "Terminal".to_string();
    let p = prefs();
    enqueue(card, Role::Plain, &p);
    json!({ "ok": true })
}

/// Once, a while after the first start with this in the app: the offer to
/// turn agent watching on. A click opens Settings, Agents, where the switch
/// is; a notification has no buttons. A timer, so nothing waits on a
/// thread of its own meanwhile.
fn offer_later() {
    crate::shell::async_runtime::spawn(async {
        tokio::time::sleep(Duration::from_secs(90)).await;
        let shown = crate::shell::async_runtime::spawn_blocking(|| {
            let _ = crate::crash::guard("agents-offer", offer);
        });
        let _ = shown.await;
    });
}

fn offer() {
    let p = prefs();
    if p.enabled || p.offered {
        return;
    }
    // Only where there is an agent to watch.
    let any = profile().is_some_and(|h| specs::ALL.iter().any(|a| h.join(a.dir).is_dir()));
    if !any {
        return;
    }
    update_prefs(|p| p.offered = true);
    let card = info(
        "Watch your coding agents?",
        "Aevaleron can keep this PC awake while Claude Code, Codex and the others work, and tell you when one finishes or needs you. Click to turn it on in Settings.",
    );
    enqueue(card, Role::Offer, &p);
}

#[cfg(test)]
mod tests {
    use super::holds::Hold;
    use super::*;

    fn request(kind: CardKind, background: bool) -> CardRequest {
        CardRequest {
            background,
            kind,
            ..info("t", "d")
        }
    }

    fn ev(name: &str, id: &str) -> HookEvent {
        HookEvent {
            name: name.into(),
            session_id: id.into(),
            agent: "claude".into(),
            cwd: format!("C:\\code\\{id}"),
            host: "VS Code".into(),
            ..HookEvent::default()
        }
    }

    fn on() -> Prefs {
        Prefs {
            enabled: true,
            ..Prefs::default()
        }
    }

    #[test]
    fn background_cards_follow_their_own_switches() {
        let p = Prefs::default();
        assert!(!p.enabled, "off until the person turns it on");
        assert!(p.wants(&request(CardKind::Done, false)));
        assert!(!p.wants(&request(CardKind::Done, true)));
        assert!(p.wants(&request(CardKind::NeedsYou, true)));
        assert!(p.wants(&request(CardKind::Info, true)));
        let quiet = Prefs {
            notify_needs_you: false,
            ..Prefs::default()
        };
        assert!(!quiet.wants(&request(CardKind::NeedsYou, false)));
        assert!(!quiet.wants(&request(CardKind::NeedsYou, true)));
        assert_eq!(p.card_ms(CardKind::Done), 8_000);
        let short = Prefs {
            card_time: 0,
            ..Prefs::default()
        };
        assert_eq!(short.card_ms(CardKind::NeedsYou), 6_000);
        let long = Prefs {
            card_time: 2,
            ..Prefs::default()
        };
        assert_eq!(long.card_ms(CardKind::Done), 14_000);
    }

    #[test]
    fn the_four_notify_choices_are_three_switches() {
        let mut p = Prefs::default();
        let done = request(CardKind::Done, false);
        let needs = request(CardKind::NeedsYou, false);
        let sent = CardRequest {
            from_agent: true,
            ..request(CardKind::Done, false)
        };
        // Always.
        assert_eq!(p.notify_mode(), 0);
        assert!(p.wants(&done) && p.wants(&needs) && p.wants(&sent));
        // Only when an agent needs you: no card for a finished turn, but
        // what an agent sends itself still shows.
        p.set_notify_mode(1);
        assert_eq!(p.notify_mode(), 1);
        assert!(!p.wants(&done) && p.wants(&needs) && p.wants(&sent));
        assert!(!p.agent_decides);
        // The agent decides: the same cards, and the guide tells the agent
        // to send its own when it finishes.
        p.set_notify_mode(2);
        assert_eq!(p.notify_mode(), 2);
        assert!(!p.wants(&done) && p.wants(&needs) && p.wants(&sent));
        assert!(p.agent_decides);
        // Never: not even the agent's own. The app's own messages show.
        p.set_notify_mode(3);
        assert_eq!(p.notify_mode(), 3);
        assert!(!p.wants(&done) && !p.wants(&needs) && !p.wants(&sent));
        let urgent = CardRequest {
            from_agent: true,
            ..request(CardKind::NeedsYou, false)
        };
        assert!(!p.wants(&urgent));
        assert!(p.wants(&request(CardKind::Info, false)));
        p.set_notify_mode(0);
        assert_eq!(p, Prefs::default());
    }

    #[test]
    fn a_short_turn_can_go_without_a_card() {
        let turn = |ms: u64| CardRequest {
            turn_ms: ms,
            ..request(CardKind::Done, false)
        };
        assert!(Prefs::default().wants(&turn(5_000)));
        let minute = Prefs {
            min_turn: 1,
            ..Prefs::default()
        };
        assert!(!minute.wants(&turn(59_000)));
        assert!(minute.wants(&turn(60_000)));
        // A turn of unknown length is not held back.
        assert!(minute.wants(&turn(0)));
        // Only "finished" is held back: one that needs you shows at once.
        let asks = CardRequest {
            turn_ms: 1_000,
            ..request(CardKind::NeedsYou, false)
        };
        assert!(minute.wants(&asks));
        let five = Prefs {
            min_turn: 2,
            ..Prefs::default()
        };
        assert!(!five.wants(&turn(299_000)) && five.wants(&turn(300_000)));
        let fifteen = Prefs {
            min_turn: 3,
            ..Prefs::default()
        };
        assert!(!fifteen.wants(&turn(899_000)) && fifteen.wants(&turn(900_000)));
        // A value past the last choice reads as the last.
        let odd = Prefs {
            min_turn: 9,
            ..Prefs::default()
        };
        assert!(!odd.wants(&turn(899_000)) && odd.wants(&turn(900_000)));
    }

    #[test]
    fn no_card_for_the_window_you_are_looking_at() {
        let away = Prefs {
            notify_away: true,
            ..Prefs::default()
        };
        let done = request(CardKind::Done, false);
        assert_eq!(cmd::unwanted(&away, &done, false), None);
        assert_eq!(
            cmd::unwanted(&away, &done, true),
            Some("the user is already looking at it")
        );
        // The app's own messages show wherever you look.
        let own = request(CardKind::Info, false);
        assert_eq!(cmd::unwanted(&away, &own, true), None);
        // Without the setting, the window in front makes no difference.
        assert_eq!(cmd::unwanted(&Prefs::default(), &done, true), None);
        let never = Prefs {
            notify_done: false,
            ..away
        };
        assert_eq!(
            cmd::unwanted(&never, &done, false),
            Some("notifications are off (Aevaleron settings)")
        );
    }

    #[test]
    fn settings_merge_field_by_field() {
        let now = Prefs::default();
        let next = merged(
            &now,
            &json!({ "enabled": true, "displayOn": true, "cardTime": 2 }),
        );
        assert!(next.enabled && next.display_on && next.keep_awake);
        assert_eq!(next.card_time, 2);
        // The page cannot write the app's own bookkeeping, a field that
        // does not exist, or a value of the wrong kind.
        let odd = json!({ "lidSaved": "x|1|2", "offered": true, "takenOver": true, "nope": 1 });
        assert_eq!(merged(&next, &odd), next);
        assert_eq!(merged(&next, &json!({ "guideWritten": true })), next);
        assert_eq!(merged(&next, &json!({ "enabled": "yes" })), next);
        assert_eq!(merged(&next, &json!(3)), next);
        // Stored settings from before a field existed read with defaults.
        let old: Prefs = serde_json::from_value(json!({ "enabled": true })).unwrap();
        assert!(old.enabled && old.notify_done && old.alt_tab);
        assert!(!old.chats, "chat watching is off until it is asked for");
        assert!(merged(&old, &json!({ "chats": true })).chats);
    }

    #[test]
    fn the_new_settings_have_their_defaults_and_stay_in_range() {
        let p = Prefs::default();
        assert!(!p.notify_away && !p.remind && !p.agent_power && !p.agent_decides);
        assert!(!p.taken_over);
        assert!(p.watch_apps_on && p.agent_awake && p.agent_sleep && p.agent_guide && p.freebuff);
        assert_eq!(
            (p.min_turn, p.remind_after, p.sound_style, p.volume),
            (0, 1, 0, 2)
        );
        // Every one is in the settings file under the name the brief gives.
        let stored = json!(p);
        for key in [
            "notifyAway",
            "minTurn",
            "remind",
            "remindAfter",
            "soundStyle",
            "volume",
            "watchApps",
            "watchAppsOn",
            "agentAwake",
            "agentSleep",
            "agentPower",
            "agentDecides",
            "agentGuide",
            "freebuff",
            "takenOver",
        ] {
            assert!(stored.get(key).is_some(), "{key}");
        }
        assert_eq!(
            stored["watchApps"],
            json!([{ "name": "blender", "label": "Blender", "on": true }])
        );
        // A choice past its range is brought back inside it.
        let wide = merged(
            &p,
            &json!({ "cardTime": 9, "minTurn": 9, "remindAfter": 9, "soundStyle": 9, "volume": 9 }),
        );
        assert_eq!(
            (
                wide.card_time,
                wide.min_turn,
                wide.remind_after,
                wide.sound_style,
                wide.volume
            ),
            (2, 3, 2, 4, 4)
        );
        // The one choice for notifications sets its three switches.
        let decides = merged(&p, &json!({ "notifyMode": 2 }));
        assert!(!decides.notify_done && decides.notify_needs_you && decides.agent_decides);
        assert_eq!(merged(&decides, &json!({ "notifyMode": 0 })), p);
        assert_eq!(merged(&p, &json!({ "notifyMode": 7 })), p);
        // Watched apps are kept tidy however they are sent.
        let sent = json!({ "watchApps": [
            { "name": "Blender.EXE" },
            { "name": "blender" },
            { "name": " " },
            { "name": "premiere", "label": "Premiere Pro", "on": false },
        ] });
        let app = |name: &str, label: &str, on: bool| WatchedApp {
            name: name.into(),
            label: label.into(),
            on,
        };
        assert_eq!(
            merged(&p, &sent).watch_apps,
            [
                app("blender", "Blender", true),
                app("premiere", "Premiere Pro", false)
            ]
        );
        // Settings from before these existed read with the defaults.
        let old: Prefs =
            serde_json::from_value(json!({ "enabled": true, "sound": false })).unwrap();
        assert_eq!((old.volume, old.remind_after), (2, 1));
        assert_eq!(old.watch_apps, apps::defaults());
    }

    fn waiting(id: u64, kind: CardKind, role: Role, ready: bool) -> Pending {
        Pending {
            id,
            card: CardRequest {
                session_id: Some(format!("s{id}")),
                ..request(kind, false)
            },
            role,
            ready,
        }
    }

    fn ids(queue: &[Pending]) -> Vec<u64> {
        queue.iter().map(|x| x.id).collect()
    }

    fn shown(queue: &[Pending]) -> Option<u64> {
        top_of(queue).map(|t| t.id)
    }

    #[test]
    fn a_card_that_runs_out_leaves_the_ones_that_need_you() {
        let mut queue = vec![
            waiting(1, CardKind::NeedsYou, Role::Plain, true),
            waiting(2, CardKind::Done, Role::Plain, true),
            waiting(3, CardKind::NeedsYou, Role::Plain, true),
            waiting(4, CardKind::Done, Role::Plain, false),
            waiting(5, CardKind::Done, Role::Plain, true),
        ];
        // The newest ready one is on screen.
        assert_eq!(shown(&queue), Some(5));
        // It runs out. The finished notice under it goes too, but not the
        // two that need you, nor the one whose words are still being read.
        settle(&mut queue, Some(5));
        assert_eq!(ids(&queue), [1, 3, 4]);
        // The next that needs you comes up, then the one before it.
        assert_eq!(shown(&queue), Some(3));
        settle(&mut queue, Some(3));
        assert_eq!(ids(&queue), [1, 4]);
        assert_eq!(shown(&queue), Some(1));
        settle(&mut queue, Some(1));
        assert_eq!(ids(&queue), [4]);
        // Nothing ready: nothing on screen, and the queue is kept.
        assert_eq!(shown(&queue), None);
        settle(&mut queue, None);
        assert_eq!(ids(&queue), [4]);
    }

    #[test]
    fn esc_during_a_busy_moment_is_looked_at_again_not_dropped() {
        assert_eq!(esc_step(Some(false)), EscStep::Nothing);
        assert_eq!(esc_step(Some(true)), EscStep::Cancel);
        // The tick thread holds the state every 250 ms while a card is
        // up: an Esc that lands then must still reach the countdown.
        assert_eq!(esc_step(None), EscStep::Recheck);
    }

    #[test]
    fn a_countdown_stays_on_top_until_it_ends() {
        let mut queue = vec![
            waiting(1, CardKind::Info, Role::Power, true),
            waiting(2, CardKind::Done, Role::Plain, true),
            waiting(3, CardKind::NeedsYou, Role::Plain, true),
        ];
        // Newer cards wait under it.
        assert_eq!(shown(&queue), Some(1));
        // Nothing takes it off the queue but its own end.
        settle(&mut queue, None);
        assert_eq!(ids(&queue), [1, 3]);
        assert_eq!(shown(&queue), Some(1));
        queue.retain(|x| x.id != 1);
        assert_eq!(shown(&queue), Some(3));
        // The offer is an ordinary card in the queue.
        let offer = [waiting(7, CardKind::Info, Role::Offer, true)];
        assert_eq!(top_of(&offer).map(|t| t.role), Some(Role::Offer));
    }

    #[test]
    fn nothing_ticks_while_there_is_nothing_to_look_after() {
        let idle = Load::default();
        assert_eq!((idle.wait_ms(false), idle.sweep_ms()), (None, None));
        // A card or a countdown: quarter-second steps, nothing to sweep.
        let card = Load { card: true, ..idle };
        assert_eq!((card.wait_ms(false), card.sweep_ms()), (Some(250), None));
        // Something at work: a look every five seconds.
        let busy = Load {
            active: true,
            waiting: true,
            ..idle
        };
        assert_eq!(
            (busy.wait_ms(false), busy.sweep_ms()),
            (Some(5_000), Some(5_000))
        );
        // Idle sessions, or apps that may open: once a minute, and never
        // as often as every fifteen seconds (the pace this had, which woke
        // an idle PC four times a minute for as long as watching was on).
        let quiet = Load {
            waiting: true,
            ..idle
        };
        assert_eq!(
            (quiet.wait_ms(false), quiet.sweep_ms()),
            (Some(60_000), Some(60_000))
        );
        assert_eq!(quiet.wait_ms(true), Some(60_000));
        let both = Load {
            card: true,
            active: true,
            waiting: true,
        };
        assert_eq!(
            (both.wait_ms(false), both.sweep_ms()),
            (Some(250), Some(5_000))
        );
        // Nobody at the keyboard: a card's countdown is paused, so it is
        // looked at once a second; the look over sessions keeps its pace.
        assert_eq!(card.wait_ms(true), Some(1_000));
        assert_eq!(both.wait_ms(true), Some(1_000));
        assert_eq!(busy.wait_ms(true), Some(5_000));
        assert_eq!(idle.wait_ms(true), None);
    }

    #[test]
    fn two_changes_to_the_settings_never_lose_each_other() {
        // A slot of its own, written to a pretend file.
        let slot: Mutex<Option<Prefs>> = Mutex::new(None);
        let file: Mutex<Vec<Prefs>> = Mutex::new(Vec::new());
        let load = || Some(Prefs::default());
        let save = |p: &Prefs| file.lock().push(p.clone());
        // The lid is taken (a hook call), then Settings changes a switch:
        // the patch is merged into what is there now, not into a copy read
        // before the lid was saved.
        let stale = Prefs::default();
        update_in(&slot, load, save, |p| p.lid_saved = "plan|1|1".into());
        let patch = json!({ "sound": false, "lidSaved": "" });
        let (before, after) = update_in(&slot, load, save, |p| *p = merged(p, &patch));
        assert_eq!(before.lid_saved, "plan|1|1");
        assert_eq!(
            after.lid_saved, "plan|1|1",
            "the saved lid setting survives"
        );
        assert!(!after.sound && stale.sound);
        assert_eq!(file.lock().len(), 2);
        // A change that changes nothing writes nothing.
        update_in(&slot, load, save, |p| p.sound = false);
        assert_eq!(file.lock().len(), 2);
        // Many at once: every one of them lands.
        std::thread::scope(|scope| {
            for i in 0..8u8 {
                let (slot, file) = (&slot, &file);
                scope.spawn(move || {
                    for _ in 0..50 {
                        update_in(
                            slot,
                            || Some(Prefs::default()),
                            |p| file.lock().push(p.clone()),
                            |p| {
                                if i % 2 == 0 {
                                    p.volume = (p.volume + 1) % 5;
                                } else {
                                    p.agents_off.push(format!("a{i}"));
                                }
                            },
                        );
                    }
                });
            }
        });
        let end = slot.lock().clone().unwrap();
        assert_eq!(end.agents_off.len(), 4 * 50);
        assert_eq!(end.lid_saved, "plan|1|1");
        assert_eq!(file.lock().last(), Some(&end));
        // With nothing to read from (no settings file open) nothing is kept.
        let empty: Mutex<Option<Prefs>> = Mutex::new(None);
        let (_, after) = update_in(&empty, || None, |_| panic!("no file"), |p| p.sound = false);
        assert!(!after.sound && empty.lock().is_none());
    }

    #[test]
    fn the_load_follows_sessions_holds_apps_and_cards() {
        let no_apps = Prefs {
            watch_apps_on: false,
            ..on()
        };
        let mut st = State::new();
        // Watching off: nothing to look after, whatever is set up.
        assert_eq!(Load::of(&st, &Prefs::default()), Load::default());
        // On, with an app that may open.
        let waiting = Load {
            waiting: true,
            ..Load::default()
        };
        assert_eq!(Load::of(&st, &on()), waiting);
        // On, with no app watched and no session: still nothing.
        assert_eq!(Load::of(&st, &no_apps), Load::default());
        let switched_off = Prefs {
            watch_apps: vec![WatchedApp {
                on: false,
                ..apps::defaults().remove(0)
            }],
            ..on()
        };
        assert_eq!(Load::of(&st, &switched_off), Load::default());
        // A session at work, then idle.
        st.book.apply(&ev("UserPromptSubmit", "a"), 1_000);
        let working = Load {
            active: true,
            waiting: true,
            card: false,
        };
        assert_eq!(Load::of(&st, &no_apps), working);
        assert!(active(&st, &no_apps) && !active(&st, &Prefs::default()));
        st.book.apply(&ev("Stop", "a"), 2_000);
        assert_eq!(Load::of(&st, &no_apps), waiting);
        // A hold, and an open watched app, count as work.
        st.holds.add(Hold {
            key: "k".into(),
            label: "film".into(),
            reason: String::new(),
            since: 0,
            until: None,
            pid: 0,
            pid_start: 0,
        });
        assert!(Load::of(&st, &no_apps).active);
        st.holds.clear();
        assert!(!Load::of(&st, &no_apps).active);
        st.open.update(&["blender".to_string()], 3_000);
        assert!(Load::of(&st, &on()).active);
        // A countdown needs the quarter-second steps.
        assert!(!Load::of(&st, &on()).card);
        st.countdown = Some(Countdown {
            label: "film".into(),
            card: 1,
            ..Countdown::new(PowerKind::Sleep, 0)
        });
        assert!(Load::of(&st, &on()).card);
    }

    #[test]
    fn a_card_tells_the_page_which_agent_is_behind_it() {
        let mut st = State::new();
        // Nothing up: nothing to draw.
        assert_eq!(payload(&st, &on()), Value::Null);
        let sent = CardRequest {
            from_agent: true,
            agent: "Codex".into(),
            title: "Pick a release name".into(),
            ..request(CardKind::NeedsYou, false)
        };
        st.pending.push(Pending {
            id: 1,
            card: sent,
            role: Role::Plain,
            ready: true,
        });
        st.up = Some(Up {
            elapsed: 0,
            total: 8_000,
            placed: true,
            spot: None,
            sent: String::new(),
            ticked: None,
        });
        let data = payload(&st, &on());
        assert_eq!(data["agent"], "Codex");
        assert_eq!(data["fromAgent"], true);
        assert_eq!(data["title"], "Pick a release name");
        // The app's own message names no agent.
        st.pending[0].card = info("Aevaleron is watching your agents", "");
        assert_eq!(payload(&st, &on())["agent"], "");
    }

    #[test]
    fn the_countdown_card_says_who_asked_and_how_to_stop_it() {
        let c = Countdown {
            label: "rover".into(),
            card: 1,
            ..Countdown::new(PowerKind::Sleep, 0)
        };
        let card = power_card(&c);
        assert_eq!(card.kind, CardKind::Info);
        // The title names the PC, and the detail says both ways out.
        assert_eq!(card.title, "This PC goes to sleep in 15 seconds");
        assert_eq!(
            card.detail,
            "rover asked for it. Press Esc or click this card to cancel."
        );
        // With the agent known it comes first, then the project.
        let named = Countdown {
            agent: "Claude Code".into(),
            ..c.clone()
        };
        let card = power_card(&named);
        assert_eq!(
            card.detail,
            "Claude Code (rover) asked for it. Press Esc or click this card to cancel."
        );
        assert_eq!(card.agent, "Claude Code");
        assert_eq!(asked_by("Codex", ""), "Codex");
        assert_eq!(asked_by("Codex", "Codex"), "Codex");
        assert_eq!(card.session_id, None);
        let note = cancelled(PowerKind::Shutdown);
        assert_eq!(
            (note.title.as_str(), note.detail.as_str()),
            ("Cancelled", "The shutdown was cancelled.")
        );
    }

    #[test]
    fn the_notification_hangs_from_the_top_centre_like_aevalsistants() {
        let px = |r: PxRect| (r.x, r.y, r.width, r.height);
        // 100%: 420 wide, centred, 16 below the top of the work area.
        let one = Spot {
            work: Rect::new(0.0, 0.0, 1920.0, 1032.0),
            scale: 1.0,
        };
        assert_eq!(px(place_px(one, 102.0)), (750, 16, 420, 102));
        // A taskbar at the top: the card hangs 16 under it.
        let top_bar = Spot {
            work: Rect::new(0.0, 48.0, 1920.0, 1032.0),
            scale: 1.0,
        };
        assert_eq!(place_px(top_bar, 102.0).y, 64);
        // 125% and 150%: the same DIPs in more pixels, still centred.
        let five_four = Spot {
            work: Rect::new(0.0, 0.0, 2560.0, 1380.0),
            scale: 1.25,
        };
        assert_eq!(px(place_px(five_four, 102.0)), (1017, 20, 525, 128));
        let three_two = Spot {
            work: Rect::new(0.0, 0.0, 2880.0, 1560.0),
            scale: 1.5,
        };
        assert_eq!(px(place_px(three_two, 102.0)), (1125, 24, 630, 153));
        // A second display to the left of the primary, at 150%.
        let left = Spot {
            work: Rect::new(-2880.0, 120.0, 2880.0, 1560.0),
            scale: 1.5,
        };
        assert_eq!(px(place_px(left, 102.0)), (-1755, 144, 630, 153));
    }

    #[test]
    fn the_window_is_the_card_and_the_room_for_its_shadow() {
        let card = PxRect {
            x: 750,
            y: 16,
            width: 420,
            height: 102,
        };
        let w = with_margin(card, 24.0, 1.0);
        assert_eq!((w.x, w.y, w.width, w.height), (726, -8, 468, 150));
        // At 150% the margin is 36 px, and the card inside has not moved.
        let card = PxRect {
            x: 1125,
            y: 24,
            width: 630,
            height: 153,
        };
        let w = with_margin(card, 24.0, 1.5);
        assert_eq!((w.x, w.y, w.width, w.height), (1089, -12, 702, 225));
        // No margin asked: the window is the card.
        let same = with_margin(card, 0.0, 1.5);
        assert_eq!((same.x, same.width), (card.x, card.width));
    }

    #[test]
    fn rows_list_the_other_sessions() {
        let mut book = SessionBook::default();
        let ev = |name: &str, id: &str| HookEvent {
            name: name.into(),
            session_id: id.into(),
            agent: "claude".into(),
            cwd: format!("C:\\code\\{id}"),
            host: "VS Code".into(),
            ..HookEvent::default()
        };
        for i in 0..15 {
            book.apply(&ev("UserPromptSubmit", &format!("s{i}")), 1_000);
        }
        book.apply(&ev("Stop", "s0"), 2_000);
        let (list, more) = rows(&book, Some("s0"), true, 2_000 + 5 * 60_000);
        assert_eq!((list.len(), more), (12, 2));
        assert_eq!(list[0]["state"], "working");
        assert_eq!(list[0]["text"], "working 5m");
        assert_eq!(list[0]["place"], "VS Code");
        assert!(
            list.iter().all(|r| r["session"] != "s0"),
            "the head is above"
        );
    }

    #[test]
    fn the_tray_lists_sessions_that_need_you_first() {
        let mut book = SessionBook::default();
        assert_eq!(tray_list(&book, true, 1_000, |_| true), (Vec::new(), 0));
        for i in 0..16 {
            book.apply(&ev("UserPromptSubmit", &format!("s{i}")), 1_000);
        }
        book.apply(&ev("Stop", "s3"), 2_000);
        let mut ask = ev("Notification", "s7");
        ask.notification_type = "permission_prompt".into();
        ask.hwnd = 7;
        book.apply(&ask, 3_000);
        let later = 3_000 + 5 * 60_000;
        let (list, more) = tray_list(&book, false, later, |hwnd| hwnd == 7);
        assert_eq!((list.len(), more), (TRAY_ROWS, 2));
        assert_eq!(
            list[0],
            TrayRow {
                session: "s7".into(),
                label: "s7 \u{b7} VS Code".into(),
                status: "needs you".into(),
                can_jump: true,
            }
        );
        assert_eq!(
            (list[1].session.as_str(), list[1].status.as_str()),
            ("s3", "done 5m ago")
        );
        assert_eq!(list[2].status, "working 5m");
        assert!(
            list[1..].iter().all(|r| !r.can_jump),
            "no window, nowhere to jump"
        );
        // With subagents listed, each sits under its session, set in.
        let mut sub = ev("SubagentStart", "s7");
        sub.agent_id = "x1".into();
        sub.agent_type = "Explore".into();
        book.apply(&sub, 3_000);
        let (nested, more) = tray_list(&book, true, later, |_| false);
        assert_eq!(more, 3);
        assert_eq!(nested[1].label, "\u{2003}\u{2003}Explore");
        assert_eq!(
            (nested[1].session.as_str(), nested[1].status.as_str()),
            ("s7", "running 5m")
        );
        // A session that has worked a minute or more says for how long in
        // all; one that is done was not credited.
        book.credit(64 * 60_000);
        let (worked, _) = tray_list(&book, false, later, |_| true);
        assert_eq!(worked[0].status, "needs you \u{b7} 1h 4m worked");
        assert_eq!(worked[1].status, "done 5m ago");
        assert_eq!(worked[2].status, "working 5m \u{b7} 1h 4m worked");
    }

    /// The parts of the state the tray reads, owned, for a test.
    #[derive(Default)]
    struct Parts {
        book: SessionBook,
        open: apps::Open,
        holds: Holds,
        time: worktime::TimeLog,
        countdown: Option<PowerKind>,
    }

    impl Parts {
        fn view(&self, p: &Prefs, now: u64) -> TrayView {
            let scene = Scene {
                book: &self.book,
                open: &self.open,
                holds: &self.holds,
                time: &self.time,
                countdown: self.countdown,
            };
            tray_view_of(p, &scene, Vec::new(), now, "2026-03-01", |_| true)
        }
    }

    #[test]
    fn the_tray_says_what_keeps_the_pc_awake() {
        let mut parts = Parts::default();
        // Watching off: the tray shows nothing about agents.
        assert_eq!(parts.view(&Prefs::default(), 0), TrayView::default());
        // On and idle.
        let idle = parts.view(&on(), 0);
        assert_eq!(idle.status, "Idle. Sleep is allowed.");
        assert_eq!(idle.tip, "");
        assert!(idle.rows.is_empty() && idle.apps.is_empty() && idle.holds.is_empty());
        assert_eq!((idle.today.as_str(), idle.cancel), ("", None));
        // One agent at work, Blender open, and two holds.
        let start = 1_000_000;
        parts.book.apply(&ev("UserPromptSubmit", "site"), start);
        parts.open.update(&["blender".to_string()], start);
        parts.holds.add(Hold {
            key: "pid:9:900".into(),
            label: "film".into(),
            reason: "render".into(),
            since: start,
            until: Some(start + 120 * 60_000),
            pid: 9,
            pid_start: 900,
        });
        parts.holds.add(Hold {
            key: "cwd:c:\\x".into(),
            label: "x".into(),
            reason: String::new(),
            since: start,
            until: None,
            pid: 0,
            pid_start: 0,
        });
        let later = start + 12 * 60_000;
        let busy = parts.view(&on(), later);
        let why = "1 agent working, Blender open, film asked to stay awake (render), x asked to stay awake";
        assert_eq!(busy.status, format!("Keeping awake: {why}"));
        assert_eq!(busy.tip, format!("keeping awake, {why}"));
        assert_eq!(busy.rows.len(), 1);
        assert_eq!(busy.more, 0);
        assert_eq!(
            busy.apps,
            [("Blender \u{b7} open".to_string(), "12m".to_string())]
        );
        assert_eq!(
            busy.holds,
            [
                TrayHold {
                    key: "pid:9:900".into(),
                    label: "film keeps awake \u{b7} render".into(),
                    left: "1h 48m left".into(),
                },
                TrayHold {
                    key: "cwd:c:\\x".into(),
                    label: "x keeps awake".into(),
                    left: "until released".into(),
                },
            ]
        );
        // An app that has only just opened says so.
        assert_eq!(parts.view(&on(), start + 30_000).apps[0].1, "just opened");
        // With keep-awake switched off the same things are named, and the
        // line says the PC may still sleep.
        let sleepy = Prefs {
            keep_awake: false,
            ..on()
        };
        let view = parts.view(&sleepy, later);
        assert_eq!(view.status, format!("{why}. Sleep is allowed."));
        assert_eq!(view.tip, format!("{why}, sleep allowed"));
        // The time worked today, by name.
        let both = ["agent:claude".to_string(), "app:blender".to_string()];
        parts.time.tick(0, "2026-03-01", &[]);
        parts.time.tick(60_000, "2026-03-01", &both);
        parts.time.tick(120_000, "2026-03-01", &both[..1]);
        assert_eq!(
            parts.view(&on(), later).today,
            "Today: Claude Code 2m, Blender 1m"
        );
        // Yesterday's is not today's.
        parts.time.day = "2026-02-28".into();
        assert_eq!(parts.view(&on(), later).today, "");
        // A countdown offers its way out.
        parts.countdown = Some(PowerKind::Restart);
        assert_eq!(parts.view(&on(), later).cancel, Some("restart"));
        assert_eq!(status_line("", true), "Idle. Sleep is allowed.");
        assert_eq!(tip_text("", false), "");
    }

    #[test]
    fn problems_are_said_in_plain_words() {
        let mut st = State::new();
        assert!(problems(&st, None).is_empty());
        st.errors
            .insert("codex", "the file is not valid TOML".to_string());
        st.errors.insert("claude", "access is denied".to_string());
        st.lid_problem = "The lid setting could not be changed: access is denied".into();
        st.fresh = true;
        assert_eq!(
            problems(&st, Some("Chat watching stopped.".into())),
            [
                "Claude Code: access is denied",
                "Codex: the file is not valid TOML",
                "The lid setting could not be changed: access is denied",
                "Chat watching stopped.",
                "Restart open agent sessions once to connect them",
            ]
        );
    }

    #[test]
    fn settings_read_the_time_worked_by_name() {
        let p = Prefs::default();
        let mut log = worktime::TimeLog::default();
        let all = [
            "agent:codex".to_string(),
            "app:blender".to_string(),
            "agent:aider".to_string(),
        ];
        log.tick(0, "2026-03-01", &[]);
        log.tick(60_000, "2026-03-01", &all);
        log.tick(120_000, "2026-03-01", &all[..1]);
        let today = time_payload(&p, &log, "2026-03-01");
        assert_eq!(today["day"], "2026-03-01");
        // Longest first; an agent this build does not know keeps its id.
        assert_eq!(today["todayText"], "Codex 2m, aider 1m, Blender 1m");
        assert_eq!(today["totalText"], "Codex 2m, aider 1m, Blender 1m");
        assert_eq!(
            today["rows"],
            json!([
                { "key": "agent:aider", "label": "aider", "kind": "agent", "today": 60, "total": 60 },
                { "key": "agent:codex", "label": "Codex", "kind": "agent", "today": 120, "total": 120 },
                { "key": "app:blender", "label": "Blender", "kind": "app", "today": 60, "total": 60 },
            ])
        );
        // The day after, before anything was credited: today is empty and
        // the totals stand.
        let next = time_payload(&p, &log, "2026-03-02");
        assert_eq!(next["todayText"], "");
        assert_eq!(next["totalText"], "Codex 2m, aider 1m, Blender 1m");
        assert_eq!(next["rows"][1]["today"], 0);
        assert_eq!(next["rows"][1]["total"], 120);
    }

    #[test]
    fn hooks_sync_into_a_profile_and_back_out() {
        let home = std::env::temp_dir().join(format!("aeval-agents-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        let theirs = r#"{"model":"opus"}"#;
        std::fs::write(home.join(".claude").join("settings.json"), theirs).unwrap();
        let base = "C:/Apps/Aevaleron/Aevaleron.exe --hook";
        let claude = specs::get("claude");
        // Codex is not installed here: nothing is created for it.
        assert_eq!(sync_one(specs::get("codex"), &home, base, true), Ok(false));
        assert!(!home.join(".codex").exists());
        assert_eq!(sync_one(claude, &home, base, true), Ok(true));
        let file = home.join(".claude").join("settings.json");
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(specs::is_installed(claude, Some(&text), base));
        let bak = home.join(".claude").join("settings.json.aevaleron.bak");
        assert_eq!(std::fs::read_to_string(&bak).unwrap(), theirs);
        // Already in place: the file is not rewritten.
        let stamp = std::fs::metadata(&file).unwrap().modified().unwrap();
        assert_eq!(sync_one(claude, &home, base, true), Ok(true));
        assert_eq!(std::fs::metadata(&file).unwrap().modified().unwrap(), stamp);
        assert_eq!(sync_one(claude, &home, base, false), Ok(false));
        let clean = std::fs::read_to_string(&file).unwrap();
        assert!(!clean.contains("--hook") && clean.contains("opus"));
        // A file that is not JSON is reported and left as it is.
        std::fs::write(&file, "{ nope").unwrap();
        assert!(sync_one(claude, &home, base, true).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ nope");
        // A file that is there but cannot be read as text (saved as
        // UTF-16 by a shell redirect) is not taken for a missing one: it
        // is reported, left byte for byte, and counts as not known to be
        // unconnected.
        let utf16: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain(
                "{\"model\":\"opus\"}"
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes),
            )
            .collect();
        std::fs::write(&file, &utf16).unwrap();
        let _ = std::fs::remove_file(&bak);
        let why = sync_one(claude, &home, base, true).unwrap_err();
        assert!(
            why.starts_with("~/.claude/settings.json could not be read"),
            "{why}"
        );
        assert!(sync_one(claude, &home, base, false).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), utf16);
        assert!(!bak.exists());
        assert!(connected(claude, &home, base));
        std::fs::remove_file(&file).unwrap();
        assert!(!connected(claude, &home, base));
        let _ = std::fs::remove_dir_all(&home);
    }
}
