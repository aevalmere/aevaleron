//! Taking over from Aevalsistant, the tray app this part of Aevaleron is a
//! port of. Both do the same job, so with both running every card shows
//! twice. "Replace Aevalsistant" in Settings asks Aevalsistant to close,
//! points each coding agent at this app instead, swaps the section in
//! `~/.claude/CLAUDE.md`, stops Aevalsistant starting with Windows, and
//! brings its settings and its time worked over. Its files stay on disk.
//!
//! Every step is reported. One that fails is said, and neither stops nor
//! undoes the others; doing it again does only what is still left.
//!
//! Files are reached through `Roots` and everything else (is it running,
//! its pipe, the registry, this app's own settings) through `World`, so
//! the tests run all of it against temp folders and a pretend PC.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use parking_lot::Mutex;
use serde_json::{json, Map, Value};

use super::{guide, specs, Prefs};

/// How long Aevalsistant gets to close once asked: 25 looks, 200 ms apart.
/// It saves its settings and its times on the way out, and those are read
/// next.
const QUIT_LOOKS: u32 = 25;
const QUIT_PAUSE_MS: u64 = 200;
/// What Aevalsistant's pipe takes as "close now" (its `OnMessage`).
const QUIT: &[u8] = br#"{"cmd":"quit"}"#;
/// Its pipe serves one caller at a time, so it can be busy or between two
/// for a moment: 20 tries, 20 ms apart, the 400 ms its own client waits.
const PIPE_TRIES: u32 = 20;
const PIPE_PAUSE_MS: u64 = 20;
/// The mutex its running copy holds, which is how it tells itself.
const THEIR_MUTEX: &str = r"Local\Aevalsistant.Instance";
const THEIR_FOLDER: &str = "Aevalsistant";
const THEIR_EXE: &str = "Aevalsistant.exe";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "Aevalsistant";

/// Where the files are.
pub struct Roots {
    /// The person's home folder, where the agents keep their config.
    pub home: PathBuf,
    /// Aevalsistant's own folder, `%LOCALAPPDATA%\Aevalsistant`.
    pub theirs: PathBuf,
    /// Where this app notes what a takeover changed, so it can be undone:
    /// a file in its own data folder.
    pub undo: PathBuf,
}

/// Everything a takeover touches that is not a file under `Roots`.
pub trait World {
    /// Whether Aevalsistant is running.
    fn running(&self) -> bool;
    /// Asks it to close, over its pipe.
    fn ask_quit(&self) -> Result<(), String>;
    /// Waits, while it closes.
    fn pause(&self, ms: u64);
    /// Whether it starts with Windows.
    fn autostart(&self) -> bool;
    /// The command Windows runs for it at sign-in, kept so an undo can put
    /// it back. None when there is none or it cannot be read.
    fn autostart_command(&self) -> Option<String>;
    fn remove_autostart(&self) -> Result<(), String>;
    /// Undo: it starts with Windows again, with `command`.
    fn restore_autostart(&self, command: &str) -> Result<(), String>;
    /// Undo: this app's agent settings as they were before the takeover.
    fn restore_settings(&self, agents: &Value) -> Result<(), String>;
    /// Now, as backup names carry it: "20261225-101112".
    fn stamp(&self) -> String;
    /// Makes the imported settings this app's own; agent watching is on
    /// afterwards.
    fn keep_settings(&self, got: &Imported) -> Result<(), String>;
    /// Adds Aevalsistant's times to this app's.
    fn keep_time(&self, theirs: &Times) -> Result<(), String>;
    /// Remembers that the settings and the times have been brought over,
    /// so a second takeover leaves this app's own alone and adds no time
    /// twice.
    fn remember(&self);
}

/// What this app brings to a takeover.
pub struct Ours {
    /// Its settings as they are now.
    pub prefs: Prefs,
    /// Its exe, as a shell command carries it (`specs::hook_path`).
    pub exe: String,
}

// ------------------------------------------------------------------ status

/// What of Aevalsistant is on this PC.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// Its exe is in its folder.
    pub installed: bool,
    pub running: bool,
    /// The agents whose config still runs it, by id.
    pub hooks: Vec<&'static str>,
    /// Its section is in `~/.claude/CLAUDE.md`.
    pub guide: bool,
    /// It starts with Windows.
    pub autostart: bool,
    /// A takeover has been done on this profile.
    pub taken_over: bool,
    /// A takeover left a note of what it changed: it can be undone.
    pub can_undo: bool,
    /// The files a takeover would change, as a person writes them.
    pub files: Vec<String>,
}

/// "A", "A and B", "A, B and C".
fn list(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_string(),
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
    }
}

impl Status {
    /// Whether Aevalsistant is still doing something here.
    pub fn pending(&self) -> bool {
        self.running || self.autostart || self.guide || !self.hooks.is_empty()
    }

    /// Whether Settings has a reason to offer the takeover.
    pub fn offer(&self) -> bool {
        self.pending() || (self.installed && !self.taken_over)
    }

    /// One sentence for Settings.
    pub fn summary(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.running {
            parts.push("is running".into());
        }
        if self.autostart {
            parts.push("starts with Windows".into());
        }
        if !self.hooks.is_empty() {
            let names: Vec<&str> = self.hooks.iter().map(|id| specs::name_of(id)).collect();
            parts.push(format!("is called by {}", list(&names)));
        }
        if self.guide {
            parts.push("has its section in ~/.claude/CLAUDE.md".into());
        }
        if !parts.is_empty() {
            let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
            return format!("Aevalsistant {}.", list(&parts));
        }
        match (self.installed, self.taken_over) {
            (_, true) => {
                "Aevaleron has taken over from Aevalsistant. Its files are still on this PC.".into()
            }
            (true, false) => {
                "Aevalsistant is on this PC but not in use. Its settings can still be brought over."
                    .into()
            }
            (false, false) => "Aevalsistant is not on this PC.".into(),
        }
    }

    pub fn to_json(&self) -> Value {
        let names: Vec<&str> = self.hooks.iter().map(|id| specs::name_of(id)).collect();
        json!({
            "installed": self.installed,
            "running": self.running,
            "hooks": self.hooks,
            "hookNames": names,
            "guide": self.guide,
            "autostart": self.autostart,
            "takenOver": self.taken_over,
            "canUndo": self.can_undo,
            "files": self.files,
            "pending": self.pending(),
            "offer": self.offer(),
            "summary": self.summary(),
        })
    }
}

pub fn status_in(roots: &Roots, world: &dyn World, taken_over: bool) -> Status {
    let hooks: Vec<&'static str> = specs::ALL
        .iter()
        .filter(|a| specs::aevalsistant_in(a, &roots.home))
        .map(|a| a.id)
        .collect();
    let guide = std::fs::read_to_string(guide::file_in(&roots.home))
        .is_ok_and(|text| guide::has_theirs(&text));
    // Every installed agent's hooks file is written (this app's hooks go
    // in), and CLAUDE.md where Claude Code is installed.
    let mut files: Vec<String> = specs::ALL
        .iter()
        .filter(|a| roots.home.join(a.dir).is_dir())
        .map(specs::shown)
        .collect();
    if roots.home.join(".claude").is_dir() {
        files.push("~/.claude/CLAUDE.md".into());
    }
    Status {
        can_undo: roots.undo.is_file(),
        files,
        installed: roots.theirs.join(THEIR_EXE).is_file(),
        running: world.running(),
        hooks,
        guide,
        autostart: world.autostart(),
        taken_over,
    }
}

// ------------------------------------------------------------------ import

/// The `key=value` lines of one of Aevalsistant's files, trimmed as it
/// trims them.
fn pairs(ini: &str) -> impl Iterator<Item = (&str, &str)> {
    ini.trim_start_matches('\u{feff}')
        .lines()
        .filter_map(|line| {
            let (key, value) = line.split_once('=')?;
            let key = key.trim();
            (!key.is_empty()).then_some((key, value.trim()))
        })
}

/// Aevalsistant's switches: its key, this app's key, and what it means
/// when its file does not say (`Settings` in its Core.cs).
const SWITCHES: [(&str, &str, bool); 20] = [
    ("awake", "keepAwake", true),
    ("lid", "lidAwake", false),
    ("display", "displayOn", false),
    ("chats", "chats", true),
    ("notifyDone", "notifyDone", true),
    ("notifyBackgroundDone", "notifyBackgroundDone", false),
    ("notifyNeedsYou", "notifyNeedsYou", true),
    ("notifyBackgroundNeedsYou", "notifyBackgroundNeedsYou", true),
    ("sound", "sound", true),
    ("expand", "expandOnHover", true),
    ("altTab", "altTab", true),
    ("children", "showChildren", true),
    ("watchAppsOn", "watchAppsOn", true),
    ("notifyAway", "notifyAway", false),
    ("remind", "remind", false),
    ("agentAwake", "agentAwake", true),
    ("agentSleep", "agentSleep", true),
    ("agentPower", "agentPower", false),
    ("agentGuide", "agentGuide", true),
    ("agentDecides", "agentDecides", false),
];

/// The switches (by this app's key) that a silent `settings.ini` does not
/// turn on.
const CAUTIOUS: [&str; 3] = ["agentSleep", "agentPower", "chats"];

/// Its choices from a short list: the key (the same in both apps), what it
/// means when the file does not say, and the highest it takes.
const LEVELS: [(&str, u8, u8); 5] = [
    ("soundStyle", 0, 4),
    ("volume", 2, 4),
    ("cardTime", 1, 2),
    ("minTurn", 0, 3),
    ("remindAfter", 1, 2),
];

/// Aevalsistant's settings as this app keeps them.
#[derive(Clone, Debug, PartialEq)]
pub struct Imported {
    /// The `agents` settings to change, by this app's key.
    pub patch: Map<String, Value>,
    /// Its lid override, when it closed without undoing it: the lid
    /// setting to put back later, as `lidSaved` keeps it.
    pub lid_saved: String,
}

impl Imported {
    /// Nothing to bring over: agent watching is switched on and the rest
    /// stays as it is.
    fn only_on() -> Imported {
        let mut patch = Map::new();
        patch.insert("enabled".into(), json!(true));
        Imported {
            patch,
            lid_saved: String::new(),
        }
    }
}

/// Its watched apps, "blender|Blender|1,obs64|OBS Studio|0", as this app
/// lists them (`WatchedApp.ParseList`).
fn watched(list: &str) -> Vec<Value> {
    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for entry in list.split(',') {
        let mut fields = entry.split('|');
        let name = fields.next().unwrap_or_default().trim().to_lowercase();
        if name.is_empty() || seen.contains(&name) {
            continue;
        }
        let label = fields.next().map(str::trim).filter(|l| !l.is_empty());
        let on = fields.next().is_none_or(|f| f.trim() != "0");
        out.push(json!({ "name": name, "label": label.unwrap_or(&name), "on": on }));
        seen.push(name);
    }
    out
}

/// Reads Aevalsistant's `settings.ini`. What it does not say is taken as
/// Aevalsistant takes it, so this app behaves the way that one did.
pub fn import_settings(ini: &str) -> Imported {
    // A key written twice: the last line wins, as in its own reader.
    let find = |key: &str| pairs(ini).filter(|(k, _)| *k == key).last().map(|(_, v)| v);
    let mut patch = Map::new();
    // A takeover switches agent watching on. Its own master switch only
    // covered the agents' hooks, so "off" there is every agent off here.
    patch.insert("enabled".into(), json!(true));
    let hooks_on = find("hooks").is_none_or(|v| v == "1");
    let off: Vec<&str> = find("agentsOff")
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .collect();
    let agents_off: Vec<&str> = specs::ALL
        .iter()
        .map(|a| a.id)
        .filter(|id| !hooks_on || off.contains(id))
        .collect();
    patch.insert("agentsOff".into(), json!(agents_off));
    for (theirs, ours, default) in SWITCHES {
        let said = find(theirs);
        // What lets an agent put the PC to sleep or shut it down, and what
        // reads other apps' windows, is switched on only by a file that
        // says so: without a line for it, this app's own setting stays.
        if said.is_none() && CAUTIOUS.contains(&ours) {
            continue;
        }
        let on = said.map_or(default, |v| v == "1");
        patch.insert(ours.into(), json!(on));
    }
    for (key, default, most) in LEVELS {
        let level = find(key)
            .and_then(|v| v.parse::<u8>().ok())
            .filter(|n| *n <= most)
            .unwrap_or(default);
        patch.insert(key.into(), json!(level));
    }
    let apps = match find("watchApps") {
        Some(list) => watched(list),
        None => watched("blender|Blender|1"),
    };
    patch.insert("watchApps".into(), Value::Array(apps));
    // Aevalsistant always watches Freebuff.
    patch.insert("freebuff".into(), json!(true));
    Imported {
        patch,
        lid_saved: find("lidSaved").unwrap_or_default().to_string(),
    }
}

/// `now` with imported settings laid over it.
fn with_patch(now: &Prefs, patch: &Map<String, Value>) -> Prefs {
    let Ok(Value::Object(mut all)) = serde_json::to_value(now) else {
        return now.clone();
    };
    for (key, value) in patch {
        all.insert(key.clone(), value.clone());
    }
    serde_json::from_value(Value::Object(all)).unwrap_or_else(|_| now.clone())
}

/// Aevalsistant's time worked, in seconds as its `time.ini` has them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Times {
    /// The day `today` is of, "2026-03-01".
    pub day: String,
    pub today: BTreeMap<String, f64>,
    pub total: BTreeMap<String, f64>,
}

impl Times {
    pub fn is_empty(&self) -> bool {
        self.today.is_empty() && self.total.is_empty()
    }
}

/// Reads Aevalsistant's `time.ini`: `day=`, `today.<key>=secs` and
/// `total.<key>=secs`. Its keys ("agent:claude", "app:blender") are this
/// app's too.
pub fn import_time(ini: &str) -> Times {
    let mut times = Times::default();
    for (key, value) in pairs(ini) {
        if key == "day" {
            times.day = value.to_string();
            continue;
        }
        let secs = value.parse::<f64>().ok();
        let Some(secs) = secs.filter(|s| s.is_finite() && *s >= 0.0) else {
            continue;
        };
        if let Some(what) = key.strip_prefix("today.") {
            times.today.insert(what.to_string(), secs);
        } else if let Some(what) = key.strip_prefix("total.") {
            times.total.insert(what.to_string(), secs);
        }
    }
    times
}

/// This app's time log, as the store keeps it under `agentsTime`, with
/// Aevalsistant's added. Totals add up. Today's add up only when its log
/// is of `today`; then a log of ours from another day is old and starts
/// again, as it would at the next look.
pub fn merge_time(ours: &Value, theirs: &Times, today: &str) -> Value {
    let table = |key: &str| -> BTreeMap<String, f64> {
        let Some(map) = ours.get(key).and_then(Value::as_object) else {
            return BTreeMap::new();
        };
        map.iter()
            .filter_map(|(k, v)| {
                let secs = v.as_f64().filter(|s| s.is_finite() && *s >= 0.0)?;
                Some((k.clone(), secs))
            })
            .collect()
    };
    let add = |into: &mut BTreeMap<String, f64>, from: &BTreeMap<String, f64>| {
        for (key, secs) in from {
            *into.entry(key.clone()).or_insert(0.0) += secs;
        }
    };
    let whole = |t: &BTreeMap<String, f64>| -> Value {
        let map: Map<String, Value> = t
            .iter()
            .map(|(k, secs)| (k.clone(), json!(secs.round() as u64)))
            .collect();
        Value::Object(map)
    };
    let our_day = ours.get("day").and_then(Value::as_str).unwrap_or_default();
    let mut total = table("total");
    add(&mut total, &theirs.total);
    let (day, today_table) = if theirs.day == today && !theirs.today.is_empty() {
        let mut both = if our_day == today {
            table("today")
        } else {
            BTreeMap::new()
        };
        add(&mut both, &theirs.today);
        (today, both)
    } else {
        (our_day, table("today"))
    };
    json!({ "day": day, "today": whole(&today_table), "total": whole(&total) })
}

// ------------------------------------------------------------------- steps

/// How a step ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// There was nothing for it to do.
    Skipped,
    Failed,
}

/// One step of a takeover, as Settings lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub id: &'static str,
    pub title: &'static str,
    pub state: Outcome,
    /// What happened, and what to do when it failed.
    pub detail: String,
}

impl Step {
    pub fn to_json(&self) -> Value {
        let state = match self.state {
            Outcome::Done => "done",
            Outcome::Skipped => "skipped",
            Outcome::Failed => "failed",
        };
        json!({ "id": self.id, "title": self.title, "state": state, "detail": self.detail })
    }
}

/// A step under way: its name, waiting for how it ended.
struct Doing(&'static str, &'static str);

impl Doing {
    fn end(&self, state: Outcome, detail: impl Into<String>) -> Step {
        Step {
            id: self.0,
            title: self.1,
            state,
            detail: detail.into(),
        }
    }
    fn done(&self, detail: impl Into<String>) -> Step {
        self.end(Outcome::Done, detail)
    }
    fn skipped(&self, detail: impl Into<String>) -> Step {
        self.end(Outcome::Skipped, detail)
    }
    fn failed(&self, detail: impl Into<String>) -> Step {
        self.end(Outcome::Failed, detail)
    }
}

/// A file's text; None when there is no such file.
fn read(file: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(file) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

fn quit(world: &dyn World) -> Step {
    let step = Doing("quit", "Close Aevalsistant");
    if !world.running() {
        return step.skipped("Aevalsistant was not running.");
    }
    let again = "Close it from its icon next to the clock, then do this again.";
    if let Err(why) = world.ask_quit() {
        // It may have closed by itself in that moment.
        world.pause(QUIT_PAUSE_MS);
        if !world.running() {
            return step.done("Aevalsistant closed.");
        }
        return step.failed(format!(
            "Aevalsistant could not be asked to close ({why}). {again}"
        ));
    }
    for _ in 0..QUIT_LOOKS {
        world.pause(QUIT_PAUSE_MS);
        if !world.running() {
            return step.done("Aevalsistant closed.");
        }
    }
    step.failed(format!(
        "Aevalsistant was asked to close but is still running. {again}"
    ))
}

/// "X reports", "X and Y report".
fn verb<'a>(names: &[&str], one: &'a str, many: &'a str) -> &'a str {
    if names.len() == 1 {
        one
    } else {
        many
    }
}

/// Said after a step that changed files: where the copies are.
fn copies_note(backups: &specs::Backups, from: usize) -> String {
    match backups.made.len() - from {
        0 => String::new(),
        1 => format!(
            " A copy of the file as it was is beside it, ending in .aevaleron-takeover-{}.bak.",
            backups.stamp
        ),
        _ => format!(
            " Copies of the files as they were are beside them, ending in .aevaleron-takeover-{}.bak.",
            backups.stamp
        ),
    }
}

fn hooks(roots: &Roots, ours: &Ours, after: &Prefs, backups: &mut specs::Backups) -> Step {
    let step = Doing("hooks", "Tell your coding agents to report to Aevaleron");
    let base = format!("{} --hook", ours.exe);
    let (mut moved, mut removed, mut failed) = (Vec::new(), Vec::new(), Vec::new());
    for a in &specs::ALL {
        let want = !after.agents_off.iter().any(|id| id == a.id);
        let command = specs::command_for(a, &base);
        let command = want.then_some(command.as_str());
        match specs::set_in_keeping(a, &roots.home, command, true, Some(&mut *backups)) {
            Ok(true) if want => moved.push(a.name),
            Ok(true) => removed.push(a.name),
            Ok(false) => {}
            // The reason names the file.
            Err(why) => failed.push(why),
        }
    }
    let mut said: Vec<String> = Vec::new();
    if !moved.is_empty() {
        let tells = verb(&moved, "tells", "tell");
        said.push(format!("{} now {tells} Aevaleron.", list(&moved)));
    }
    if !removed.is_empty() {
        let is = verb(&removed, "is", "are");
        said.push(format!(
            "{} {is} switched off, so Aevalsistant was only taken out.",
            list(&removed)
        ));
    }
    let state = if !failed.is_empty() {
        Outcome::Failed
    } else if said.is_empty() {
        Outcome::Skipped
    } else {
        Outcome::Done
    };
    said.extend(failed);
    if said.is_empty() {
        said.push("No coding agent was calling Aevalsistant.".into());
    }
    step.end(state, said.join(" ") + &copies_note(backups, 0))
}

fn guide_step(roots: &Roots, ours: &Ours, after: &Prefs, backups: &mut specs::Backups) -> Step {
    let step = Doing("guide", "Update the instructions file for Claude Code");
    let block = guide::Wording::of(after)
        .map(|w| guide::block(&ours.exe, w))
        .unwrap_or_default();
    let _one = guide::writing();
    let file = guide::file_in(&roots.home);
    let had = std::fs::read_to_string(&file).is_ok_and(|text| guide::has_theirs(&text));
    let from = backups.made.len();
    let done = guide::sync_in_keeping(&roots.home, &block, true, Some(&mut *backups));
    // A section under Aevalsistant's heading that is not in its own words
    // is not this app's to delete.
    let left = std::fs::read_to_string(&file).is_ok_and(|text| guide::their_heading_left(&text));
    let left = if left {
        " A section headed \"## Aevalsistant\" that is not in Aevalsistant's own words was left for you to remove."
    } else {
        ""
    };
    let copy = copies_note(backups, from);
    match done {
        Err(why) => step.failed(why),
        Ok(true) if had && !block.is_empty() => step.done(format!(
            "The Aevalsistant section in ~/.claude/CLAUDE.md is now Aevaleron's.{left}{copy}"
        )),
        Ok(true) if had => step.done(format!(
            "The Aevalsistant section was taken out of ~/.claude/CLAUDE.md.{left}{copy}"
        )),
        Ok(true) => step.done(format!(
            "Aevaleron's section is in ~/.claude/CLAUDE.md.{left}{copy}"
        )),
        Ok(false) => step.skipped(format!(
            "~/.claude/CLAUDE.md had no Aevalsistant section.{left}"
        )),
    }
}

fn autostart(world: &dyn World) -> Step {
    let step = Doing("autostart", "Stop Aevalsistant starting with Windows");
    if !world.autostart() {
        return step.skipped("Aevalsistant was not set to start with Windows.");
    }
    match world.remove_autostart() {
        Ok(()) => step.done("Aevalsistant no longer starts with Windows."),
        Err(why) => step.failed(format!(
            "Aevalsistant still starts with Windows ({why}). Turn it off in Task Manager, under Startup apps."
        )),
    }
}

/// What Aevalsistant's settings file gave: its settings, nothing (there is
/// no file), or why it could not be read.
type Read = Result<Option<Imported>, String>;

/// Said in place of bringing the settings or the times over while
/// Aevalsistant is still running: it writes both when it closes, so what
/// is on disk now is old.
const STILL_RUNNING: &str =
    "Aevalsistant is still running, and it saves them when it closes. Close it, then do this again.";

/// What the imported settings switch on that reaches beyond notifications,
/// said so nobody finds out later: "Now on: agents may put this PC to
/// sleep." Empty when none of it is on.
fn now_on(after: &Prefs) -> String {
    let mut on: Vec<&str> = Vec::new();
    if after.agent_sleep {
        on.push("agents may put this PC to sleep");
    }
    if after.agent_power {
        on.push("agents may restart or shut down this PC");
    }
    if after.chats {
        on.push("the Claude and ChatGPT apps are watched");
    }
    if on.is_empty() {
        String::new()
    } else {
        format!(" Now on: {}.", list(&on))
    }
}

fn settings(world: &dyn World, ours: &Ours, got: Read, closed: bool) -> Step {
    let step = Doing("settings", "Bring your settings over");
    let first = "Your settings were brought over the first time.";
    let (got, state, said) = match got {
        // Since then this app's own settings are the ones that count.
        _ if ours.prefs.taken_over && ours.prefs.enabled => return step.skipped(first),
        _ if ours.prefs.taken_over => (
            Imported::only_on(),
            Outcome::Done,
            format!("{first} Agent watching is on again."),
        ),
        _ if !closed => (
            Imported::only_on(),
            Outcome::Failed,
            format!("Your settings were not brought over: {STILL_RUNNING} Agent watching is on."),
        ),
        Ok(Some(got)) => {
            let said = format!(
                "Your Aevalsistant settings replaced Aevaleron's Coding agents settings, and agent watching is on.{}",
                now_on(&with_patch(&ours.prefs, &got.patch))
            );
            (got, Outcome::Done, said)
        }
        Ok(None) => (
            Imported::only_on(),
            Outcome::Done,
            "Aevalsistant had no saved settings, so yours stay as they are. Agent watching is on."
                .to_string(),
        ),
        Err(why) => (
            Imported::only_on(),
            Outcome::Failed,
            format!("Aevalsistant's settings could not be read ({why}), so yours stay as they are. Agent watching is on."),
        ),
    };
    match world.keep_settings(&got) {
        Ok(()) => step.end(state, said),
        Err(why) => step.failed(format!("Aevaleron could not save the settings ({why}).")),
    }
}

fn time(roots: &Roots, world: &dyn World, ours: &Ours, closed: bool) -> Step {
    let step = Doing("time", "Bring your time worked over");
    if ours.prefs.taken_over {
        return step.skipped("Your time worked was brought over the first time.");
    }
    if !closed {
        return step.failed(format!(
            "Your time worked was not brought over: {STILL_RUNNING}"
        ));
    }
    let theirs = match read(&roots.theirs.join("time.ini")) {
        Ok(text) => text.map(|t| import_time(&t)).filter(|t| !t.is_empty()),
        Err(why) => {
            return step.failed(format!(
                "Aevalsistant's time worked could not be read ({why})."
            ))
        }
    };
    let Some(theirs) = theirs else {
        return step.skipped("Aevalsistant had no time worked saved.");
    };
    match world.keep_time(&theirs) {
        Ok(()) => step.done("Time worked in Aevalsistant was added to Aevaleron's."),
        Err(why) => step.failed(format!("Aevaleron could not save the time worked ({why}).")),
    }
}

/// The takeover, step by step. Aevalsistant is asked to close first: while
/// it runs it puts its own hooks and its section back every ten minutes,
/// and it saves the settings and times that are read here on its way out.
/// The agents' files are changed before this app's settings are, so each
/// is written once with Aevalsistant's hooks out and this app's in.
pub fn run_in(roots: &Roots, world: &dyn World, ours: &Ours) -> Vec<Step> {
    let before = status_in(roots, world, ours.prefs.taken_over);
    if !before.offer() {
        let step = Doing("nothing", "Nothing to replace");
        let why = if before.taken_over {
            "Aevaleron has already taken over from Aevalsistant, and nothing of it is left to replace."
        } else {
            "Aevalsistant is not set up on this PC, so nothing was changed."
        };
        return vec![step.skipped(why)];
    }
    // Before anything is touched: what an undo needs that is gone once the
    // steps have run. A takeover that cannot leave this note changes
    // nothing. An earlier takeover's note keeps its settings and its
    // startup command, which are the ones from before any of it.
    let mut note = Manifest::read(&roots.undo).unwrap_or_else(|| Manifest {
        at: world.stamp(),
        agents: serde_json::to_value(&ours.prefs).unwrap_or(Value::Null),
        autostart: None,
        files: Vec::new(),
    });
    if note.autostart.is_none() {
        note.autostart = world.autostart_command();
    }
    if let Err(why) = note.save(&roots.undo) {
        let step = Doing("nothing", "Nothing was changed");
        return vec![step.failed(format!(
            "Aevaleron could not write down how to undo this ({why}), so nothing was changed."
        ))];
    }
    let mut backups = specs::Backups::at(&world.stamp());
    let quit = quit(world);
    // While Aevalsistant runs, its settings and times on disk are old: it
    // writes them when it closes.
    let closed = quit.state != Outcome::Failed;
    let mut steps = vec![quit];
    // Brought over once; a later takeover keeps this app's own settings.
    let got: Read = if ours.prefs.taken_over || !closed {
        Ok(None)
    } else {
        read(&roots.theirs.join("settings.ini")).map(|text| text.map(|t| import_settings(&t)))
    };
    let after = match &got {
        Ok(Some(got)) => with_patch(&ours.prefs, &got.patch),
        _ => with_patch(&ours.prefs, &Imported::only_on().patch),
    };
    steps.push(hooks(roots, ours, &after, &mut backups));
    steps.push(guide_step(roots, ours, &after, &mut backups));
    // The copies are noted before the next step, so a crash from here on
    // still leaves a way back.
    note.add(&backups.made);
    let noted = note.save(&roots.undo);
    steps.push(autostart(world));
    steps.push(settings(world, ours, got, closed));
    steps.push(time(roots, world, ours, closed));
    if let (Err(why), Some(last)) = (noted, steps.last_mut()) {
        last.detail.push_str(&format!(
            " The note for undoing this could not be updated ({why}); the copies of your files are still beside them."
        ));
    }
    let brought = |id: &str| {
        steps
            .iter()
            .any(|s| s.id == id && s.state != Outcome::Failed)
    };
    if !ours.prefs.taken_over && closed && brought("settings") && brought("time") {
        world.remember();
    }
    steps
}

// -------------------------------------------------------------------- undo

/// What a takeover changed, written down before it starts and as it goes,
/// so "Undo replace" has something to work from.
#[derive(Clone, Debug, PartialEq)]
pub struct Manifest {
    /// When the takeover ran, as backup names carry it.
    pub at: String,
    /// This app's `agents` settings before it.
    pub agents: Value,
    /// The command Aevalsistant started with at sign-in.
    pub autostart: Option<String>,
    /// Each file changed or deleted, and its copy.
    pub files: Vec<specs::Change>,
}

impl Manifest {
    fn to_json(&self) -> Value {
        let files: Vec<Value> = self
            .files
            .iter()
            .map(|c| {
                json!({
                    "file": c.file.to_string_lossy(),
                    "backup": c.backup.to_string_lossy(),
                    // A string: a 64-bit number does not survive every
                    // JSON reader.
                    "after": c.after.map(|h| h.to_string()),
                })
            })
            .collect();
        json!({ "at": self.at, "agents": self.agents, "autostart": self.autostart, "files": files })
    }

    fn from_json(v: &Value) -> Option<Manifest> {
        let files = v
            .get("files")?
            .as_array()?
            .iter()
            .filter_map(|f| {
                Some(specs::Change {
                    file: PathBuf::from(f.get("file")?.as_str()?),
                    backup: PathBuf::from(f.get("backup")?.as_str()?),
                    after: f
                        .get("after")
                        .and_then(Value::as_str)
                        .and_then(|h| h.parse().ok()),
                })
            })
            .collect();
        Some(Manifest {
            at: v.get("at")?.as_str()?.to_string(),
            agents: v.get("agents")?.clone(),
            autostart: v
                .get("autostart")
                .and_then(Value::as_str)
                .map(str::to_string),
            files,
        })
    }

    pub fn read(file: &Path) -> Option<Manifest> {
        let text = std::fs::read_to_string(file).ok()?;
        Manifest::from_json(&serde_json::from_str(&text).ok()?)
    }

    fn save(&self, file: &Path) -> Result<(), String> {
        let text = serde_json::to_string_pretty(&self.to_json()).map_err(|e| e.to_string())?;
        crate::store::durable::write(file, text.as_bytes()).map_err(|e| e.to_string())
    }

    /// Notes more changed files. A file an earlier takeover already copied
    /// keeps that copy, which is the older state, and takes the newer
    /// fingerprint: it is what the file holds now.
    fn add(&mut self, made: &[specs::Change]) {
        for change in made {
            match self.files.iter_mut().find(|c| c.file == change.file) {
                Some(had) => had.after = change.after,
                None => self.files.push(change.clone()),
            }
        }
    }
}

/// A path as a person writes it: under the home folder, "~/...".
fn shown_path(home: &Path, file: &Path) -> String {
    match file.strip_prefix(home) {
        Ok(rest) => format!("~/{}", rest.to_string_lossy().replace('\\', "/")),
        Err(_) => file.to_string_lossy().into_owned(),
    }
}

/// Puts one file back as its copy has it, unless the person has changed
/// it since the takeover: then it is theirs, and only named.
fn put_back(home: &Path, change: &specs::Change) -> Result<bool, String> {
    let name = shown_path(home, &change.file);
    let copy = shown_path(home, &change.backup);
    let old = std::fs::read_to_string(&change.backup)
        .map_err(|e| format!("{name}: its copy {copy} could not be read ({e})."))?;
    let now = read(&change.file).map_err(|e| format!("{name} could not be read ({e})."))?;
    let write = || {
        specs::write_file(&change.file, &old)
            .map(|()| true)
            .map_err(|e| format!("{name} could not be written ({e}). Its copy is {copy}."))
    };
    match (now, change.after) {
        // Deleted by the takeover and still gone.
        (None, None) => write(),
        (Some(now), _) if now == old => Ok(false),
        (Some(now), Some(after)) if specs::fingerprint(&now) == after => write(),
        _ => Err(format!(
            "{name} has changed since, so it was left as it is. The copy from before is {copy}."
        )),
    }
}

/// "Undo replace": the files go back to their copies, Aevalsistant starts
/// with Windows again, and this app's settings are the ones from before.
/// Time worked that was added stays, and Aevalsistant is not started. A
/// step that fails does not stop the others, and the note is kept until
/// every step has worked, so it can be done again.
pub fn undo_in(roots: &Roots, world: &dyn World) -> Vec<Step> {
    let Some(note) = Manifest::read(&roots.undo) else {
        let step = Doing("nothing", "Nothing to undo");
        return vec![
            step.skipped("Aevaleron has no note of a takeover on this PC, so nothing was changed.")
        ];
    };
    let mut steps = Vec::new();
    let step = Doing("files", "Put your files back");
    let (mut back, mut failed) = (Vec::new(), Vec::new());
    {
        let _one = guide::writing();
        for change in &note.files {
            match put_back(&roots.home, change) {
                Ok(true) => back.push(shown_path(&roots.home, &change.file)),
                Ok(false) => {}
                Err(why) => failed.push(why),
            }
        }
    }
    let names: Vec<&str> = back.iter().map(String::as_str).collect();
    let mut said = Vec::new();
    if !names.is_empty() {
        let verb = verb(&names, "is", "are");
        said.push(format!("{} {verb} as before the takeover.", list(&names)));
    }
    let state = if !failed.is_empty() {
        Outcome::Failed
    } else if names.is_empty() {
        Outcome::Skipped
    } else {
        Outcome::Done
    };
    said.extend(failed);
    if said.is_empty() {
        said.push("No file needed putting back.".into());
    }
    steps.push(step.end(state, said.join(" ")));

    let step = Doing("autostart", "Let Aevalsistant start with Windows again");
    steps.push(match &note.autostart {
        None => step.skipped("Aevalsistant was not set to start with Windows."),
        Some(_) if world.autostart() => step.skipped("Aevalsistant already starts with Windows."),
        Some(command) => match world.restore_autostart(command) {
            Ok(()) => {
                step.done("Aevalsistant starts with Windows again. Start it yourself for now.")
            }
            Err(why) => step.failed(format!(
                "Aevalsistant could not be set to start with Windows ({why})."
            )),
        },
    });

    let step = Doing("settings", "Put Aevaleron's settings back");
    steps.push(match world.restore_settings(&note.agents) {
        Ok(()) => step.done(
            "Aevaleron's Coding agents settings are as before the takeover. Time worked that was added stays.",
        ),
        Err(why) => step.failed(format!("Aevaleron could not save the settings ({why}).")),
    });

    if steps.iter().all(|s| s.state != Outcome::Failed) {
        let _ = std::fs::remove_file(&roots.undo);
    }
    steps
}

/// What Settings says above the steps of an undo.
pub fn undo_summary(steps: &[Step]) -> String {
    if steps.iter().any(|s| s.id == "nothing") {
        return steps[0].detail.clone();
    }
    if steps.iter().any(|s| s.state == Outcome::Failed) {
        "Some of it could not be put back and is marked below. You can do this again.".into()
    } else {
        "The takeover is undone. Start Aevalsistant yourself if you want it running, and restart open agent sessions once.".into()
    }
}

/// What Settings says above the list of steps.
pub fn summary(steps: &[Step]) -> String {
    let count = |state: Outcome| steps.iter().filter(|s| s.state == state).count();
    if steps.iter().any(|s| s.id == "nothing") {
        return steps[0].detail.clone();
    }
    match (count(Outcome::Failed), count(Outcome::Done)) {
        (0, 0) => "Everything was already done.".into(),
        (0, _) => "Aevaleron has taken over from Aevalsistant. Restart open agent sessions once, so they tell Aevaleron instead.".into(),
        (1, _) => "One step did not work and is marked below. The rest is done, and you can do this again.".into(),
        (_, _) => "Some steps did not work and are marked below. The rest is done, and you can do this again.".into(),
    }
}

fn result(steps: &[Step], status: &Status) -> Value {
    result_saying(steps, status, summary(steps))
}

fn result_saying(steps: &[Step], status: &Status, summary: String) -> Value {
    let list: Vec<Value> = steps.iter().map(Step::to_json).collect();
    json!({
        "ok": steps.iter().all(|s| s.state != Outcome::Failed),
        "summary": summary,
        "steps": list,
        "status": status.to_json(),
    })
}

// ----------------------------------------------------------------- this PC

#[link(name = "kernel32")]
extern "system" {
    fn OpenMutexW(access: u32, inherit: i32, name: *const u16) -> isize;
    fn CloseHandle(handle: isize) -> i32;
}

const SYNCHRONIZE: u32 = 0x0010_0000;
const ERROR_ACCESS_DENIED: i32 = 5;

/// Whether a named mutex exists. One held by a copy that runs as
/// administrator exists but refuses to open (Aevalsistant's `IsRunning`).
fn mutex_exists(name: &str) -> bool {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: a NUL-terminated name; the handle is closed at once.
    let handle = unsafe { OpenMutexW(SYNCHRONIZE, 0, wide.as_ptr()) };
    if handle != 0 {
        // SAFETY: the handle just opened.
        unsafe {
            CloseHandle(handle);
        }
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(ERROR_ACCESS_DENIED)
}

/// Aevalsistant's pipe for this Windows user (its `App.PipeName`).
fn their_pipe(user: &str) -> String {
    format!(r"\\.\pipe\aevalsistant.{}", user.to_lowercase())
}

/// Writes one message to a pipe that only listens, then closes it: the
/// other end reads until then (Aevalsistant's own `Send`).
fn send(pipe: &str, message: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let mut why = String::new();
    for _ in 0..PIPE_TRIES {
        match std::fs::OpenOptions::new().write(true).open(pipe) {
            Ok(mut file) => return file.write_all(message).map_err(|e| e.to_string()),
            Err(e) => why = e.to_string(),
        }
        std::thread::sleep(Duration::from_millis(PIPE_PAUSE_MS));
    }
    Err(why)
}

/// The real PC.
struct Pc;

impl World for Pc {
    fn running(&self) -> bool {
        mutex_exists(THEIR_MUTEX)
    }

    fn ask_quit(&self) -> Result<(), String> {
        let user = std::env::var("USERNAME").unwrap_or_default();
        send(&their_pipe(&user), QUIT)
    }

    fn pause(&self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }

    fn autostart(&self) -> bool {
        use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
        winreg::RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags(RUN_KEY, KEY_READ)
            .is_ok_and(|run| run.get_raw_value(RUN_VALUE).is_ok())
    }

    fn autostart_command(&self) -> Option<String> {
        use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
        winreg::RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags(RUN_KEY, KEY_READ)
            .and_then(|run| run.get_value::<String, _>(RUN_VALUE))
            .ok()
    }

    fn remove_autostart(&self) -> Result<(), String> {
        use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};
        winreg::RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags(RUN_KEY, KEY_SET_VALUE)
            .and_then(|run| run.delete_value(RUN_VALUE))
            .map_err(|e| e.to_string())
    }

    fn restore_autostart(&self, command: &str) -> Result<(), String> {
        use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};
        winreg::RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags(RUN_KEY, KEY_SET_VALUE)
            .and_then(|run| run.set_value(RUN_VALUE, &command))
            .map_err(|e| e.to_string())
    }

    fn restore_settings(&self, agents: &Value) -> Result<(), String> {
        if crate::store::try_get().is_none() {
            return Err("the settings file is not open".into());
        }
        // Through `set`, so the hooks, the note in CLAUDE.md and the rest
        // follow. What the app keeps for itself (the lid it holds, that a
        // takeover happened) is not Settings' to change and stays.
        super::set(agents);
        Ok(())
    }

    fn stamp(&self) -> String {
        chrono::Local::now().format("%Y%m%d-%H%M%S").to_string()
    }

    fn keep_settings(&self, got: &Imported) -> Result<(), String> {
        // Its lid override first, so `set` sees a lid that is already
        // held and puts the person's own setting back when that ends,
        // instead of saving the held one as theirs.
        if !got.lid_saved.is_empty() {
            super::update_prefs(|p| {
                if p.lid_saved.is_empty() {
                    p.lid_saved = got.lid_saved.clone();
                }
            });
        }
        super::set(&Value::Object(got.patch.clone()));
        if super::prefs().enabled {
            Ok(())
        } else {
            Err("the settings file did not take the change".into())
        }
    }

    fn keep_time(&self, theirs: &Times) -> Result<(), String> {
        let Some(store) = crate::store::try_get() else {
            return Err("the settings file is not open".into());
        };
        let today = super::worktime::today();
        // The running log is the one that counts: the file is written from
        // it, so the times go into both.
        let merged = {
            let mut st = super::state().lock();
            let merged = merge_time(&st.time.to_json(), theirs, &today);
            let next = super::worktime::TimeLog::from_json(&merged);
            st.time.day = next.day;
            st.time.today = next.today;
            st.time.total = next.total;
            // What the file holds from here on. Without this the next save
            // would take the file for changed elsewhere and add the same
            // times to the running log a second time.
            st.time_written = merged.clone();
            merged
        };
        store.set_raw("agentsTime", merged);
        Ok(())
    }

    fn remember(&self) {
        super::update_prefs(|p| p.taken_over = true);
    }
}

/// The note a takeover leaves for its undo, in this app's data folder.
const UNDO_FILE: &str = "agents-takeover-undo.json";

fn roots() -> Option<Roots> {
    let local = std::env::var_os("LOCALAPPDATA").filter(|d| !d.is_empty())?;
    Some(Roots {
        home: guide::home()?,
        theirs: PathBuf::from(local).join(THEIR_FOLDER),
        undo: crate::paths::user_data_dir().join(UNDO_FILE),
    })
}

/// A second click while the first takeover runs waits for it, and then
/// finds nothing left to do.
static TAKING_OVER: Mutex<()> = Mutex::new(());

fn status_now() -> Value {
    let taken_over = super::prefs().taken_over;
    // A test profile or a CI check never looks at the person's own files.
    let found = roots().filter(|_| !super::out_of_bounds());
    match found {
        Some(roots) => status_in(&roots, &Pc, taken_over).to_json(),
        None => Status {
            taken_over,
            ..Status::default()
        }
        .to_json(),
    }
}

fn take_over_now() -> Value {
    let nothing = |why: &str| {
        let step = Doing("nothing", "Nothing to replace");
        result(&[step.skipped(why)], &Status::default())
    };
    // A test profile or a CI check never touches the person's own files.
    if super::out_of_bounds() {
        return nothing("This is a test profile, so nothing was changed.");
    }
    let (Some(roots), Some(exe)) = (roots(), guide::own_exe()) else {
        return nothing("Aevaleron could not find your home folder, so nothing was changed.");
    };
    let _one = TAKING_OVER.lock();
    let ours = Ours {
        prefs: super::prefs(),
        exe,
    };
    let steps = run_in(&roots, &Pc, &ours);
    let status = status_in(&roots, &Pc, super::prefs().taken_over);
    result(&steps, &status)
}

fn undo_now() -> Value {
    let nothing = |why: &str| {
        let step = Doing("nothing", "Nothing to undo");
        let steps = [step.skipped(why)];
        result_saying(&steps, &Status::default(), undo_summary(&steps))
    };
    // A test profile or a CI check never touches the person's own files.
    if super::out_of_bounds() {
        return nothing("This is a test profile, so nothing was changed.");
    }
    let Some(roots) = roots() else {
        return nothing("Aevaleron could not find your home folder, so nothing was changed.");
    };
    let _one = TAKING_OVER.lock();
    let steps = undo_in(&roots, &Pc);
    let status = status_in(&roots, &Pc, super::prefs().taken_over);
    result_saying(&steps, &status, undo_summary(&steps))
}

/// Files, a pipe and the registry: off the thread the page talks on.
async fn off_thread(scope: &'static str, work: fn() -> Value) -> Value {
    crate::shell::async_runtime::spawn_blocking(move || crate::crash::guard(scope, work))
        .await
        .ok()
        .flatten()
        .unwrap_or_else(
            || json!({ "ok": false, "error": "Aevaleron ran into an error. Try again." }),
        )
}

/// `agents:takeover-status`: what of Aevalsistant is on this PC.
pub async fn status() -> Value {
    off_thread("agents-takeover-status", status_now).await
}

/// `agents:takeover`: replaces Aevalsistant, and says how each step went.
pub async fn run() -> Value {
    off_thread("agents-takeover", take_over_now).await
}

/// `agents:takeover-undo`: puts back what the takeover changed, from the
/// note it left, and says how each step went.
pub async fn undo() -> Value {
    off_thread("agents-takeover-undo", undo_now).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    const OUR_EXE: &str = "C:/Users/me/AppData/Local/Aevaleron/Aevaleron.exe";
    const THEIR_PATH: &str = "C:/Users/me/AppData/Local/Aevalsistant/Aevalsistant.exe";

    /// A pretend PC: what Aevalsistant is doing, and what was asked of it
    /// and of this app.
    #[derive(Default)]
    struct Fake {
        running: Cell<bool>,
        /// Asking it to close works, and it has closed by the next look.
        closes: bool,
        starts_with_windows: Cell<bool>,
        /// The registry refuses.
        locked: bool,
        asked: RefCell<Vec<&'static str>>,
        waited: Cell<u64>,
        settings: RefCell<Option<Imported>>,
        times: RefCell<Option<Times>>,
        /// Settings an undo put back.
        restored: RefCell<Option<Value>>,
    }

    /// The command Aevalsistant starts with at sign-in.
    const RUN_COMMAND: &str =
        "\"C:\\Users\\me\\AppData\\Local\\Aevalsistant\\Aevalsistant.exe\" --startup";
    /// When the pretend takeover runs.
    const STAMP: &str = "20261225-101112";
    /// What a step that changed one file, or several, says about copies.
    const COPY: &str = " A copy of the file as it was is beside it, ending in .aevaleron-takeover-20261225-101112.bak.";
    const COPIES: &str = " Copies of the files as they were are beside them, ending in .aevaleron-takeover-20261225-101112.bak.";

    impl Fake {
        /// Aevalsistant as it usually is: running, starting with Windows,
        /// and closing when asked.
        fn usual() -> Fake {
            Fake {
                running: Cell::new(true),
                closes: true,
                starts_with_windows: Cell::new(true),
                ..Fake::default()
            }
        }

        fn asked(&self) -> Vec<&'static str> {
            self.asked.borrow().clone()
        }
    }

    impl World for Fake {
        fn running(&self) -> bool {
            self.running.get()
        }
        fn ask_quit(&self) -> Result<(), String> {
            self.asked.borrow_mut().push("quit");
            if self.closes {
                self.running.set(false);
                Ok(())
            } else {
                Err("Access is denied. (os error 5)".into())
            }
        }
        fn pause(&self, ms: u64) {
            self.waited.set(self.waited.get() + ms);
        }
        fn autostart(&self) -> bool {
            self.starts_with_windows.get()
        }
        fn autostart_command(&self) -> Option<String> {
            self.starts_with_windows
                .get()
                .then(|| RUN_COMMAND.to_string())
        }
        fn remove_autostart(&self) -> Result<(), String> {
            self.asked.borrow_mut().push("autostart");
            if self.locked {
                return Err("Access is denied. (os error 5)".into());
            }
            self.starts_with_windows.set(false);
            Ok(())
        }
        fn restore_autostart(&self, command: &str) -> Result<(), String> {
            assert_eq!(command, RUN_COMMAND);
            self.asked.borrow_mut().push("autostart back");
            if self.locked {
                return Err("Access is denied. (os error 5)".into());
            }
            self.starts_with_windows.set(true);
            Ok(())
        }
        fn restore_settings(&self, agents: &Value) -> Result<(), String> {
            self.asked.borrow_mut().push("settings back");
            *self.restored.borrow_mut() = Some(agents.clone());
            Ok(())
        }
        fn stamp(&self) -> String {
            STAMP.to_string()
        }
        fn keep_settings(&self, got: &Imported) -> Result<(), String> {
            self.asked.borrow_mut().push("settings");
            *self.settings.borrow_mut() = Some(got.clone());
            Ok(())
        }
        fn keep_time(&self, theirs: &Times) -> Result<(), String> {
            self.asked.borrow_mut().push("time");
            *self.times.borrow_mut() = Some(theirs.clone());
            Ok(())
        }
        fn remember(&self) {
            self.asked.borrow_mut().push("remember");
        }
    }

    /// Aevalsistant's hook command for an agent, as it writes it.
    fn their_hook(agent: &str) -> String {
        if agent == "claude" {
            format!("{THEIR_PATH} --hook")
        } else {
            format!("{THEIR_PATH} --hook {agent}")
        }
    }

    /// `settings.ini` as Aevalsistant saves it, with a few things changed
    /// from its defaults: Gemini CLI switched off, the lid kept awake, no
    /// card sound, long cards, two watched apps, restart allowed.
    const SETTINGS: &str = "hooks=1\nagentsOff=gemini\nstartup=1\nawake=1\nlid=1\ndisplay=0\nlidSaved=\nwelcomed=1\nchats=1\nautoUpdate=1\nlastVersion=1.9.0\nnotifyDone=1\nnotifyBackgroundDone=0\nnotifyNeedsYou=1\nnotifyBackgroundNeedsYou=1\nsound=0\nsoundStyle=3\nvolume=4\nexpand=1\naltTab=0\ncardTime=2\nchildren=1\nwatchApps=blender|Blender|1,obs64|OBS Studio|0\nwatchAppsOn=1\nnotifyAway=1\nminTurn=2\nremind=1\nremindAfter=0\nagentAwake=1\nagentSleep=0\nagentPower=1\nagentGuide=1\nagentDecides=0\n";

    /// `time.ini` as Aevalsistant saves it.
    const TIME: &str = "day=2026-12-24\ntoday.agent:claude=5400\ntoday.app:blender=600\ntotal.agent:claude=360000\ntotal.agent:codex=7200\ntotal.app:blender=86400\n";

    const MINE: &str = "# Skill receipt\n\nStart every reply with one line.\n";

    /// Aevalsistant's section in CLAUDE.md, as it writes it.
    fn their_section() -> String {
        format!(
            "<!-- aevalsistant:start -->\n## Aevalsistant\n\nAevalsistant is the user's tray app that keeps this computer awake while agents work and shows notification cards. You can run these commands from the shell; each prints what happened.\n\n- `{THEIR_PATH} --notify \"<title>\" \"<detail>\"` shows a card. Add `--needs-you` when you are blocked until the user answers.\n- `{THEIR_PATH} --sleep` puts the computer to sleep. Only when the user asks for it.\n\nCards for finished turns and permission prompts are automatic, so use `--notify` only when the user asks for one or for work that finishes after your turn.\n<!-- aevalsistant:end -->\n"
        )
    }

    fn put(root: &Path, file: &str, text: &str) {
        let file = root.join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn text(root: &Path, file: &str) -> String {
        std::fs::read_to_string(root.join(file)).unwrap()
    }

    fn empty(name: &str) -> Roots {
        let dir =
            std::env::temp_dir().join(format!("aeval-takeover-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let roots = Roots {
            home: dir.join("home"),
            theirs: dir.join("local").join("Aevalsistant"),
            undo: dir.join("data").join("agents-takeover-undo.json"),
        };
        std::fs::create_dir_all(&roots.home).unwrap();
        roots
    }

    fn tidy(roots: &Roots) {
        let _ = std::fs::remove_dir_all(roots.home.parent().unwrap());
    }

    /// A PC as Aevalsistant leaves it: every agent's config holds its
    /// hooks beside someone else's, CLAUDE.md holds its section under the
    /// person's own text, and its folder holds its exe and its two files.
    fn pc(name: &str) -> Roots {
        let roots = empty(name);
        let home = &roots.home;
        let claude = their_hook("claude");
        let quick = |cmd: &str| json!({ "hooks": [ { "type": "command", "command": cmd, "timeout": 10, "async": true } ] });
        put(
            home,
            ".claude/settings.json",
            &json!({
                "model": "opus",
                "permissions": { "allow": ["Bash(git status)"] },
                "hooks": {
                    "UserPromptSubmit": [ quick(&claude) ],
                    "Stop": [
                        { "hooks": [ { "type": "command", "command": "say done" } ] },
                        quick(&claude)
                    ],
                    "StopFailure": [ quick(&claude) ],
                    "Notification": [ quick(&claude) ],
                    "SubagentStart": [ quick(&claude) ],
                    "SubagentStop": [ quick(&claude) ],
                    "SessionEnd": [ { "hooks": [ { "type": "command", "command": claude, "timeout": 10 } ] } ]
                }
            })
            .to_string(),
        );
        put(
            home,
            ".claude/CLAUDE.md",
            &format!("{MINE}\n{}", their_section()),
        );
        let codex = their_hook("codex");
        put(
            home,
            ".codex/hooks.json",
            &json!({ "hooks": {
                "UserPromptSubmit": [ quick(&codex) ],
                "Stop": [ quick(&codex), { "hooks": [ { "type": "command", "command": "notify-send codex" } ] } ],
                "SessionEnd": [ { "hooks": [ { "type": "command", "command": codex, "timeout": 3 } ] } ]
            } })
            .to_string(),
        );
        let gemini = json!({ "name": "aevalsistant", "type": "command", "command": their_hook("gemini"), "timeout": 5000 });
        put(
            home,
            ".gemini/settings.json",
            &json!({ "theme": "dark", "hooks": {
                "BeforeAgent": [ { "hooks": [ gemini ] } ],
                "AfterAgent": [
                    { "hooks": [ gemini ] },
                    { "hooks": [ { "name": "lint", "type": "command", "command": "npm run lint" } ] }
                ]
            } })
            .to_string(),
        );
        let copilot = their_hook("copilot");
        let event = |ev: &str| json!([ { "type": "command", "command": format!("{copilot} {ev}"), "powershell": format!("{copilot} {ev}"), "timeoutSec": 10 } ]);
        put(
            home,
            ".copilot/hooks/aevalsistant.json",
            &json!({ "version": 1, "hooks": {
                "userPromptSubmitted": event("userPromptSubmitted"),
                "agentStop": event("agentStop"),
                "errorOccurred": event("errorOccurred"),
                "sessionEnd": event("sessionEnd")
            } })
            .to_string(),
        );
        put(
            home,
            ".copilot/hooks/mine.json",
            "{ \"version\": 1, \"hooks\": {} }",
        );
        let cursor = their_hook("cursor");
        put(
            home,
            ".cursor/hooks.json",
            &json!({ "version": 1, "hooks": {
                "beforeSubmitPrompt": [ { "command": cursor, "timeout": 10 } ],
                "stop": [ { "command": "node notify.js" }, { "command": cursor, "timeout": 10 } ]
            } })
            .to_string(),
        );
        let windsurf = their_hook("windsurf");
        put(
            home,
            ".codeium/windsurf/hooks.json",
            &json!({ "hooks": {
                "pre_user_prompt": [ { "command": windsurf, "powershell": windsurf, "show_output": false } ],
                "post_cascade_response": [
                    { "command": "echo done", "show_output": true },
                    { "command": windsurf, "powershell": windsurf, "show_output": false }
                ]
            } })
            .to_string(),
        );
        put(
            home,
            ".config/opencode/plugins/aevalsistant.js",
            &format!("// Aevalsistant: tells the tray app when an OpenCode session starts and stops working.\nconst EXE = \"{THEIR_PATH}\";\nexport const Aevalsistant = async () => ({{ event: async () => {{ Bun.spawn([EXE, \"--hook\", \"opencode\"]); }} }});\n"),
        );
        put(
            home,
            ".config/opencode/plugins/mine.js",
            "export const Mine = async () => ({});\n",
        );
        put(&roots.theirs, "Aevalsistant.exe", "MZ");
        put(&roots.theirs, "settings.ini", SETTINGS);
        put(&roots.theirs, "time.ini", TIME);
        roots
    }

    fn ours(prefs: Prefs) -> Ours {
        Ours {
            prefs,
            exe: OUR_EXE.to_string(),
        }
    }

    fn states(steps: &[Step]) -> Vec<(&'static str, Outcome)> {
        steps.iter().map(|s| (s.id, s.state)).collect()
    }

    fn step<'a>(steps: &'a [Step], id: &str) -> &'a Step {
        steps.iter().find(|s| s.id == id).expect("the step")
    }

    /// Every file under `dir`, by path from it, with its text.
    fn files(dir: &Path) -> Vec<(String, String)> {
        fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, String)>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(root, &path, out);
                } else {
                    let name = path
                        .strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/");
                    out.push((name, std::fs::read_to_string(&path).unwrap_or_default()));
                }
            }
        }
        let mut out = Vec::new();
        walk(dir, dir, &mut out);
        out.sort();
        out
    }

    #[test]
    fn settings_come_over_key_by_key() {
        let got = import_settings(SETTINGS);
        let p = &got.patch;
        assert_eq!(p["enabled"], true);
        assert_eq!(p["agentsOff"], json!(["gemini"]));
        assert_eq!(
            (&p["keepAwake"], &p["lidAwake"], &p["displayOn"]),
            (&json!(true), &json!(true), &json!(false))
        );
        assert_eq!(
            (&p["chats"], &p["sound"], &p["altTab"]),
            (&json!(true), &json!(false), &json!(false))
        );
        assert_eq!(
            (&p["soundStyle"], &p["volume"], &p["cardTime"]),
            (&json!(3), &json!(4), &json!(2))
        );
        assert_eq!((&p["minTurn"], &p["remindAfter"]), (&json!(2), &json!(0)));
        assert_eq!(
            (&p["notifyAway"], &p["remind"]),
            (&json!(true), &json!(true))
        );
        assert_eq!(
            (&p["expandOnHover"], &p["showChildren"]),
            (&json!(true), &json!(true))
        );
        assert_eq!(
            (&p["agentAwake"], &p["agentSleep"], &p["agentPower"]),
            (&json!(true), &json!(false), &json!(true))
        );
        assert_eq!(
            (&p["agentGuide"], &p["agentDecides"], &p["freebuff"]),
            (&json!(true), &json!(false), &json!(true))
        );
        assert_eq!(
            p["watchApps"],
            json!([
                { "name": "blender", "label": "Blender", "on": true },
                { "name": "obs64", "label": "OBS Studio", "on": false }
            ])
        );
        assert_eq!(got.lid_saved, "");
        // What is Aevalsistant's own business stays behind.
        for key in [
            "startup",
            "welcomed",
            "autoUpdate",
            "lastVersion",
            "lidSaved",
            "hooks",
        ] {
            assert!(!p.contains_key(key), "{key}");
        }
    }

    #[test]
    fn what_the_file_does_not_say_is_what_aevalsistant_does() {
        // A file from its first start: nearly nothing in it.
        let got = import_settings("welcomed=1\n");
        let p = &got.patch;
        assert_eq!(p["enabled"], true);
        assert_eq!(p["agentsOff"], json!([]));
        // What lets an agent put the PC to sleep or shut it down, and
        // watching the chat apps, is only switched by a file that says
        // so: a silent one leaves this app's own setting alone.
        for key in ["chats", "agentSleep", "agentPower"] {
            assert!(!p.contains_key(key), "{key}");
        }
        let kept = with_patch(
            &Prefs {
                agent_sleep: false,
                ..Prefs::default()
            },
            p,
        );
        assert!(!kept.agent_sleep && !kept.agent_power && !kept.chats);
        // A file that does say so is followed, either way.
        let said = import_settings("chats=1\nagentSleep=0\nagentPower=1\n");
        assert_eq!(
            (
                &said.patch["chats"],
                &said.patch["agentSleep"],
                &said.patch["agentPower"]
            ),
            (&json!(true), &json!(false), &json!(true))
        );
        assert_eq!(
            (&p["keepAwake"], &p["lidAwake"], &p["notifyBackgroundDone"]),
            (&json!(true), &json!(false), &json!(false))
        );
        assert_eq!(
            (&p["soundStyle"], &p["volume"], &p["cardTime"]),
            (&json!(0), &json!(2), &json!(1))
        );
        assert_eq!((&p["minTurn"], &p["remindAfter"]), (&json!(0), &json!(1)));
        assert_eq!(
            p["watchApps"],
            json!([{ "name": "blender", "label": "Blender", "on": true }])
        );
        // Its switch for the agents off: every agent is off here, and the
        // rest of agent watching (chats, watched apps) stays on.
        let off = import_settings(
            "hooks=0\r\nagentsOff=codex\r\nlidSaved=381b4222-f694-41f0-9685-ff5bb260df2e|1|1\r\n",
        );
        assert_eq!(off.patch["enabled"], true);
        assert_eq!(
            off.patch["agentsOff"],
            json!(["claude", "codex", "gemini", "copilot", "cursor", "windsurf", "opencode"])
        );
        // A lid it still holds comes along, to be put back later.
        assert_eq!(off.lid_saved, "381b4222-f694-41f0-9685-ff5bb260df2e|1|1");
        // Numbers out of range and agents this app does not know are
        // dropped; anything but "1" is off; the last line of a key wins.
        let odd = import_settings("\u{feff}volume=9\ncardTime=x\nminTurn=3\nagentsOff= cursor , nobody,\nsound=yes\nchats=0\nchats=1\nwatchApps=\n=7\nno equals sign\n");
        let p = &odd.patch;
        assert_eq!(
            (&p["volume"], &p["cardTime"], &p["minTurn"]),
            (&json!(2), &json!(1), &json!(3))
        );
        assert_eq!(p["agentsOff"], json!(["cursor"]));
        assert_eq!((&p["sound"], &p["chats"]), (&json!(false), &json!(true)));
        // The list emptied on purpose stays empty.
        assert_eq!(p["watchApps"], json!([]));
        // Names are tidied the way Aevalsistant reads them.
        assert_eq!(
            watched(" Blender |  | 1,obs64,blender|Again|0, |x|1,resolve|DaVinci Resolve|0"),
            vec![
                json!({ "name": "blender", "label": "blender", "on": true }),
                json!({ "name": "obs64", "label": "obs64", "on": true }),
                json!({ "name": "resolve", "label": "DaVinci Resolve", "on": false }),
            ]
        );
    }

    #[test]
    fn every_imported_setting_is_one_this_app_keeps() {
        let got = import_settings(SETTINGS);
        let Ok(Value::Object(known)) = serde_json::to_value(Prefs::default()) else {
            panic!("settings are an object");
        };
        let unknown: Vec<&String> = got
            .patch
            .keys()
            .filter(|k| !known.contains_key(*k))
            .collect();
        assert!(unknown.is_empty(), "not in Prefs: {unknown:?}");
        // And each lands with the value it had.
        let after = with_patch(&Prefs::default(), &got.patch);
        let Ok(Value::Object(after_json)) = serde_json::to_value(&after) else {
            panic!("settings are an object");
        };
        for (key, value) in &got.patch {
            assert_eq!(&after_json[key], value, "{key}");
        }
        assert!(after.enabled && after.chats && after.lid_awake && !after.sound);
        assert!(after.agent_power && !after.agent_sleep && after.agent_guide && after.freebuff);
        assert_eq!(after.agents_off, ["gemini"]);
        // Bookkeeping that is not Aevalsistant's is left as it was.
        assert!(!after.taken_over && !after.offered);
        // With nothing to bring over, only the switch moves.
        let on = with_patch(&Prefs::default(), &Imported::only_on().patch);
        assert_eq!(
            on,
            Prefs {
                enabled: true,
                ..Prefs::default()
            }
        );
    }

    #[test]
    fn time_worked_comes_over_and_adds_up() {
        let theirs = import_time(TIME);
        assert_eq!(theirs.day, "2026-12-24");
        assert_eq!(theirs.today["agent:claude"], 5400.0);
        assert_eq!(theirs.total.len(), 3);
        // Lines that are not times are passed over.
        let odd = import_time("day=2026-01-02\r\ntoday.agent:claude=12.6\r\ntotal.agent:claude=1e3\r\ntotal.app:x=soon\r\ntotal.app:y=-4\r\ntotal.app:z=NaN\r\nother=5\r\n");
        assert_eq!(odd.today["agent:claude"], 12.6);
        assert_eq!(odd.total.len(), 1);
        assert_eq!(odd.total["agent:claude"], 1000.0);
        assert!(import_time("").is_empty() && import_time("day=2026-01-02\n").is_empty());

        // The same day in both logs: today's and the totals add up.
        let mine = json!({
            "day": "2026-12-24",
            "today": { "agent:claude": 100, "agent:cursor": 50 },
            "total": { "agent:claude": 1000, "agent:cursor": 50 }
        });
        assert_eq!(
            merge_time(&mine, &theirs, "2026-12-24"),
            json!({
                "day": "2026-12-24",
                "today": { "agent:claude": 5500, "agent:cursor": 50, "app:blender": 600 },
                "total": { "agent:claude": 361000, "agent:codex": 7200, "agent:cursor": 50, "app:blender": 86400 }
            })
        );
        // Its log is of another day: only the totals count.
        assert_eq!(
            merge_time(&mine, &theirs, "2026-12-25"),
            json!({
                "day": "2026-12-24",
                "today": { "agent:claude": 100, "agent:cursor": 50 },
                "total": { "agent:claude": 361000, "agent:codex": 7200, "agent:cursor": 50, "app:blender": 86400 }
            })
        );
        // Ours is from another day and its is of today: today starts with its.
        let old = json!({ "day": "2026-12-20", "today": { "agent:claude": 100 }, "total": {} });
        let merged = merge_time(&old, &theirs, "2026-12-24");
        assert_eq!(merged["day"], "2026-12-24");
        assert_eq!(
            merged["today"],
            json!({ "agent:claude": 5400, "app:blender": 600 })
        );
        // No log of ours yet, and parts of a second are rounded.
        let merged = merge_time(&Value::Null, &odd, "2026-01-02");
        assert_eq!(
            merged,
            json!({ "day": "2026-01-02", "today": { "agent:claude": 13 }, "total": { "agent:claude": 1000 } })
        );
    }

    #[test]
    fn the_status_says_what_of_aevalsistant_is_here() {
        let roots = pc("status");
        let world = Fake::usual();
        let status = status_in(&roots, &world, false);
        assert_eq!(
            status,
            Status {
                installed: true,
                running: true,
                hooks: vec![
                    "claude", "codex", "gemini", "copilot", "cursor", "windsurf", "opencode"
                ],
                guide: true,
                autostart: true,
                taken_over: false,
                can_undo: false,
                // What Replace will write, so Settings can say so first.
                files: [
                    "~/.claude/settings.json",
                    "~/.codex/hooks.json",
                    "~/.gemini/settings.json",
                    "~/.copilot/hooks/aevaleron.json",
                    "~/.cursor/hooks.json",
                    "~/.codeium/windsurf/hooks.json",
                    "~/.config/opencode/plugins/aevaleron.js",
                    "~/.claude/CLAUDE.md",
                ]
                .map(String::from)
                .to_vec(),
            }
        );
        assert!(status.pending() && status.offer());
        let v = status.to_json();
        assert_eq!(v["hookNames"][1], "Codex");
        assert_eq!(v["pending"], true);
        assert_eq!(v["offer"], true);
        assert_eq!(
            v["summary"],
            "Aevalsistant is running, starts with Windows, is called by Claude Code, Codex, Gemini CLI, Copilot CLI, Cursor, Windsurf and OpenCode and has its section in ~/.claude/CLAUDE.md."
        );
        // Looking changes nothing.
        assert!(world.asked().is_empty());
        tidy(&roots);

        // A PC that never had it.
        let roots = empty("status-none");
        let none = status_in(&roots, &Fake::default(), false);
        assert_eq!(none, Status::default());
        assert!(!none.pending() && !none.offer());
        assert_eq!(none.summary(), "Aevalsistant is not on this PC.");
        // Installed and idle: its settings are still worth bringing over,
        // until that has been done.
        let idle = Status {
            installed: true,
            ..Status::default()
        };
        assert!(!idle.pending() && idle.offer());
        let done = Status {
            taken_over: true,
            ..idle.clone()
        };
        assert!(!done.offer());
        assert!(done.summary().starts_with("Aevaleron has taken over"));
        // One thing left reads as one thing.
        let one = Status {
            hooks: vec!["cursor"],
            taken_over: true,
            ..Status::default()
        };
        assert!(one.offer());
        assert_eq!(one.summary(), "Aevalsistant is called by Cursor.");
        tidy(&roots);
    }

    #[test]
    fn a_takeover_does_every_step_and_says_how_each_went() {
        let roots = pc("whole");
        let home = &roots.home;
        let world = Fake::usual();
        let their_files = files(&roots.theirs);
        let claude_before = text(home, ".claude/settings.json");
        let guide_before = text(home, ".claude/CLAUDE.md");

        let steps = run_in(&roots, &world, &ours(Prefs::default()));
        assert_eq!(
            states(&steps),
            [
                ("quit", Outcome::Done),
                ("hooks", Outcome::Done),
                ("guide", Outcome::Done),
                ("autostart", Outcome::Done),
                ("settings", Outcome::Done),
                ("time", Outcome::Done),
            ]
        );
        // Asked to close before anything of its is read or changed, and
        // this app's settings change after the agents' files have.
        assert_eq!(
            world.asked(),
            ["quit", "autostart", "settings", "time", "remember"]
        );
        assert_eq!(world.waited.get(), QUIT_PAUSE_MS);
        assert_eq!(
            step(&steps, "hooks").detail,
            format!("Claude Code, Codex, Copilot CLI, Cursor, Windsurf and OpenCode now tell Aevaleron. Gemini CLI is switched off, so Aevalsistant was only taken out.{COPIES}")
        );
        assert_eq!(
            step(&steps, "guide").detail,
            format!("The Aevalsistant section in ~/.claude/CLAUDE.md is now Aevaleron's.{COPY}")
        );
        assert!(summary(&steps).starts_with("Aevaleron has taken over from Aevalsistant."));

        // Nothing under the home folder runs Aevalsistant any more, apart
        // from the backups of the files as they were.
        for (name, body) in files(home) {
            if name.ends_with(".bak") {
                continue;
            }
            assert!(
                !specs::is_aevalsistants(&body),
                "{name} still runs Aevalsistant"
            );
            assert!(!body.contains("aevalsistant:start"), "{name}");
        }
        let base = format!("{OUR_EXE} --hook");
        for a in &specs::ALL {
            let on = a.id != "gemini";
            let command = specs::command_for(a, &base);
            let body = std::fs::read_to_string(home.join(a.file)).ok();
            assert_eq!(
                specs::is_installed(a, body.as_deref(), &command),
                on,
                "{}",
                a.id
            );
            assert!(!specs::aevalsistant_in(a, home), "{}", a.id);
        }
        // What other people's tools put in those files is all still there.
        let v: Value = serde_json::from_str(&text(home, ".claude/settings.json")).unwrap();
        assert_eq!(v["model"], "opus");
        assert_eq!(v["permissions"]["allow"][0], "Bash(git status)");
        assert_eq!(v["hooks"]["Stop"][0]["hooks"][0]["command"], "say done");
        assert!(text(home, ".codex/hooks.json").contains("notify-send codex"));
        let gemini = text(home, ".gemini/settings.json");
        assert!(gemini.contains("npm run lint") && gemini.contains("\"theme\""));
        assert!(!gemini.contains("--hook"));
        assert!(text(home, ".cursor/hooks.json").contains("node notify.js"));
        assert!(text(home, ".codeium/windsurf/hooks.json").contains("echo done"));
        assert!(home.join(".copilot/hooks/mine.json").exists());
        assert!(!home.join(".copilot/hooks/aevalsistant.json").exists());
        assert!(home.join(".config/opencode/plugins/mine.js").exists());
        assert!(!home
            .join(".config/opencode/plugins/aevalsistant.js")
            .exists());
        // One backup of each file that was the person's, as it was.
        assert_eq!(
            text(home, ".claude/settings.json.aevaleron.bak"),
            claude_before
        );
        assert_eq!(text(home, ".claude/CLAUDE.md.aevaleron.bak"), guide_before);
        assert!(home.join(".cursor/hooks.json.aevaleron.bak").exists());

        // The guide: the person's own text, then this app's section,
        // worded as the imported settings ask (sleep off, restart on).
        let guide = text(home, ".claude/CLAUDE.md");
        assert!(guide.starts_with(MINE));
        assert!(guide.contains(guide::START) && guide.ends_with("<!-- aevaleron:end -->\n"));
        assert!(guide.contains(&format!("{OUR_EXE} --restart")));
        assert!(!guide.contains(&format!("{OUR_EXE} --sleep")));
        assert!(!guide.contains("Aevalsistant"));

        // Its own folder is left exactly as it was.
        assert_eq!(files(&roots.theirs), their_files);
        // This app was handed the settings and the times.
        let kept = world.settings.borrow().clone().expect("settings");
        assert_eq!(kept, import_settings(SETTINGS));
        let times = world.times.borrow().clone().expect("times");
        assert_eq!(times, import_time(TIME));
        // Nothing of it is left.
        let after = status_in(&roots, &world, true);
        assert!(!after.pending() && !after.offer());
        assert_eq!(result(&steps, &after)["ok"], true);
        assert_eq!(result(&steps, &after)["steps"][0]["state"], "done");
        tidy(&roots);
    }

    #[test]
    fn a_step_that_fails_is_said_and_the_others_still_happen() {
        let roots = pc("fails");
        let home = &roots.home;
        // It will not close, the registry refuses, and Claude Code's
        // settings are not JSON.
        let world = Fake {
            closes: false,
            locked: true,
            ..Fake::usual()
        };
        put(home, ".claude/settings.json", "{ \"model\": \"opus\", ");
        let steps = run_in(&roots, &world, &ours(Prefs::default()));
        assert_eq!(
            states(&steps),
            [
                ("quit", Outcome::Failed),
                ("hooks", Outcome::Failed),
                ("guide", Outcome::Done),
                ("autostart", Outcome::Failed),
                // Aevalsistant is still running, so what it has on disk is
                // old: neither is brought over, and both say so.
                ("settings", Outcome::Failed),
                ("time", Outcome::Failed),
            ]
        );
        assert_eq!(
            step(&steps, "settings").detail,
            "Your settings were not brought over: Aevalsistant is still running, and it saves them when it closes. Close it, then do this again. Agent watching is on."
        );
        assert_eq!(
            step(&steps, "time").detail,
            "Your time worked was not brought over: Aevalsistant is still running, and it saves them when it closes. Close it, then do this again."
        );
        // Only the switch for agent watching was handed over, since the
        // agents now call this app.
        assert_eq!(*world.settings.borrow(), Some(Imported::only_on()));
        assert!(world.times.borrow().is_none());
        let quit = &step(&steps, "quit").detail;
        assert!(quit.starts_with("Aevalsistant could not be asked to close (Access is denied."));
        assert!(quit.ends_with("Close it from its icon next to the clock, then do this again."));
        // The file that could not be changed is named and left as it was;
        // the other agents were still moved.
        let hooks = &step(&steps, "hooks").detail;
        // Aevalsistant's list of agents that are switched off was not read
        // (it is still running), so every agent is moved for now.
        assert!(
            hooks.starts_with(
                "Codex, Gemini CLI, Copilot CLI, Cursor, Windsurf and OpenCode now tell Aevaleron."
            ),
            "{hooks}"
        );
        assert!(
            hooks.contains("~/.claude/settings.json is not plain JSON, so it was left as it is")
        );
        assert_eq!(
            text(home, ".claude/settings.json"),
            "{ \"model\": \"opus\", "
        );
        assert!(!specs::aevalsistant_in(specs::get("codex"), home));
        let auto = &step(&steps, "autostart").detail;
        assert!(auto.starts_with("Aevalsistant still starts with Windows (Access is denied."));
        assert!(auto.ends_with("Turn it off in Task Manager, under Startup apps."));
        assert!(summary(&steps).starts_with("Some steps did not work"));
        // Nothing is remembered as brought over: the next go, with
        // Aevalsistant closed, reads its settings and its times afresh.
        assert_eq!(world.asked(), ["quit", "autostart", "settings"]);
        // What is left shows in the status, for another go.
        let after = status_in(&roots, &world, true);
        assert!(after.running && after.autostart && !after.guide);
        assert_eq!(
            after.hooks,
            Vec::<&str>::new(),
            "broken JSON holds no hooks that can be found"
        );
        assert!(after.offer());
        assert_eq!(result(&steps, &after)["ok"], false);
        tidy(&roots);

        // Asked, and it never closes: every look is taken, then it is said.
        let roots = pc("stays");
        struct Stays(Fake);
        impl World for Stays {
            fn running(&self) -> bool {
                true
            }
            fn ask_quit(&self) -> Result<(), String> {
                Ok(())
            }
            fn pause(&self, ms: u64) {
                self.0.pause(ms)
            }
            fn autostart(&self) -> bool {
                false
            }
            fn autostart_command(&self) -> Option<String> {
                None
            }
            fn remove_autostart(&self) -> Result<(), String> {
                Ok(())
            }
            fn restore_autostart(&self, _: &str) -> Result<(), String> {
                Ok(())
            }
            fn restore_settings(&self, _: &Value) -> Result<(), String> {
                Ok(())
            }
            fn stamp(&self) -> String {
                STAMP.to_string()
            }
            fn keep_settings(&self, got: &Imported) -> Result<(), String> {
                self.0.keep_settings(got)
            }
            fn keep_time(&self, _: &Times) -> Result<(), String> {
                panic!("it is still running: its times are not read");
            }
            fn remember(&self) {
                panic!("the times did not come over: nothing to remember");
            }
        }
        let world = Stays(Fake::default());
        let steps = run_in(&roots, &world, &ours(Prefs::default()));
        assert_eq!(world.0.waited.get(), u64::from(QUIT_LOOKS) * QUIT_PAUSE_MS);
        assert_eq!(
            step(&steps, "quit").detail,
            "Aevalsistant was asked to close but is still running. Close it from its icon next to the clock, then do this again."
        );
        assert_eq!(step(&steps, "autostart").state, Outcome::Skipped);
        assert_eq!(step(&steps, "time").state, Outcome::Failed);
        assert_eq!(
            summary(&steps),
            "Some steps did not work and are marked below. The rest is done, and you can do this again."
        );
        tidy(&roots);
    }

    /// A PC as usual, where this app cannot save the times.
    struct FullDisk(Fake);
    impl World for FullDisk {
        fn running(&self) -> bool {
            self.0.running()
        }
        fn ask_quit(&self) -> Result<(), String> {
            self.0.ask_quit()
        }
        fn pause(&self, ms: u64) {
            self.0.pause(ms)
        }
        fn autostart(&self) -> bool {
            self.0.autostart()
        }
        fn autostart_command(&self) -> Option<String> {
            self.0.autostart_command()
        }
        fn remove_autostart(&self) -> Result<(), String> {
            self.0.remove_autostart()
        }
        fn restore_autostart(&self, command: &str) -> Result<(), String> {
            self.0.restore_autostart(command)
        }
        fn restore_settings(&self, agents: &Value) -> Result<(), String> {
            self.0.restore_settings(agents)
        }
        fn stamp(&self) -> String {
            self.0.stamp()
        }
        fn keep_settings(&self, got: &Imported) -> Result<(), String> {
            self.0.keep_settings(got)
        }
        fn keep_time(&self, _: &Times) -> Result<(), String> {
            Err("the disk is full".into())
        }
        fn remember(&self) {
            panic!("the times did not come over: nothing to remember");
        }
    }

    #[test]
    fn times_that_could_not_be_saved_are_not_remembered_as_brought_over() {
        let roots = pc("full-disk");
        let world = FullDisk(Fake::usual());
        let steps = run_in(&roots, &world, &ours(Prefs::default()));
        assert_eq!(step(&steps, "quit").state, Outcome::Done);
        assert_eq!(
            step(&steps, "time").detail,
            "Aevaleron could not save the time worked (the disk is full)."
        );
        assert_eq!(
            summary(&steps),
            "One step did not work and is marked below. The rest is done, and you can do this again."
        );
        tidy(&roots);
    }

    #[test]
    fn a_takeover_can_be_undone_from_the_note_it_leaves() {
        let roots = pc("undo");
        let home = &roots.home;
        let all = |dir: &Path| -> BTreeMap<String, String> { files(dir).into_iter().collect() };
        let before = all(home);
        let world = Fake::usual();
        // This app's own settings before: watching off, sound off.
        let mine = Prefs {
            sound: false,
            ..Prefs::default()
        };
        assert!(!status_in(&roots, &world, false).can_undo);
        run_in(&roots, &world, &ours(mine.clone()));
        assert!(status_in(&roots, &world, true).can_undo);

        // The note holds what is gone afterwards: the settings, the
        // startup command, and where each file's copy is.
        let note = Manifest::read(&roots.undo).unwrap();
        assert_eq!(note.at, STAMP);
        assert_eq!(note.agents, serde_json::to_value(&mine).unwrap());
        assert_eq!(note.autostart.as_deref(), Some(RUN_COMMAND));
        let noted: Vec<String> = note
            .files
            .iter()
            .map(|c| shown_path(home, &c.file))
            .collect();
        for name in [
            "~/.claude/settings.json",
            "~/.claude/CLAUDE.md",
            "~/.copilot/hooks/aevalsistant.json",
            "~/.config/opencode/plugins/aevalsistant.js",
        ] {
            assert!(noted.iter().any(|n| n == name), "{name} in {noted:?}");
        }
        // Each copy is the file as it was the moment before, whole.
        for change in &note.files {
            let name = change
                .file
                .strip_prefix(home)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            assert_eq!(
                Some(&std::fs::read_to_string(&change.backup).unwrap()),
                before.get(&name),
                "{name}"
            );
            assert!(change
                .backup
                .to_string_lossy()
                .ends_with(&format!(".aevaleron-takeover-{STAMP}.bak")));
            // A file Aevalsistant owned was deleted; the others were written.
            assert_eq!(
                change.after.is_none(),
                name.contains("aevalsistant"),
                "{name}"
            );
        }

        // The person edits one file after the takeover.
        let taken = text(home, ".claude/CLAUDE.md");
        let edited = format!("{taken}\n# Added later\n");
        put(home, ".claude/CLAUDE.md", &edited);
        world.asked.borrow_mut().clear();
        let steps = undo_in(&roots, &world);
        assert_eq!(
            states(&steps),
            [
                ("files", Outcome::Failed),
                ("autostart", Outcome::Done),
                ("settings", Outcome::Done),
            ]
        );
        assert_eq!(world.asked(), ["autostart back", "settings back"]);
        assert_eq!(
            *world.restored.borrow(),
            Some(serde_json::to_value(&mine).unwrap())
        );
        let said = &step(&steps, "files").detail;
        assert!(said.contains("~/.claude/CLAUDE.md has changed since, so it was left as it is. The copy from before is ~/.claude/CLAUDE.md.aevaleron-takeover-20261225-101112.bak."), "{said}");
        // The file edited since is theirs and untouched; every other file
        // is byte for byte what it was, the deleted ones included.
        assert_eq!(text(home, ".claude/CLAUDE.md"), edited);
        let after = all(home);
        for (name, body) in &before {
            if name == ".claude/CLAUDE.md" {
                continue;
            }
            assert_eq!(after.get(name), Some(body), "{name}");
        }
        assert_eq!(
            undo_summary(&steps),
            "Some of it could not be put back and is marked below. You can do this again."
        );
        // One step failed, so the note is still there for another go.
        assert!(roots.undo.is_file());
        // With that file as the takeover left it, the rest goes through
        // and the note is gone.
        put(home, ".claude/CLAUDE.md", &taken);
        let steps = undo_in(&roots, &world);
        assert_eq!(step(&steps, "files").state, Outcome::Done);
        assert_eq!(step(&steps, "autostart").state, Outcome::Skipped);
        assert_eq!(text(home, ".claude/CLAUDE.md"), before[".claude/CLAUDE.md"]);
        assert!(undo_summary(&steps).starts_with("The takeover is undone."));
        assert!(!roots.undo.exists());
        // Nothing left to undo: said, and nothing touched.
        let steps = undo_in(&roots, &world);
        assert_eq!(states(&steps), [("nothing", Outcome::Skipped)]);
        tidy(&roots);
    }

    #[test]
    fn a_takeover_that_cannot_leave_its_note_changes_nothing() {
        let roots = pc("no-note");
        // A folder where the note should be: it cannot be written.
        std::fs::create_dir_all(&roots.undo).unwrap();
        let before = files(&roots.home);
        let world = Fake::usual();
        let steps = run_in(&roots, &world, &ours(Prefs::default()));
        assert_eq!(states(&steps), [("nothing", Outcome::Failed)]);
        assert!(steps[0]
            .detail
            .starts_with("Aevaleron could not write down how to undo this"));
        assert!(steps[0].detail.ends_with("so nothing was changed."));
        assert!(world.asked().is_empty());
        assert_eq!(files(&roots.home), before);
        tidy(&roots);
    }

    #[test]
    fn the_copy_is_of_the_file_as_it_is_now_not_as_it_once_was() {
        // Watching was switched on long ago, which left the one-time
        // backup; the person has changed the file since.
        let roots = pc("fresh-copy");
        let home = &roots.home;
        put(
            home,
            ".claude/settings.json.aevaleron.bak",
            "{ \"old\": true }",
        );
        let now = text(home, ".claude/settings.json");
        let world = Fake::usual();
        let steps = run_in(&roots, &world, &ours(Prefs::default()));
        assert!(step(&steps, "hooks").detail.ends_with(COPIES));
        assert_eq!(
            text(
                home,
                &format!(".claude/settings.json.aevaleron-takeover-{STAMP}.bak")
            ),
            now
        );
        // The old backup is not taken for the current state, nor replaced.
        assert_eq!(
            text(home, ".claude/settings.json.aevaleron.bak"),
            "{ \"old\": true }"
        );
        tidy(&roots);
    }

    #[test]
    fn a_second_takeover_does_only_what_is_left() {
        let roots = pc("twice");
        let world = Fake::usual();
        run_in(&roots, &world, &ours(Prefs::default()));
        let home_after = files(&roots.home);
        world.asked.borrow_mut().clear();
        // The settings as the first one left them.
        let now = Prefs {
            taken_over: true,
            ..with_patch(&Prefs::default(), &import_settings(SETTINGS).patch)
        };
        // Its exe is still there, so with nothing left it is not offered.
        let steps = run_in(&roots, &world, &ours(now.clone()));
        assert_eq!(states(&steps), [("nothing", Outcome::Skipped)]);
        assert!(steps[0]
            .detail
            .starts_with("Aevaleron has already taken over"));
        assert_eq!(summary(&steps), steps[0].detail);
        assert!(world.asked().is_empty());
        assert_eq!(files(&roots.home), home_after);

        // Aevalsistant was started again and put its hooks back in Cursor.
        // Since the first takeover the person turned the sound back on.
        let now = Prefs { sound: true, ..now };
        world.running.set(true);
        put(
            &roots.home,
            ".cursor/hooks.json",
            &json!({ "version": 1, "hooks": { "stop": [ { "command": their_hook("cursor"), "timeout": 10 } ] } }).to_string(),
        );
        let steps = run_in(&roots, &world, &ours(now.clone()));
        assert_eq!(
            states(&steps),
            [
                ("quit", Outcome::Done),
                ("hooks", Outcome::Done),
                ("guide", Outcome::Skipped),
                ("autostart", Outcome::Skipped),
                ("settings", Outcome::Skipped),
                ("time", Outcome::Skipped),
            ]
        );
        assert_eq!(
            step(&steps, "hooks").detail,
            format!("Cursor now tells Aevaleron.{COPY}")
        );
        // Its settings are not laid over this app's again, and its times
        // are not added a second time.
        assert_eq!(world.asked(), ["quit"]);
        assert_eq!(
            step(&steps, "settings").detail,
            "Your settings were brought over the first time."
        );
        assert_eq!(
            step(&steps, "time").detail,
            "Your time worked was brought over the first time."
        );
        // Gemini CLI, switched off in this app, is still left out.
        assert!(!text(&roots.home, ".gemini/settings.json").contains("--hook"));

        // Agent watching was switched off since: replacing Aevalsistant
        // again switches it on, and changes nothing else.
        world.running.set(true);
        world.asked.borrow_mut().clear();
        let off = Prefs {
            enabled: false,
            ..now
        };
        let steps = run_in(&roots, &world, &ours(off));
        assert_eq!(
            step(&steps, "settings").detail,
            "Your settings were brought over the first time. Agent watching is on again."
        );
        assert_eq!(world.asked(), ["quit", "settings"]);
        assert_eq!(world.settings.borrow().clone(), Some(Imported::only_on()));
        tidy(&roots);
    }

    #[test]
    fn a_pc_without_aevalsistant_is_left_alone() {
        let roots = empty("none");
        put(
            &roots.home,
            ".claude/settings.json",
            "{ \"model\": \"opus\" }",
        );
        put(&roots.home, ".claude/CLAUDE.md", MINE);
        let before = files(&roots.home);
        let world = Fake::default();
        let steps = run_in(&roots, &world, &ours(Prefs::default()));
        assert_eq!(states(&steps), [("nothing", Outcome::Skipped)]);
        assert_eq!(
            steps[0].detail,
            "Aevalsistant is not set up on this PC, so nothing was changed."
        );
        assert!(world.asked().is_empty());
        assert_eq!(files(&roots.home), before);
        tidy(&roots);
    }

    #[test]
    fn leftovers_without_its_folder_are_still_replaced() {
        // Its folder was deleted by hand; its hooks and a section that
        // lost its markers are still about, and nothing is running.
        let roots = empty("leftovers");
        let home = &roots.home;
        let section = their_section()
            .replace("<!-- aevalsistant:start -->\n", "")
            .replace("<!-- aevalsistant:end -->\n", "");
        put(
            home,
            ".claude/CLAUDE.md",
            &format!("{MINE}\n{section}\n## My own notes\n\nKeep these.\n"),
        );
        put(
            home,
            ".claude/settings.json",
            &json!({ "hooks": { "Stop": [ { "hooks": [ { "type": "command", "command": their_hook("claude") } ] } ] } }).to_string(),
        );
        let world = Fake::default();
        // The guide is switched off in this app.
        let prefs = Prefs {
            agent_guide: false,
            ..Prefs::default()
        };
        let steps = run_in(&roots, &world, &ours(prefs));
        assert_eq!(
            states(&steps),
            [
                ("quit", Outcome::Skipped),
                ("hooks", Outcome::Done),
                ("guide", Outcome::Done),
                ("autostart", Outcome::Skipped),
                ("settings", Outcome::Done),
                ("time", Outcome::Skipped),
            ]
        );
        assert_eq!(
            step(&steps, "hooks").detail,
            format!("Claude Code now tells Aevaleron.{COPY}")
        );
        assert_eq!(
            step(&steps, "guide").detail,
            format!("The Aevalsistant section was taken out of ~/.claude/CLAUDE.md.{COPY}")
        );
        assert_eq!(
            step(&steps, "settings").detail,
            "Aevalsistant had no saved settings, so yours stay as they are. Agent watching is on."
        );
        assert_eq!(
            step(&steps, "time").detail,
            "Aevalsistant had no time worked saved."
        );
        // Only the switch was handed over, and the takeover is remembered
        // though there were no times to add.
        assert_eq!(world.settings.borrow().clone(), Some(Imported::only_on()));
        assert_eq!(world.times.borrow().clone(), None);
        assert_eq!(world.asked(), ["settings", "remember"]);
        let guide = text(home, ".claude/CLAUDE.md");
        assert!(guide.starts_with(MINE));
        assert!(guide.contains("## My own notes\n\nKeep these."));
        assert!(!guide.contains("Aevalsistant") && !guide.contains(guide::START));
        tidy(&roots);
    }

    #[test]
    fn the_request_to_close_is_what_aevalsistant_listens_for() {
        assert_eq!(their_pipe("Ada"), r"\\.\pipe\aevalsistant.ada");
        assert_eq!(QUIT, b"{\"cmd\":\"quit\"}");
        assert_eq!(THEIR_MUTEX, r"Local\Aevalsistant.Instance");
        assert_eq!((RUN_VALUE, THEIR_EXE), ("Aevalsistant", "Aevalsistant.exe"));
        assert_eq!(
            u64::from(PIPE_TRIES) * PIPE_PAUSE_MS,
            400,
            "as long as its own client waits"
        );
    }

    #[test]
    fn a_message_reaches_a_pipe_that_only_listens() {
        use tokio::io::AsyncReadExt;
        use tokio::net::windows::named_pipe::{PipeMode, ServerOptions};
        // A pipe of this test's own, shaped like Aevalsistant's: inbound,
        // bytes, read until the caller closes.
        let name = format!(r"\\.\pipe\aeval-test-takeover-{}", std::process::id());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let got = runtime.block_on(async {
            let mut server = ServerOptions::new()
                .first_pipe_instance(true)
                .access_outbound(false)
                .pipe_mode(PipeMode::Byte)
                .create(&name)
                .unwrap();
            let pipe = name.clone();
            let sent = std::thread::spawn(move || send(&pipe, QUIT));
            server.connect().await.unwrap();
            let mut got = Vec::new();
            let mut chunk = [0u8; 64];
            // The caller closing ends the read, as a count of 0 or as an
            // error, whichever this Windows gives.
            while let Ok(n) = server.read(&mut chunk).await {
                if n == 0 {
                    break;
                }
                got.extend_from_slice(&chunk[..n]);
            }
            assert_eq!(sent.join().unwrap(), Ok(()));
            got
        });
        assert_eq!(got, QUIT);
        // No such pipe: said, after the tries, and nothing hangs.
        let none = format!(r"\\.\pipe\aeval-test-takeover-none-{}", std::process::id());
        assert!(send(&none, QUIT).is_err());
    }

    #[test]
    fn a_running_copy_is_told_by_its_mutex() {
        #[link(name = "kernel32")]
        extern "system" {
            fn CreateMutexW(security: *const u8, owned: i32, name: *const u16) -> isize;
        }
        let name = format!(r"Local\AevalTest.Takeover.{}", std::process::id());
        assert!(!mutex_exists(&name));
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: a NUL-terminated name; the handle is closed below.
        let handle = unsafe { CreateMutexW(std::ptr::null(), 1, wide.as_ptr()) };
        assert_ne!(handle, 0);
        assert!(mutex_exists(&name));
        // SAFETY: the handle made above.
        unsafe {
            CloseHandle(handle);
        }
        assert!(!mutex_exists(&name));
    }
}
