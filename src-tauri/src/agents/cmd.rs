//! The command pipe: what `Aevaleron.exe --awake 2h "render"` and the
//! other agent commands talk to. One JSON request in, one line of plain
//! words back, each on its own connection. It is served beside the hook
//! pipe, under the same name plus ".cmd". Port of Aevalsistant's
//! AgentRequest, CommandPipe and HandleAgent.
//!
//! `answer` decides what a command gets and changes nothing but the
//! holds it is handed, so every rule here is tested without a pipe, a
//! window or a power call.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::net::windows::named_pipe::{NamedPipeServer, PipeMode, ServerOptions};

use super::apps::{self, WatchedApp};
use super::holds::{self, Hold, Holds};
use super::power::{Countdown, PowerKind};
use super::sessions::{self, CardKind, CardRequest, SessionBook};
use super::{hook, native, specs, Prefs};

/// How long the client waits for the app, and the app for the request.
pub const TIMEOUT_MS: u64 = 2_000;
/// The longest request taken.
const MAX_REQUEST: usize = 1 << 20;
/// The longest hold an agent can ask for, in minutes: a day.
pub const MAX_MINUTES: u32 = 1440;
/// How many commands are answered at once; more than this are dropped.
const MAX_CALLS: usize = 16;
/// The most of a reason, a card's title and a card's words that is kept,
/// in characters: they end up in the tray, in Settings and on a card.
pub const MAX_REASON: usize = 200;
const MAX_TITLE: usize = 120;
const MAX_DETAIL: usize = 600;

/// `text` cut to `most` characters, with "…" where it was cut.
pub fn clip(text: &str, most: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= most {
        return text.to_string();
    }
    let kept: String = text.chars().take(most.saturating_sub(1)).collect();
    format!("{}\u{2026}", kept.trim_end())
}

/// The pipe the running app answers commands on, one per Windows user.
pub fn pipe_name() -> String {
    format!("{}.cmd", hook::pipe_name())
}

/// One command, as the client sends it:
/// `{"cmd":"agent","action":"awake","minutes":120,"reason":"render",
/// "title":"","detail":"","needsYou":false,"agent":"claude","pwd":"..",
/// "host":"..","hwnd":0,"pid":0,"pidStart":0}`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Request {
    /// Always "agent".
    pub cmd: String,
    /// awake, release, sleep, restart, shutdown, notify or status.
    pub action: String,
    /// For awake; 0 holds until released.
    pub minutes: u32,
    pub reason: String,
    pub title: String,
    pub detail: String,
    pub needs_you: bool,
    /// Which coding agent ran the command.
    pub agent: String,
    /// Where it was run, and the window and agent process it came from.
    pub pwd: String,
    pub host: String,
    pub hwnd: i64,
    pub pid: u32,
    pub pid_start: u64,
}

impl Request {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// None for anything that is not an agent command.
    pub fn from_json(text: &str) -> Option<Request> {
        let r: Request = serde_json::from_str(text).ok()?;
        (r.cmd == "agent" && !r.action.is_empty()).then_some(r)
    }
}

// ------------------------------------------------------------------ client

/// Sends one request over an open pipe and waits for the answer, for
/// `TIMEOUT_MS` at most. None when no answer came.
pub fn ask(pipe: native::Pipe, json: String) -> Option<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    // The read cannot be given a time limit, so it runs on a thread that
    // is left behind if it is still waiting when the time is up.
    std::thread::spawn(move || {
        let _ = tx.send(pipe.ask(json.as_bytes()));
    });
    let bytes = rx
        .recv_timeout(Duration::from_millis(TIMEOUT_MS))
        .ok()
        .flatten()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

// ------------------------------------------------------------------ server

/// One instance of the pipe, in message mode, for one client.
pub fn open(name: &str, first: bool) -> std::io::Result<NamedPipeServer> {
    let mut options = ServerOptions::new();
    options
        .pipe_mode(PipeMode::Message)
        .first_pipe_instance(first);
    secured(&options, name)
}

/// Makes a pipe only this Windows account can open (`native::PipeSecurity`),
/// and one with Windows' defaults when that rule cannot be built or is
/// refused: a pipe that works comes before one that is locked down.
pub fn secured(options: &ServerOptions, name: &str) -> std::io::Result<NamedPipeServer> {
    if let Some(mut security) = native::PipeSecurity::new() {
        // SAFETY: a SECURITY_ATTRIBUTES that lives until the call returns.
        let made = unsafe { options.create_with_security_attributes_raw(name, security.as_ptr()) };
        match made {
            Ok(pipe) => return Ok(pipe),
            // The name is taken or gone: the plain call would say the same.
            Err(e) if e.raw_os_error() == Some(5) || e.raw_os_error() == Some(231) => {
                return Err(e)
            }
            Err(_) => {}
        }
    }
    options.create(name)
}

/// Whether `buf` holds a whole JSON value: the request has arrived.
fn complete(buf: &[u8]) -> bool {
    serde_json::from_slice::<serde::de::IgnoredAny>(buf).is_ok()
}

/// Once a request has started to arrive, the rest of it is already in the
/// pipe; this long with nothing more means there is no more.
const REST_MS: u64 = 200;

async fn read_request(client: &mut NamedPipeServer) -> String {
    use tokio::io::AsyncReadExt;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    let mut wait = Duration::from_millis(TIMEOUT_MS);
    // A long message arrives in pieces; it is whole once it parses.
    while let Ok(Ok(n)) = tokio::time::timeout(wait, client.read(&mut chunk)).await {
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > MAX_REQUEST || complete(&buf) {
            break;
        }
        wait = Duration::from_millis(REST_MS);
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// Reads one client's request, answers it with what `handle` says, and
/// stays until the client has taken the answer and hung up.
pub async fn answer_one(
    mut client: NamedPipeServer,
    handle: Arc<dyn Fn(&str) -> String + Send + Sync>,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let text = read_request(&mut client).await;
    // The handler takes locks and asks Windows things: off the runtime.
    let reply = tokio::task::spawn_blocking(move || handle(&text))
        .await
        .unwrap_or_else(|_| "Refused: the command ran into an error.".to_string());
    if client.write_all(reply.as_bytes()).await.is_err() {
        return;
    }
    let _ = client.flush().await;
    // Closing this end first could take the answer with it.
    let mut end = [0u8; 16];
    let wait = Duration::from_millis(TIMEOUT_MS);
    let _ = tokio::time::timeout(wait, client.read(&mut end)).await;
}

/// Answers commands for the life of the app. Each connection is one
/// request, answered on its own task, so a slow client never holds the
/// next.
pub async fn serve(name: String, handle: Arc<dyn Fn(&str) -> String + Send + Sync>) {
    let mut server = match open(&name, true) {
        Ok(s) => s,
        Err(e) => {
            crate::crash::write("agents-cmd-pipe", &e.to_string());
            return;
        }
    };
    // Each call holds memory, a wait and a thread: past this many at once
    // the newest is dropped, and its client says the app did not answer.
    let calls = Arc::new(tokio::sync::Semaphore::new(MAX_CALLS));
    loop {
        let connected = server.connect().await.is_ok();
        let next = loop {
            match open(&name, false) {
                Ok(s) => break s,
                Err(_) => tokio::time::sleep(Duration::from_secs(1)).await,
            }
        };
        let client = std::mem::replace(&mut server, next);
        if !connected {
            continue;
        }
        if let Ok(slot) = calls.clone().try_acquire_owned() {
            let handle = handle.clone();
            tokio::spawn(async move {
                answer_one(client, handle).await;
                drop(slot);
            });
        }
    }
}

// ----------------------------------------------------------------- answers

/// Notify me: always, only when an agent needs me, when the agent decides,
/// or never.
pub const NOTIFY_MODES: [&str; 4] = ["always", "if needed", "agent decides", "never"];

/// What a command is answered from.
pub struct World<'a> {
    pub prefs: &'a Prefs,
    pub book: &'a SessionBook,
    pub holds: &'a mut Holds,
    /// The watched apps open right now.
    pub open: &'a apps::Open,
    /// A sleep, restart or shutdown that is counting down.
    pub pending: Option<PowerKind>,
    pub now: u64,
    /// Someone is at the keyboard, with the session unlocked: there is a
    /// person to see a countdown and cancel it.
    pub present: bool,
    /// When the person last called a countdown off, while that still
    /// counts.
    pub cancelled: Option<u64>,
}

/// What a command comes to: the words sent back, and what the app does.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Answer {
    pub reply: String,
    /// The holds changed: keep-awake and the tray follow.
    pub changed: bool,
    /// A card to show.
    pub card: Option<CardRequest>,
    /// A countdown to start.
    pub countdown: Option<Countdown>,
}

fn only(reply: impl Into<String>) -> Answer {
    Answer {
        reply: reply.into(),
        ..Answer::default()
    }
}

/// "2 agents working, Blender open, rover asked to stay awake (render)":
/// what is keeping the PC awake, or would be. Empty when nothing is.
pub fn awake_reason(
    working: usize,
    open: &apps::Open,
    watched: &[WatchedApp],
    holds: &Holds,
) -> String {
    let mut parts = Vec::new();
    if working == 1 {
        parts.push("1 agent working".to_string());
    } else if working > 1 {
        parts.push(format!("{working} agents working"));
    }
    if !open.is_empty() {
        let names: Vec<String> = open
            .list()
            .iter()
            .map(|(name, _)| apps::label_of(watched, name))
            .collect();
        parts.push(format!("{} open", names.join(" and ")));
    }
    for h in holds.all() {
        if h.reason.is_empty() {
            parts.push(format!("{} asked to stay awake", h.label));
        } else {
            parts.push(format!("{} asked to stay awake ({})", h.label, h.reason));
        }
    }
    parts.join(", ")
}

/// What a sleep, restart or shutdown would cut off: busy sessions other
/// than the one asking, open watched apps, and holds other than the
/// asker's own (`own_hold`, by its key).
#[allow(clippy::too_many_arguments)]
pub fn blockers(
    book: &SessionBook,
    open: &apps::Open,
    watched: &[WatchedApp],
    holds: &Holds,
    pid: u32,
    pid_start: u64,
    asker: Option<&str>,
    own_hold: Option<&str>,
) -> Vec<String> {
    let mut list: Vec<String> = book
        .busy_blockers(pid, pid_start, asker)
        .into_iter()
        .map(|s| {
            if s.agent == "claude" {
                s.project()
            } else {
                format!("{} ({})", s.project(), specs::name_of(&s.agent))
            }
        })
        .collect();
    for (name, _) in open.list() {
        list.push(format!("{} open", apps::label_of(watched, name)));
    }
    for h in holds.all() {
        if own_hold != Some(h.key.as_str()) {
            list.push(format!("{} keeping awake", h.label));
        }
    }
    list
}

/// Why a card would not show, or None when it would. `in_front` says
/// whether the card's own window is the one in front.
pub fn unwanted(p: &Prefs, card: &CardRequest, in_front: bool) -> Option<&'static str> {
    if !p.wants(card) {
        Some("notifications are off (Aevaleron settings)")
    } else if p.notify_away && card.kind != CardKind::Info && in_front {
        Some("the user is already looking at it")
    } else {
        None
    }
}

/// Answers one command. `in_front` says whether a window is the one in
/// front (0 is never).
pub fn answer(req: &Request, w: &mut World<'_>, in_front: impl Fn(i64) -> bool) -> Answer {
    let p = w.prefs;
    let book = w.book;
    let session = book.find(req.pid, req.pid_start, &req.pwd);
    let key = holds::key_for(req.pid, req.pid_start, &req.pwd);
    let label = session
        .map(|s| s.project())
        .or_else(|| sessions::project_of(&req.pwd))
        .unwrap_or_else(|| "An agent".to_string());
    // Which agent it was, when that is known for sure: from its session,
    // or because the command named one. The command line says "claude"
    // when nothing was named, which is a guess and is not repeated.
    let agent = match session {
        Some(s) => s.agent_name(),
        None if req.agent == "claude" => String::new(),
        None => specs::known_name(&req.agent)
            .unwrap_or_default()
            .to_string(),
    };
    match req.action.as_str() {
        "awake" => {
            if !p.enabled || !p.agent_awake {
                return only(
                    "Refused: agents may not keep this computer awake (Aevaleron settings).",
                );
            }
            // A hold that holds nothing would be a promise not kept: the
            // work it is meant to protect would be cut off by an ordinary
            // sleep.
            if !p.keep_awake {
                return only("Refused: keep-awake is off (Aevaleron settings).");
            }
            let minutes = req.minutes.min(MAX_MINUTES);
            let reason = clip(&req.reason, MAX_REASON);
            w.holds.add(Hold {
                key,
                label,
                reason: reason.clone(),
                since: w.now,
                until: (minutes > 0).then(|| w.now + u64::from(minutes) * 60_000),
                pid: req.pid,
                pid_start: req.pid_start,
            });
            let reply = if minutes == 0 {
                "Keeping the computer awake until you run --awake off.".to_string()
            } else {
                let length = sessions::duration(u64::from(minutes) * 60);
                if reason.is_empty() {
                    format!("Keeping the computer awake for {length}.")
                } else {
                    format!("Keeping the computer awake for {length} ({reason}).")
                }
            };
            Answer {
                reply,
                changed: true,
                ..Answer::default()
            }
        }
        "release" => {
            if !w.holds.release(&key) {
                return only("Nothing to release.");
            }
            Answer {
                reply: "Released.".to_string(),
                changed: true,
                ..Answer::default()
            }
        }
        "sleep" | "restart" | "shutdown" => {
            let Some(kind) = PowerKind::parse(&req.action) else {
                return only("Refused: unknown command.");
            };
            let allowed = match kind {
                PowerKind::Sleep => p.agent_sleep,
                PowerKind::Restart | PowerKind::Shutdown => p.agent_power,
            };
            if !p.enabled || !allowed {
                return only(format!(
                    "Refused: agents may not {} this computer (Aevaleron settings).",
                    kind.verb()
                ));
            }
            if let Some(pending) = w.pending {
                return only(format!("Refused: a {} is already pending.", pending.word()));
            }
            // Called off a moment ago: asking again at once would make the
            // person cancel it over and over.
            if w.cancelled.is_some() {
                return only(format!(
                    "Refused: the user cancelled a moment ago. Ask them before you {} this computer.",
                    kind.verb()
                ));
            }
            // The countdown is there so a person can stop it. With nobody
            // at the keyboard there is no such person, unless they said
            // in Settings that it may go ahead without them.
            if !w.present && !p.agent_power_away {
                return only(format!(
                    "Refused: nobody is at the computer to cancel it, and the user has not allowed agents to {} it while they are away (Aevaleron settings).",
                    kind.verb()
                ));
            }
            // The asker's own hold does not stand in its own way. It is
            // kept all the same until the PC really goes: a refusal or a
            // cancel must leave what it protects protected.
            let asker = session.map(|s| s.id.clone());
            let busy = blockers(
                book,
                w.open,
                &p.watch_apps,
                w.holds,
                req.pid,
                req.pid_start,
                asker.as_deref(),
                Some(&key),
            );
            if !busy.is_empty() {
                return only(format!("Refused: still busy: {}.", busy.join(", ")));
            }
            Answer {
                reply: format!("{} unless the user cancels.", kind.title()),
                changed: false,
                card: None,
                countdown: Some(Countdown {
                    asker,
                    pid: req.pid,
                    pid_start: req.pid_start,
                    label,
                    agent,
                    hold: key,
                    ..Countdown::new(kind, w.now)
                }),
            }
        }
        "notify" => {
            let hwnd = session.map_or(req.hwnd, |s| s.hwnd);
            let card = CardRequest {
                session_id: session.map(|s| s.id.clone()),
                hwnd,
                // Where it runs, without the agent's name: that goes in
                // `agent`, and the card puts the two together.
                host: session.map_or_else(|| req.host.clone(), |s| s.host.clone()),
                kind: if req.needs_you {
                    CardKind::NeedsYou
                } else {
                    CardKind::Done
                },
                title: clip(&req.title, MAX_TITLE),
                detail: clip(&req.detail, MAX_DETAIL),
                wants_snippet: false,
                background: false,
                turn_ms: 0,
                from_agent: true,
                agent,
            };
            let why = if p.enabled {
                unwanted(p, &card, in_front(hwnd))
            } else {
                Some("notifications are off (Aevaleron settings)")
            };
            match why {
                Some(why) => only(format!("Not shown: {why}.")),
                None => Answer {
                    reply: "Shown.".to_string(),
                    card: Some(card),
                    ..Answer::default()
                },
            }
        }
        "status" => {
            let reason = awake_reason(book.busy_count(), w.open, &p.watch_apps, w.holds);
            let mut text = format!(
                "Aevaleron {}: {}",
                env!("CARGO_PKG_VERSION"),
                if reason.is_empty() { "idle" } else { &reason }
            );
            if !p.enabled {
                text.push_str(", agent watching off");
            } else if !p.keep_awake {
                text.push_str(", keep-awake off");
            }
            text.push_str(&format!(". Notify: {}", NOTIFY_MODES[p.notify_mode()]));
            if let Some(pending) = w.pending {
                text.push_str(&format!(". A {} is pending", pending.word()));
            }
            text.push('.');
            only(text)
        }
        _ => only("Refused: unknown command."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::sessions::HookEvent;

    const MIN: u64 = 60_000;

    fn on() -> Prefs {
        Prefs {
            enabled: true,
            ..Prefs::default()
        }
    }

    fn ev(name: &str, id: &str, pid: u32) -> HookEvent {
        HookEvent {
            name: name.into(),
            session_id: id.into(),
            agent: "claude".into(),
            cwd: format!("C:\\code\\{id}"),
            pid,
            pid_start: u64::from(pid) * 100,
            hwnd: i64::from(pid),
            host: "Terminal".into(),
            ..HookEvent::default()
        }
    }

    fn req(action: &str, pid: u32) -> Request {
        Request {
            cmd: "agent".into(),
            action: action.into(),
            agent: "claude".into(),
            pid,
            pid_start: u64::from(pid) * 100,
            ..Request::default()
        }
    }

    /// Everything a command is answered from, owned, for a test.
    struct Desk {
        prefs: Prefs,
        book: SessionBook,
        holds: Holds,
        open: apps::Open,
        pending: Option<PowerKind>,
        now: u64,
        /// Nobody is at the keyboard.
        away: bool,
        cancelled: Option<u64>,
    }

    impl Desk {
        fn new(prefs: Prefs) -> Desk {
            Desk {
                prefs,
                book: SessionBook::default(),
                holds: Holds::default(),
                open: apps::Open::default(),
                pending: None,
                now: 10 * MIN,
                away: false,
                cancelled: None,
            }
        }

        fn ask(&mut self, r: &Request) -> Answer {
            self.ask_with(r, false)
        }

        fn ask_with(&mut self, r: &Request, front: bool) -> Answer {
            let mut w = World {
                prefs: &self.prefs,
                book: &self.book,
                holds: &mut self.holds,
                open: &self.open,
                pending: self.pending,
                now: self.now,
                present: !self.away,
                cancelled: self.cancelled,
            };
            answer(r, &mut w, |hwnd| front && hwnd != 0)
        }
    }

    #[test]
    fn a_request_reads_back_from_its_json() {
        let r = Request {
            minutes: 90,
            reason: "render \"final\"".into(),
            pwd: "C:\\code\\rover".into(),
            hwnd: 77,
            needs_you: true,
            ..req("awake", 4)
        };
        let json = r.to_json();
        assert!(json.contains(r#""cmd":"agent""#) && json.contains(r#""needsYou":true"#));
        assert!(json.contains(r#""pidStart":400"#));
        assert_eq!(Request::from_json(&json), Some(r));
        // Aevalsistant's client sends the same shape; missing fields read
        // as empty.
        let theirs = r#"{"cmd":"agent","action":"status"}"#;
        assert_eq!(Request::from_json(theirs).unwrap().action, "status");
        for bad in [
            "",
            "hello",
            "{}",
            r#"{"cmd":"hello"}"#,
            r#"{"cmd":"agent"}"#,
            r#"{"cmd":"agent","action":"awake","minutes":-5}"#,
        ] {
            assert_eq!(Request::from_json(bad), None, "{bad}");
        }
        assert!(pipe_name().ends_with(".cmd"));
        assert!(pipe_name().starts_with(r"\\.\pipe\aevaleron.agents."));
    }

    #[test]
    fn awake_takes_a_hold_and_off_lets_it_go() {
        let mut desk = Desk::new(on());
        desk.book.apply(&ev("UserPromptSubmit", "rover", 4), 0);
        let timed = Request {
            minutes: 120,
            reason: "render".into(),
            ..req("awake", 4)
        };
        let a = desk.ask(&timed);
        assert_eq!(a.reply, "Keeping the computer awake for 2h 0m (render).");
        assert!(a.changed && a.card.is_none() && a.countdown.is_none());
        let held = desk.holds.all()[0].clone();
        assert_eq!(held.key, "pid:4:400");
        assert_eq!(held.label, "rover", "named after its session");
        assert_eq!(held.until, Some(desk.now + 120 * MIN));
        // The same agent asking again replaces its hold; "on" has no end.
        let open_ended = req("awake", 4);
        let a = desk.ask(&open_ended);
        assert_eq!(
            a.reply,
            "Keeping the computer awake until you run --awake off."
        );
        assert_eq!(desk.holds.all().len(), 1);
        assert_eq!(desk.holds.all()[0].until, None);
        // No reason, and no agent process: keyed and named by its folder.
        let bare = Request {
            minutes: 30,
            pwd: "C:\\Code\\Site".into(),
            ..req("awake", 0)
        };
        assert_eq!(desk.ask(&bare).reply, "Keeping the computer awake for 30m.");
        assert_eq!(desk.holds.all()[1].key, "cwd:c:\\code\\site");
        assert_eq!(desk.holds.all()[1].label, "Site");
        // Release is by the same key.
        let a = desk.ask(&req("release", 4));
        assert_eq!((a.reply.as_str(), a.changed), ("Released.", true));
        let a = desk.ask(&req("release", 4));
        assert_eq!(
            (a.reply.as_str(), a.changed),
            ("Nothing to release.", false)
        );
        assert_eq!(desk.holds.all().len(), 1);
    }

    #[test]
    fn the_settings_gate_what_agents_may_do() {
        let no_awake = Prefs {
            agent_awake: false,
            ..on()
        };
        let mut desk = Desk::new(no_awake);
        let a = desk.ask(&Request {
            minutes: 30,
            ..req("awake", 4)
        });
        assert_eq!(
            a.reply,
            "Refused: agents may not keep this computer awake (Aevaleron settings)."
        );
        assert!(desk.holds.is_empty() && !a.changed);
        // Sleep is allowed out of the box; restart and shutdown are not.
        assert!(desk.ask(&req("sleep", 4)).countdown.is_some());
        for (action, verb) in [("restart", "restart"), ("shutdown", "shut down")] {
            let a = desk.ask(&req(action, 4));
            assert_eq!(
                a.reply,
                format!("Refused: agents may not {verb} this computer (Aevaleron settings).")
            );
            assert!(a.countdown.is_none());
        }
        desk.prefs.agent_sleep = false;
        desk.prefs.agent_power = true;
        assert_eq!(
            desk.ask(&req("sleep", 4)).reply,
            "Refused: agents may not put to sleep this computer (Aevaleron settings)."
        );
        let a = desk.ask(&req("restart", 4));
        assert_eq!(a.reply, "Restarting in 60 seconds unless the user cancels.");
        assert_eq!(a.countdown.unwrap().due, desk.now + 60_000);
        let a = desk.ask(&req("shutdown", 4));
        assert_eq!(
            a.reply,
            "Shutting down in 60 seconds unless the user cancels."
        );
        // With agent watching off, nothing is allowed.
        let mut off = Desk::new(Prefs::default());
        for action in ["awake", "sleep", "restart", "shutdown"] {
            let a = off.ask(&req(action, 4));
            assert!(a.reply.starts_with("Refused: agents may not "), "{action}");
            assert!(!a.changed && a.countdown.is_none());
        }
        assert_eq!(
            off.ask(&req("notify", 4)).reply,
            "Not shown: notifications are off (Aevaleron settings)."
        );
        assert_eq!(
            desk.ask(&req("dance", 4)).reply,
            "Refused: unknown command."
        );
    }

    #[test]
    fn a_power_off_is_refused_while_anything_else_is_busy() {
        let mut desk = Desk::new(on());
        desk.book.apply(&ev("UserPromptSubmit", "rover", 4), 0);
        // The asker alone: its own busy turn does not block it.
        let a = desk.ask(&req("sleep", 4));
        assert_eq!(
            a.reply,
            "Going to sleep in 15 seconds unless the user cancels."
        );
        let c = a.countdown.unwrap();
        assert_eq!((c.kind, c.due), (PowerKind::Sleep, desk.now + 15_000));
        assert_eq!(c.asker.as_deref(), Some("rover"));
        assert_eq!((c.pid, c.pid_start, c.label.as_str()), (4, 400, "rover"));
        // Another busy session, an open watched app and somebody's hold.
        let mut codex = ev("UserPromptSubmit", "codex:site", 5);
        codex.agent = "codex".into();
        codex.cwd = "C:\\code\\site".into();
        desk.book.apply(&codex, 1);
        desk.book.apply(&ev("UserPromptSubmit", "idle", 6), 2);
        desk.book.apply(&ev("Stop", "idle", 6), 3);
        desk.open.update(&["blender".to_string()], 4);
        desk.holds.add(Hold {
            key: "pid:9:900".into(),
            label: "film".into(),
            reason: "render".into(),
            since: 0,
            until: None,
            pid: 9,
            pid_start: 900,
        });
        let a = desk.ask(&req("sleep", 4));
        assert_eq!(
            a.reply,
            "Refused: still busy: site (Codex), Blender open, film keeping awake."
        );
        assert!(a.countdown.is_none() && !a.changed);
        // The asker's own hold does not stand in its way, and it is kept:
        // a refusal must not leave the render it protects open to an
        // ordinary sleep.
        desk.holds.add(Hold {
            key: "pid:4:400".into(),
            label: "rover".into(),
            reason: String::new(),
            since: 0,
            until: None,
            pid: 4,
            pid_start: 400,
        });
        let a = desk.ask(&req("sleep", 4));
        assert!(a.reply.starts_with("Refused: still busy") && !a.changed);
        assert!(!a.reply.contains("rover keeping awake"));
        assert_eq!(desk.holds.all().len(), 2, "the asker's hold is still held");
        // With nothing else in the way the countdown starts, names the
        // hold to let go when the PC really goes, and still keeps it.
        let mut alone = Desk::new(on());
        alone.holds.add(desk.holds.all()[1].clone());
        let a = alone.ask(&req("sleep", 4));
        let c = a.countdown.unwrap();
        assert_eq!((c.hold.as_str(), c.left), ("pid:4:400", 15_000));
        assert!(!a.changed && alone.holds.all().len() == 1);
        let none = apps::Open::default();
        let watched = apps::defaults();
        assert!(blockers(
            &alone.book,
            &none,
            &watched,
            &alone.holds,
            4,
            400,
            None,
            Some(&c.hold)
        )
        .is_empty());
        assert_eq!(
            blockers(
                &alone.book,
                &none,
                &watched,
                &alone.holds,
                4,
                400,
                None,
                None
            ),
            ["rover keeping awake"]
        );
        // One countdown at a time.
        desk.pending = Some(PowerKind::Restart);
        assert_eq!(
            desk.ask(&req("sleep", 4)).reply,
            "Refused: a restart is already pending."
        );
    }

    #[test]
    fn the_blockers_are_listed_again_when_the_time_is_up() {
        let mut book = SessionBook::default();
        book.apply(&ev("UserPromptSubmit", "rover", 4), 0);
        let open = apps::Open::default();
        let holds = Holds::default();
        let watched = apps::defaults();
        // Still only the asker: nothing in the way.
        assert!(blockers(&book, &open, &watched, &holds, 4, 400, Some("rover"), None).is_empty());
        // The asker's session ended and another started meanwhile.
        book.apply(&ev("SessionEnd", "rover", 4), 1);
        book.apply(&ev("UserPromptSubmit", "site", 5), 2);
        assert_eq!(
            blockers(&book, &open, &watched, &holds, 4, 400, Some("rover"), None),
            ["site"]
        );
    }

    #[test]
    fn a_power_off_needs_someone_there_to_cancel_it() {
        let mut desk = Desk::new(Prefs {
            agent_power: true,
            ..on()
        });
        // Nobody at the keyboard: refused, for every kind.
        desk.away = true;
        for (action, verb) in [
            ("sleep", "put to sleep"),
            ("restart", "restart"),
            ("shutdown", "shut down"),
        ] {
            let a = desk.ask(&req(action, 4));
            assert_eq!(
                a.reply,
                format!("Refused: nobody is at the computer to cancel it, and the user has not allowed agents to {verb} it while they are away (Aevaleron settings).")
            );
            assert!(a.countdown.is_none() && !a.changed);
            assert_eq!(crate::agents::cli::exit_code(&a.reply), 1);
        }
        // Unless the person said it may go ahead without them.
        desk.prefs.agent_power_away = true;
        assert!(desk.ask(&req("sleep", 4)).countdown.is_some());
        // The person called one off a moment ago: asking again is refused,
        // whichever kind, present or not.
        desk.away = false;
        desk.cancelled = Some(desk.now - 1_000);
        for action in ["sleep", "restart", "shutdown"] {
            let a = desk.ask(&req(action, 4));
            assert!(
                a.reply
                    .starts_with("Refused: the user cancelled a moment ago."),
                "{action}"
            );
            assert!(a.countdown.is_none());
        }
        desk.cancelled = None;
        assert!(desk.ask(&req("restart", 4)).countdown.is_some());
    }

    #[test]
    fn a_hold_that_would_hold_nothing_is_refused() {
        let mut desk = Desk::new(Prefs {
            keep_awake: false,
            ..on()
        });
        let a = desk.ask(&Request {
            minutes: 120,
            ..req("awake", 4)
        });
        assert_eq!(a.reply, "Refused: keep-awake is off (Aevaleron settings).");
        assert!(desk.holds.is_empty() && !a.changed);
    }

    #[test]
    fn long_words_from_an_agent_are_cut() {
        assert_eq!(clip("  short  ", 10), "short");
        assert_eq!(clip("abcdefghij", 10), "abcdefghij");
        assert_eq!(clip("abcdefghijk", 10), "abcdefghi\u{2026}");
        assert_eq!(clip(&"é".repeat(500), 200).chars().count(), 200);
        let mut desk = Desk::new(on());
        let a = desk.ask(&Request {
            minutes: 30,
            reason: "r".repeat(100_000),
            ..req("awake", 4)
        });
        assert_eq!(desk.holds.all()[0].reason.chars().count(), MAX_REASON);
        assert!(a.reply.len() < 300);
        let card = desk
            .ask(&Request {
                title: "t".repeat(100_000),
                detail: "d".repeat(100_000),
                ..req("notify", 4)
            })
            .card
            .unwrap();
        assert_eq!(card.title.chars().count(), MAX_TITLE);
        assert_eq!(card.detail.chars().count(), MAX_DETAIL);
    }

    #[test]
    fn notify_shows_a_card_unless_the_rules_say_no() {
        let mut desk = Desk::new(on());
        desk.book.apply(&ev("UserPromptSubmit", "rover", 4), 0);
        let note = Request {
            title: "Render finished".into(),
            detail: "All 240 frames are in out/.".into(),
            ..req("notify", 4)
        };
        let a = desk.ask(&note);
        assert_eq!(a.reply, "Shown.");
        let card = a.card.unwrap();
        assert_eq!(card.kind, CardKind::Done);
        assert_eq!(card.title, "Render finished");
        assert_eq!(card.session_id.as_deref(), Some("rover"));
        assert_eq!((card.hwnd, card.host.as_str()), (4, "Terminal"));
        assert!(card.from_agent && !card.wants_snippet);
        // The session is Claude Code's, so the card can say who wrote it.
        assert_eq!(card.agent, "Claude Code");
        let urgent = Request {
            needs_you: true,
            ..note.clone()
        };
        assert_eq!(desk.ask(&urgent).card.unwrap().kind, CardKind::NeedsYou);
        // From a folder no session is known for: the client's own window.
        let stray = Request {
            hwnd: 55,
            host: "VS Code".into(),
            ..Request {
                pid: 0,
                pid_start: 0,
                ..note.clone()
            }
        };
        let card = desk.ask(&stray).card.unwrap();
        assert_eq!(card.session_id, None);
        assert_eq!((card.hwnd, card.host.as_str()), (55, "VS Code"));
        // No session, and the command named no agent ("claude" is only
        // what the command line says when nothing was named): no guess.
        assert_eq!(card.agent, "");
        let named = Request {
            agent: "codex".into(),
            ..stray.clone()
        };
        assert_eq!(desk.ask(&named).card.unwrap().agent, "Codex");
        let unknown = Request {
            agent: "nope".into(),
            ..stray.clone()
        };
        assert_eq!(desk.ask(&unknown).card.unwrap().agent, "");
        // Another agent's session: its name once, in `agent`, and the
        // window alone as the place.
        let mut codex = ev("UserPromptSubmit", "codex:site", 5);
        codex.agent = "codex".into();
        codex.cwd = "C:\\code\\site".into();
        desk.book.apply(&codex, 1);
        let from_codex = Request {
            pwd: "C:\\code\\site".into(),
            ..Request {
                title: "Deploy finished".into(),
                ..req("notify", 5)
            }
        };
        let card = desk.ask(&from_codex).card.unwrap();
        assert_eq!(card.session_id.as_deref(), Some("codex:site"));
        assert_eq!(
            (card.agent.as_str(), card.host.as_str()),
            ("Codex", "Terminal")
        );
        // "If needed" and "agent decides" still show what the agent sends;
        // "never" does not.
        desk.prefs.set_notify_mode(1);
        assert_eq!(desk.ask(&note).reply, "Shown.");
        desk.prefs.set_notify_mode(2);
        assert_eq!(desk.ask(&note).reply, "Shown.");
        desk.prefs.set_notify_mode(3);
        let a = desk.ask(&note);
        assert_eq!(
            a.reply,
            "Not shown: notifications are off (Aevaleron settings)."
        );
        assert!(a.card.is_none());
        // With "not when I am already looking", the window in front decides.
        desk.prefs.set_notify_mode(0);
        desk.prefs.notify_away = true;
        assert_eq!(desk.ask_with(&note, false).reply, "Shown.");
        assert_eq!(
            desk.ask_with(&note, true).reply,
            "Not shown: the user is already looking at it."
        );
    }

    #[test]
    fn status_says_what_is_keeping_the_pc_awake() {
        let version = env!("CARGO_PKG_VERSION");
        let mut desk = Desk::new(on());
        assert_eq!(
            desk.ask(&req("status", 0)).reply,
            format!("Aevaleron {version}: idle. Notify: always.")
        );
        desk.book.apply(&ev("UserPromptSubmit", "a", 4), 0);
        desk.book.apply(&ev("UserPromptSubmit", "b", 5), 0);
        desk.open.update(&["blender".to_string()], 0);
        desk.holds.add(Hold {
            key: "k".into(),
            label: "film".into(),
            reason: "render".into(),
            since: 0,
            until: None,
            pid: 0,
            pid_start: 0,
        });
        desk.prefs.keep_awake = false;
        desk.prefs.set_notify_mode(2);
        desk.pending = Some(PowerKind::Sleep);
        assert_eq!(
            desk.ask(&req("status", 0)).reply,
            format!(
                "Aevaleron {version}: 2 agents working, Blender open, film asked to stay awake (render), \
                 keep-awake off. Notify: agent decides. A sleep is pending."
            )
        );
        let mut off = Desk::new(Prefs::default());
        assert_eq!(
            off.ask(&req("status", 0)).reply,
            format!("Aevaleron {version}: idle, agent watching off. Notify: always.")
        );
        // One agent is "1 agent"; a hold with no reason has no brackets.
        let mut holds = Holds::default();
        holds.add(Hold {
            key: "k".into(),
            label: "film".into(),
            reason: String::new(),
            since: 0,
            until: None,
            pid: 0,
            pid_start: 0,
        });
        let none = apps::Open::default();
        assert_eq!(
            awake_reason(1, &none, &[], &holds),
            "1 agent working, film asked to stay awake"
        );
        assert_eq!(awake_reason(0, &none, &[], &Holds::default()), "");
    }

    /// A pipe name no other test, and no running app, uses.
    fn unique_pipe(tag: &str) -> String {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!(
            r"\\.\pipe\aevaleron.test.cmd.{tag}.{}.{nanos}",
            std::process::id()
        )
    }

    /// Serves `requests` connections on a runtime of its own, as the app
    /// does, while `client` runs on this thread.
    fn round_trip<R>(
        name: &str,
        requests: usize,
        handle: impl Fn(&str) -> String + Send + Sync + 'static,
        client: impl FnOnce() -> R,
    ) -> R {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let handle: Arc<dyn Fn(&str) -> String + Send + Sync> = Arc::new(handle);
        // The first instance exists before the client looks for it.
        let first = {
            let _in = rt.enter();
            open(name, true).unwrap()
        };
        let name = name.to_string();
        let server = std::thread::spawn(move || {
            rt.block_on(async move {
                let mut waiting = Some(first);
                for i in 0..requests {
                    let Some(client) = waiting.take() else { return };
                    client.connect().await.unwrap();
                    // The next instance exists before this one is answered,
                    // so the next client never finds the pipe gone.
                    if i + 1 < requests {
                        waiting = Some(open(&name, false).unwrap());
                    }
                    answer_one(client, handle.clone()).await;
                }
            });
        });
        let out = client();
        server.join().unwrap();
        out
    }

    #[test]
    fn a_command_goes_over_the_pipe_and_its_answer_comes_back() {
        let name = unique_pipe("round");
        let seen = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let log = seen.clone();
        let handle = move |text: &str| {
            log.lock().push(text.to_string());
            match Request::from_json(text) {
                Some(r) => format!("Refused: still busy: {} ({}).", r.reason, r.minutes),
                None => "Refused: not an agent command.".to_string(),
            }
        };
        let r = Request {
            minutes: 90,
            reason: "render".into(),
            ..req("awake", 4)
        };
        let json = r.to_json();
        let reply = round_trip(&name, 2, handle, || {
            let pipe = native::Pipe::open(&name, 2_000).unwrap();
            let first = ask(pipe, json.clone());
            // A second client is served by the next instance.
            let pipe = native::Pipe::open(&name, 2_000).unwrap();
            let second = ask(pipe, r#"{"cmd":"hello"}"#.to_string());
            (first, second)
        });
        assert_eq!(
            reply.0.as_deref(),
            Some("Refused: still busy: render (90).")
        );
        assert_eq!(reply.1.as_deref(), Some("Refused: not an agent command."));
        assert_eq!(seen.lock().len(), 2);
        assert_eq!(seen.lock()[0], json);
        // The pipe is gone with its server.
        assert_eq!(
            native::Pipe::open(&name, 50).err(),
            Some(native::PipeError::Absent)
        );
    }

    #[test]
    fn a_long_command_and_a_long_answer_survive_the_pipe() {
        let name = unique_pipe("long");
        // Longer than one read on either side, with text that is not ASCII.
        let detail = "Rendered frame 240, termin\u{e9} \u{5b8c}\u{6210}. ".repeat(900);
        assert!(detail.len() > 20_000);
        let r = Request {
            title: "Render finished".into(),
            detail: detail.clone(),
            ..req("notify", 4)
        };
        let json = r.to_json();
        let handle = |text: &str| match Request::from_json(text) {
            Some(r) => format!("Shown. {}", r.detail),
            None => "Refused: not an agent command.".to_string(),
        };
        let reply = round_trip(&name, 1, handle, || {
            let pipe = native::Pipe::open(&name, 2_000).unwrap();
            ask(pipe, json)
        });
        assert_eq!(reply, Some(format!("Shown. {detail}")));
    }

    #[test]
    fn a_request_that_is_not_json_is_still_answered_quickly() {
        let name = unique_pipe("junk");
        let handle = |text: &str| format!("got {} bytes", text.len());
        let started = std::time::Instant::now();
        let reply = round_trip(&name, 1, handle, || {
            let pipe = native::Pipe::open(&name, 2_000).unwrap();
            // Nothing says where this ends: the server gives it a moment
            // for more, then answers what it has.
            ask(pipe, "hello".to_string())
        });
        assert_eq!(reply.as_deref(), Some("got 5 bytes"));
        assert!(started.elapsed() < Duration::from_millis(TIMEOUT_MS));
    }
}
