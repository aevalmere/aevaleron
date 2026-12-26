//! Settings' Coding agents page: everything Aevalsistant's settings window
//! offered. The master switch, the agents and chat apps watched, the apps
//! that count as work (with a picker over what is open), keep awake and
//! "Keep awake for a set time", what agents may do, notifications, the chime, the
//! time worked, and replacing Aevalsistant.
//!
//! A setting is saved through agents:set, which answers with the whole
//! page, so what is shown is what is stored. The other actions (the app
//! list, a hold, the time, the takeover) go straight to the agents router:
//! this is the app's own code calling it, as the command-line tools on the
//! AI services page are called.
//!
//! "Keep awake for a set time" is the person's own hold: it asks through
//! agents:awake {minutes, reason} (0 minutes: until released), which does
//! not depend on what agents are allowed to do.

use serde_json::{json, Value};
use slint::{ModelRc, SharedString, VecModel};

use super::{flag, text, SettingsPage};
use crate::shell::platform::KeyPress;
use crate::shell::AppHandle;
use crate::ui::{SetAppRow, SetChoice, SetComboRow, SetToggle};

const NOT_SAVED: &str = "Couldn't save that change. Try again.";
/// The takeover's button once it is done and can be put back.
const UNDO: &str = "Undo replace";

/// What "Keep awake for a set time" offers: the words, and the minutes (0 holds until
/// it is released).
const HOLDS: [(&str, u32); 5] = [
    ("30 min", 30),
    ("1 hour", 60),
    ("2 hours", 120),
    ("4 hours", 240),
    ("Until I stop", 0),
];
const NOTIFY_MODES: [(&str, &str); 4] = [
    ("Always", "When an agent finishes, and when one needs you."),
    (
        "When needed",
        "Only when an agent needs you: a question, a permission, an error.",
    ),
    (
        "Agent decides",
        "When an agent needs you, and when it says itself that its finished work is worth a look.",
    ),
    ("Never", "No notifications. Keep awake still works."),
];
const MIN_TURNS: [&str; 4] = ["Any", "1 min", "5 min", "15 min"];
const REMIND_AFTER: [&str; 3] = ["2 min", "5 min", "10 min"];
const CARD_TIMES: [&str; 3] = ["Short", "Normal", "Long"];
/// About how many seconds each of CARD_TIMES keeps a notification up.
const CARD_SECONDS: [u32; 3] = [5, 8, 14];
const SOUND_STYLES: [&str; 5] = ["Glass", "Marimba", "Bell", "Harp", "Blip"];
const VOLUMES: [&str; 5] = ["Quiet", "Soft", "Normal", "Loud", "Max"];
/// The most rows the app picker shows; typing narrows it.
const PICKER_ROWS: usize = 80;

/// The app picker while it is open.
#[derive(Default)]
struct Picker {
    query: String,
    /// The last list of running apps, and whether it has the programs
    /// with no window in it.
    apps: Vec<Value>,
    background: bool,
    loading: bool,
    mark: usize,
}

#[derive(Default)]
pub(super) struct Agents {
    /// The last agents:get.
    snap: Option<Value>,
    /// What of Aevalsistant is on this PC, and how the last takeover went.
    takeover: Option<Value>,
    steps: Vec<Value>,
    taking: bool,
    /// The length picked for "Keep awake for a set time", an index into HOLDS.
    hold: Option<usize>,
    hold_status: (String, bool),
    picker: Option<Picker>,
    time_confirm: bool,
}

/// A patch of one key.
fn one(name: &str, v: Value) -> Value {
    let mut m = serde_json::Map::new();
    m.insert(name.to_string(), v);
    Value::Object(m)
}

/// A segment's choices, the one at \`current\` chosen.
fn choices<'a>(names: impl IntoIterator<Item = &'a str>, current: usize) -> ModelRc<SetChoice> {
    let rows: Vec<SetChoice> = names
        .into_iter()
        .enumerate()
        .map(|(i, n)| SetChoice {
            id: i.to_string().into(),
            name: n.into(),
            note: SharedString::new(),
            checked: i == current,
            enabled: true,
        })
        .collect();
    ModelRc::new(VecModel::from(rows))
}

fn index(v: &Value, key: &str, default: usize) -> usize {
    v[key].as_u64().map_or(default, |n| n as usize)
}

/// "2h 5m", "12m", "under a minute".
fn worked(secs: u64) -> String {
    let m = secs / 60;
    match (m / 60, m % 60) {
        (0, 0) => "under a minute".to_string(),
        (0, m) => format!("{m}m"),
        (h, 0) => format!("{h}h"),
        (h, m) => format!("{h}h {m}m"),
    }
}

/// Whether a running app stays in the picker while \`needle\` (lowercase)
/// is in its search field.
fn app_shows(needle: &str, app: &Value) -> bool {
    needle.is_empty()
        || text(app, "label").to_lowercase().contains(needle)
        || text(app, "name").to_lowercase().contains(needle)
}

/// The picker's rows for a list of running apps: those with a window
/// first, as the list came, then the rest; only what the search matches.
/// A program with no window shows only while something is typed.
fn picker_list(apps: &[Value], query: &str) -> Vec<Value> {
    let needle = query.trim().to_lowercase();
    let mut rows: Vec<Value> = apps
        .iter()
        .filter(|a| app_shows(&needle, a))
        .filter(|a| !needle.is_empty() || flag(a, "windowed") || flag(a, "watched"))
        .cloned()
        .collect();
    rows.sort_by_key(|a| !flag(a, "windowed"));
    rows.truncate(PICKER_ROWS);
    rows
}

/// The row summary for "When and how": how much work earns a notification
/// and how long it stays, in plain words.
fn cards_summary(min_turn: usize, card_time: usize) -> String {
    let secs = CARD_SECONDS[card_time.min(CARD_SECONDS.len() - 1)];
    match min_turn.min(MIN_TURNS.len() - 1) {
        0 => format!("After any work, shown {secs} seconds"),
        n => format!("After {} of work, shown {secs} seconds", MIN_TURNS[n]),
    }
}

/// The row summary for "Keep awake for a set time": how many holds there
/// are now.
fn hold_summary(holds: usize) -> String {
    match holds {
        0 => "Not now".to_string(),
        1 => "1 keeping it awake now".to_string(),
        n => format!("{n} keeping it awake now"),
    }
}

/// What the Replace button will do, said before the click.
struct Offer {
    /// What of Aevalsistant was found, and that Aevaleron does its job.
    lead: String,
    /// What a click does, a sentence each. The last one leads into the
    /// files.
    does: Vec<String>,
    /// Every file the click changes, as the takeover's status names them
    /// (`files`), one to a line.
    files: Vec<String>,
}

impl Offer {
    /// All of it as one text, as a screen reader's cursor meets it.
    #[cfg(test)]
    fn whole(&self) -> String {
        let mut parts = vec![self.lead.clone()];
        parts.extend(self.does.iter().cloned());
        parts.extend(self.files.iter().cloned());
        parts.join(" ")
    }
}

/// The offer for what was found (`summary`) and the files the takeover
/// would change. With no list of files (no answer about them) it says
/// which kinds of file, so the click never changes one it did not name.
fn takeover_offer(summary: &str, files: &[String]) -> Offer {
    let mut does = vec![
        "Replace copies Aevalsistant's settings and times over your current Coding agents settings. What it brings can switch on what agents may do, such as putting this PC to sleep, so look at those settings afterwards.".to_string(),
        "It then asks Aevalsistant to close and stops it starting with Windows. Aevalsistant's own files stay on disk.".to_string(),
    ];
    does.push(if files.is_empty() {
        "It swaps Aevalsistant's entries for Aevaleron's in each agent's settings file and in the CLAUDE.md file in your .claude folder. A copy of each file is saved beside it first.".to_string()
    } else if files.len() == 1 {
        "It swaps Aevalsistant's entries for Aevaleron's in this file. A copy is saved beside it first:".to_string()
    } else {
        "It swaps Aevalsistant's entries for Aevaleron's in these files. A copy of each is saved beside it first:".to_string()
    });
    Offer {
        lead: format!("{summary} Aevaleron does the same job."),
        does,
        files: files.to_vec(),
    }
}

/// A takeover step's name in plain words, by its id. The page owns these
/// words; a step it does not know keeps the name it came with.
fn step_title(id: &str, given: &str) -> String {
    match id {
        "quit" => "Close Aevalsistant",
        "hooks" => "Tell your coding agents to report to Aevaleron",
        "guide" => "Update the instructions file for Claude Code",
        "autostart" => "Stop Aevalsistant starting with Windows",
        "settings" => "Copy your settings from Aevalsistant",
        "time" => "Copy your time worked from Aevalsistant",
        "files" => "Put your files back as they were",
        _ => given,
    }
    .to_string()
}

/// How an answer to agents:awake reads: Some(true) the hold was taken,
/// Some(false) it was refused (with why, when it says), None when the
/// answer is not one.
fn awake_answer(r: Option<&Value>) -> Option<Result<(), String>> {
    let v = r?;
    if let Some(s) = v.as_str() {
        return Some(if s.starts_with("Keeping") {
            Ok(())
        } else {
            Err(s.to_string())
        });
    }
    if !v.is_object() {
        return None;
    }
    let why = text(v, "error");
    if !why.is_empty() || v["ok"] == json!(false) {
        return Some(Err(why));
    }
    Some(Ok(()))
}

impl SettingsPage {
    // ------------------------------------------------------------ calls

    /// One of the agents channels, called directly, with its answer handed
    /// to \`then\` on the UI thread (None when it answered nothing).
    fn agents_call(
        &self,
        channel: &'static str,
        payload: Value,
        then: impl FnOnce(&SettingsPage, Option<Value>) + 'static,
    ) {
        let task = crate::shell::async_runtime::spawn(async move {
            let app = AppHandle::get();
            match crate::agents::ipc::route(&app, channel, &payload).await {
                Some(Ok(v)) => v,
                _ => Value::Null,
            }
        });
        let me = self.me.clone();
        let _ = slint::spawn_local(async move {
            let r = task.await.ok().filter(|v| !v.is_null());
            if let Some(p) = me.upgrade() {
                then(&p, r);
            }
        });
    }

    pub(super) fn watch_load(&self) {
        self.call("agents:get", Value::Null, 0, |p, r| {
            if let Some(v) = r.value() {
                p.watch_take(v);
            }
        });
        self.takeover_load();
    }

    /// The whole page's state, from agents:get, agents:set or the
    /// agents:state event. False when it is not one.
    pub(super) fn watch_take(&self, r: &Value) -> bool {
        if !r["prefs"].is_object() {
            return false;
        }
        self.st.borrow_mut().agents.snap = Some(r.clone());
        self.watch_render();
        true
    }

    /// The part that moves by itself (agents:live): who works, the holds,
    /// a countdown. Laid over the last whole state.
    pub(super) fn watch_live(&self, live: &Value) {
        let Some(moving) = live.as_object() else {
            return;
        };
        {
            let mut st = self.st.borrow_mut();
            let Some(Value::Object(all)) = st.agents.snap.as_mut() else {
                return;
            };
            for (k, v) in moving {
                all.insert(k.clone(), v.clone());
            }
        }
        self.watch_render();
    }

    /// Whether agents, a watched app or a hold would be cut off by
    /// quitting now, and the words for the question.
    pub(super) fn quit_question(snap: &Value) -> Option<String> {
        if !flag(&snap["prefs"], "enabled") {
            return None;
        }
        let working = snap["working"].as_u64().unwrap_or(0);
        let holds = snap["holds"].as_array().map_or(0, Vec::len);
        let open = snap["openApps"].as_array().map_or(0, Vec::len);
        let what = if working == 1 {
            "1 agent is working".to_string()
        } else if working > 1 {
            format!("{working} agents are working")
        } else if holds > 0 {
            "This PC is being kept awake by request".to_string()
        } else if open > 0 {
            "A watched app is open".to_string()
        } else {
            return None;
        };
        Some(format!(
            "{what}. Quitting stops the notifications and lets this PC sleep."
        ))
    }

    // ----------------------------------------------------------- render

    fn watch_status(&self, t: &str, error: bool) {
        let s = self.s();
        s.set_watch_status(t.into());
        s.set_watch_status_error(error);
    }

    pub(super) fn watch_render(&self) {
        let Some(snap) = self.st.borrow().agents.snap.clone() else {
            return;
        };
        let p = &snap["prefs"];
        let s = self.s();
        let enabled = flag(p, "enabled");
        s.set_watch(enabled);
        s.set_watch_live(if enabled {
            text(&snap, "status").into()
        } else {
            SharedString::new()
        });
        s.set_chats(flag(p, "chats"));
        s.set_freebuff(p["freebuff"] != json!(false));
        s.set_keep_awake(flag(p, "keepAwake"));
        s.set_display_on(flag(p, "displayOn"));
        s.set_lid_awake(flag(p, "lidAwake"));
        s.set_has_lid(flag(&snap, "hasLid"));
        s.set_notify_done(flag(p, "notifyDone"));
        s.set_notify_bg_done(flag(p, "notifyBackgroundDone"));
        s.set_notify_needs(flag(p, "notifyNeedsYou"));
        s.set_notify_bg_needs(flag(p, "notifyBackgroundNeedsYou"));
        s.set_notify_away(flag(p, "notifyAway"));
        s.set_remind(flag(p, "remind"));
        s.set_sound(flag(p, "sound"));
        s.set_expand_hover(flag(p, "expandOnHover"));
        s.set_alt_tab(flag(p, "altTab"));
        s.set_show_children(flag(p, "showChildren"));
        s.set_agent_awake(p["agentAwake"] != json!(false));
        s.set_agent_sleep(p["agentSleep"] != json!(false));
        s.set_agent_power(flag(p, "agentPower"));
        s.set_agent_power_away(flag(p, "agentPowerAway"));
        s.set_agent_guide(p["agentGuide"] != json!(false));

        // One switch per agent found on this PC, with what it still needs
        // from the person (restart open sessions, trust the hooks).
        let found: Vec<Value> = snap["agents"]
            .as_array()
            .map(|a| a.iter().filter(|a| flag(a, "found")).cloned().collect())
            .unwrap_or_default();
        let rows: Vec<SetToggle> = found
            .iter()
            .map(|a| {
                let err = text(a, "error");
                let note = if !err.is_empty() {
                    err.clone()
                } else if !flag(a, "on") {
                    String::new()
                } else if !flag(a, "connected") {
                    "Not connected yet.".to_string()
                } else if text(a, "note").is_empty() {
                    "Connected.".to_string()
                } else {
                    text(a, "note")
                };
                SetToggle {
                    id: text(a, "id").into(),
                    name: text(a, "name").into(),
                    note: note.into(),
                    on: flag(a, "on"),
                    error: !err.is_empty(),
                }
            })
            .collect();
        s.set_watch_agents(ModelRc::new(VecModel::from(rows)));

        let connected = found
            .iter()
            .filter(|a| flag(a, "on") && flag(a, "connected"))
            .count();
        let failed: Vec<String> = found
            .iter()
            .filter(|a| !text(a, "error").is_empty())
            .map(|a| text(a, "name"))
            .collect();
        s.set_watch_summary(if !enabled {
            "Off".into()
        } else if found.is_empty() {
            "On, none found yet".into()
        } else {
            format!("{connected} of {} connected", found.len()).into()
        });
        let problems: Vec<String> = snap["problems"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if enabled && found.is_empty() {
            self.watch_status("No coding agent was found on this PC. One installed later is picked up within 10 minutes.", false);
        } else if !failed.is_empty() {
            self.watch_status(
                &format!(
                    "Could not connect {}. The reason is under its name.",
                    failed.join(", ")
                ),
                true,
            );
        } else if enabled && !problems.is_empty() {
            self.watch_status(&problems.join(" "), true);
        } else {
            self.watch_status("", false);
        }
        // Why chat watching stopped by itself, under its switch.
        s.set_chats_status(if enabled && flag(p, "chats") {
            text(&snap, "chatProblem").into()
        } else {
            SharedString::new()
        });

        // The apps that count as work, and which of them is open now.
        let open: Vec<String> = snap["openApps"]
            .as_array()
            .map(|a| a.iter().map(|o| text(o, "name")).collect())
            .unwrap_or_default();
        let watched = p["watchApps"].as_array().cloned().unwrap_or_default();
        let mut open_labels = Vec::new();
        let apps: Vec<SetToggle> = watched
            .iter()
            .map(|a| {
                let name = text(a, "name");
                let label = Some(text(a, "label"))
                    .filter(|l| !l.is_empty())
                    .unwrap_or_else(|| name.clone());
                let is_open = open.contains(&name);
                if is_open {
                    open_labels.push(label.clone());
                }
                SetToggle {
                    note: if is_open {
                        format!("{name}.exe, open now")
                    } else {
                        format!("{name}.exe")
                    }
                    .into(),
                    id: name.into(),
                    name: label.into(),
                    on: a["on"] != json!(false),
                    error: false,
                }
            })
            .collect();
        s.set_watch_apps_on(p["watchAppsOn"] != json!(false));
        s.set_apps_summary(
            if watched.is_empty() {
                "No apps on the list yet.".to_string()
            } else if open_labels.is_empty() {
                "None of them is open now.".to_string()
            } else {
                format!("Open now: {}.", open_labels.join(", "))
            }
            .into(),
        );
        s.set_watch_apps(ModelRc::new(VecModel::from(apps)));

        let lid = flag(p, "lidAwake") && flag(&snap, "hasLid");
        let awake = if !flag(p, "keepAwake") {
            "Off"
        } else if lid {
            "On, lid closed too"
        } else if flag(p, "displayOn") {
            "On, screen too"
        } else {
            "On"
        };
        s.set_awake_summary(awake.into());
        s.set_awake_note(
            "Windows will not sleep until the last agent stops. The screen can still turn off unless you keep it on."
                .into(),
        );

        // What holds the PC awake by request, and the lengths on offer.
        let holds: Vec<SetToggle> = snap["holds"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|h| {
                        let note: Vec<String> = [text(h, "reason"), text(h, "left")]
                            .into_iter()
                            .filter(|x| !x.is_empty())
                            .collect();
                        SetToggle {
                            id: text(h, "key").into(),
                            name: text(h, "label").into(),
                            note: note.join(", ").into(),
                            on: true,
                            error: false,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        s.set_hold_summary(hold_summary(holds.len()).into());
        s.set_holds(ModelRc::new(VecModel::from(holds)));
        let (picked, status) = {
            let st = self.st.borrow();
            (st.agents.hold.unwrap_or(2), st.agents.hold_status.clone())
        };
        s.set_hold_lengths(choices(HOLDS.iter().map(|h| h.0), picked));
        s.set_hold_status(status.0.into());
        s.set_hold_status_error(status.1);
        let countdown = &snap["countdown"];
        s.set_countdown_line(if countdown.is_object() {
            let who = text(countdown, "label");
            let kind = text(countdown, "kind");
            if who.is_empty() {
                format!("A {kind} is counting down.")
            } else {
                format!("{who} asked for a {kind}. It is counting down.")
            }
            .into()
        } else {
            SharedString::new()
        });

        // Notifications.
        let mode = index(&snap, "notifyMode", 0).min(3);
        s.set_notify_modes(choices(NOTIFY_MODES.iter().map(|m| m.0), mode));
        s.set_notify_note(NOTIFY_MODES[mode].1.into());
        s.set_notify_any(mode != 3);
        let min_turn = index(p, "minTurn", 0).min(3);
        s.set_min_turns(choices(MIN_TURNS, min_turn));
        s.set_remind_afters(choices(REMIND_AFTER, index(p, "remindAfter", 1).min(2)));
        let card_time = index(p, "cardTime", 1).min(2);
        s.set_card_times(choices(CARD_TIMES, card_time));
        s.set_cards_summary(cards_summary(min_turn, card_time).into());
        s.set_test_enabled(true);

        // The chime.
        let style = index(p, "soundStyle", 0).min(4);
        let volume = index(p, "volume", 2).min(4);
        s.set_sound_styles(choices(SOUND_STYLES, style));
        s.set_volumes(choices(VOLUMES, volume));
        s.set_sound_summary(if flag(p, "sound") {
            format!(
                "{}, {}",
                SOUND_STYLES[style],
                VOLUMES[volume].to_lowercase()
            )
            .into()
        } else {
            "Off".into()
        });

        self.time_render(&snap["time"]);
        self.takeover_render();
    }

    fn time_render(&self, time: &Value) {
        let s = self.s();
        let or_nothing = |t: String| -> SharedString {
            if t.is_empty() {
                "Nothing yet".into()
            } else {
                t.into()
            }
        };
        s.set_time_today(or_nothing(
            text(time, "todayText")
                .trim_start_matches("Today: ")
                .to_string(),
        ));
        s.set_time_total(or_nothing(text(time, "totalText")));
        let rows: Vec<SetAppRow> = time["rows"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|r| SetAppRow {
                        name: text(r, "label").into(),
                        exe: format!(
                            "{} today, {} in all",
                            worked(r["today"].as_u64().unwrap_or(0)),
                            worked(r["total"].as_u64().unwrap_or(0))
                        )
                        .into(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        s.set_time_rows(ModelRc::new(VecModel::from(rows)));
        s.set_time_confirm(self.st.borrow().agents.time_confirm);
    }

    // ------------------------------------------------------------- save

    /// Saves through agents:set, which answers with the whole page; the
    /// change shows at once and goes back if it did not save. \`done\` is
    /// said once it saved.
    fn watch_set(&self, patch: Value, done: Option<&'static str>) {
        let before = self.st.borrow().agents.snap.clone();
        if let (Some(mut snap), Some(m)) = (before.clone(), patch.as_object()) {
            for (k, v) in m {
                if k == "notifyMode" {
                    snap[k] = v.clone();
                } else {
                    snap["prefs"][k] = v.clone();
                }
            }
            self.st.borrow_mut().agents.snap = Some(snap);
            self.watch_render();
        }
        self.call("agents:set", patch, 15000, move |p, r| {
            if r.value().is_some_and(|v| p.watch_take(v)) {
                if let Some(t) = done {
                    p.announce(t, "polite");
                }
                return;
            }
            p.st.borrow_mut().agents.snap = before;
            p.watch_render();
            p.watch_status(NOT_SAVED, true);
            p.announce(NOT_SAVED, "assertive");
        });
    }

    pub(super) fn watch_enable(&self, on: bool) {
        self.watch_set(
            json!({ "enabled": on }),
            Some(if on {
                "Watching your coding agents."
            } else {
                "Agent watching is off."
            }),
        );
    }

    pub(super) fn watch_agent(&self, id: &str, on: bool) {
        let mut off: Vec<String> = self
            .st
            .borrow()
            .agents
            .snap
            .as_ref()
            .and_then(|w| w["prefs"]["agentsOff"].as_array().cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(Value::as_str)
            .filter(|a| *a != id)
            .map(str::to_string)
            .collect();
        if !on {
            off.push(id.to_string());
        }
        self.watch_set(json!({ "agentsOff": off }), None);
    }

    /// A switch named after its setting.
    pub(super) fn watch_pref(&self, name: &str, on: bool) {
        self.watch_set(one(name, json!(on)), None);
    }

    /// A segment: \`group\` is the control, \`arg\` the index picked.
    pub(super) fn watch_choice(&self, group: &str, arg: &str) -> bool {
        let n: u64 = arg.parse().unwrap_or(0);
        let key = match group {
            "notify-mode" => "notifyMode",
            "min-turn" => "minTurn",
            "remind-after" => "remindAfter",
            "card-time" => "cardTime",
            "sound-style" => "soundStyle",
            "sound-volume" => "volume",
            "hold-length" => {
                self.st.borrow_mut().agents.hold = Some((n as usize).min(HOLDS.len() - 1));
                self.watch_render();
                return true;
            }
            _ => return false,
        };
        self.watch_set(one(key, json!(n)), None);
        // A new style or volume is heard at once.
        if matches!(group, "sound-style" | "sound-volume") {
            let payload = if group == "sound-style" {
                json!({ "style": n })
            } else {
                json!({ "volume": n })
            };
            self.agents_call("agents:chime", payload, |_, _| {});
        }
        true
    }

    /// The chime's preview buttons.
    pub(super) fn watch_chime(&self, needs_you: bool) {
        self.agents_call("agents:chime", json!({ "needsYou": needs_you }), |_, _| {});
    }

    pub(super) fn watch_test(&self) {
        self.s().set_test_enabled(false);
        self.call("agents:test", Value::Null, 0, |p, _| {
            p.s().set_test_enabled(true);
        });
    }

    /// Calls off a sleep, restart or shutdown that is counting down.
    pub(super) fn watch_cancel(&self) {
        self.agents_call("agents:cancel", Value::Null, |p, _| {
            p.announce("Cancelled.", "polite");
            p.watch_load();
        });
    }

    // ------------------------------------------------------------ holds

    fn hold_say(&self, t: &str, error: bool) {
        self.st.borrow_mut().agents.hold_status = (t.to_string(), error);
        let s = self.s();
        s.set_hold_status(t.into());
        s.set_hold_status_error(error);
        self.announce(t, if error { "assertive" } else { "polite" });
    }

    /// The hold was taken: says for how long and reads the page again.
    fn hold_started(&self, words: &str, minutes: u32) {
        self.hold_say(
            &if minutes == 0 {
                "Keeping this PC awake until you release it.".to_string()
            } else {
                format!("Keeping this PC awake for {words}.")
            },
            false,
        );
        self.watch_load();
    }

    /// "Keep awake for a set time": a hold for the length picked, in the
    /// person's own name, through agents:awake.
    pub(super) fn hold_start(&self) {
        let picked = self.st.borrow().agents.hold.unwrap_or(2);
        let (words, minutes) = HOLDS[picked.min(HOLDS.len() - 1)];
        let payload = json!({
            "minutes": minutes,
            "reason": "asked in Settings",
        });
        self.agents_call("agents:awake", payload, move |p, r| {
            match awake_answer(r.as_ref()) {
                Some(Ok(())) => p.hold_started(words, minutes),
                Some(Err(why)) => {
                    p.hold_say(
                        if why.is_empty() {
                            "Couldn't start that. Try again."
                        } else {
                            &why
                        },
                        true,
                    );
                    p.watch_load();
                }
                None => {
                    p.hold_say("Couldn't start that. Try again.", true);
                    p.watch_load();
                }
            }
        });
    }

    pub(super) fn hold_release(&self, key: &str) {
        self.agents_call("agents:release", json!({ "key": key }), |p, r| {
            if r.is_some_and(|v| flag(&v, "ok")) {
                p.hold_say("Released.", false);
            } else {
                p.hold_say("Couldn't release that. Try again.", true);
            }
            p.watch_load();
        });
    }

    // ------------------------------------------------------ watched apps

    /// A watched app's own switch, or its Remove.
    pub(super) fn app_set(&self, name: &str, on: Option<bool>) {
        let payload = match on {
            Some(on) => json!({ "name": name, "on": on }),
            None => json!({ "name": name, "remove": true }),
        };
        self.agents_call("agents:watch", payload, |p, r| {
            if !r.is_some_and(|v| p.watch_take(&v)) {
                p.watch_status(NOT_SAVED, true);
                p.announce(NOT_SAVED, "assertive");
            }
        });
    }

    pub(super) fn picker_is_open(&self) -> bool {
        self.st.borrow().agents.picker.is_some()
    }

    pub(super) fn picker_open(&self) {
        self.st.borrow_mut().agents.picker = Some(Picker {
            loading: true,
            ..Picker::default()
        });
        let s = self.s();
        s.set_picker_epoch(s.get_picker_epoch().wrapping_add(1));
        s.set_picker_open(true);
        self.picker_render();
        self.picker_fetch(false);
    }

    pub(super) fn picker_close(&self) {
        self.st.borrow_mut().agents.picker = None;
        let s = self.s();
        s.set_picker_open(false);
        s.set_picker_rows(ModelRc::default());
        s.set_picker_mark(-1);
    }

    /// Reads what is running: with \`background\`, the programs with no
    /// window too.
    fn picker_fetch(&self, background: bool) {
        self.agents_call(
            "agents:apps",
            json!({ "background": background }),
            move |p, r| {
                {
                    let mut st = p.st.borrow_mut();
                    let Some(pk) = st.agents.picker.as_mut() else {
                        return;
                    };
                    pk.loading = false;
                    if let Some(list) = r.as_ref().and_then(|v| v["apps"].as_array()) {
                        pk.apps = list.clone();
                        pk.background = background;
                    }
                }
                p.picker_render();
            },
        );
    }

    /// What the search field holds.
    pub(super) fn picker_search(&self, query: &str) {
        let fetch = {
            let mut st = self.st.borrow_mut();
            let Some(pk) = st.agents.picker.as_mut() else {
                return;
            };
            pk.query = query.to_string();
            pk.mark = 0;
            // Typing also finds what runs with no window: read once.
            !query.trim().is_empty() && !pk.background && !pk.loading
        };
        if fetch {
            if let Some(pk) = self.st.borrow_mut().agents.picker.as_mut() {
                pk.loading = true;
            }
            self.picker_fetch(true);
        }
        self.picker_render();
    }

    fn picker_render(&self) {
        let (rows, mark, loading) = {
            let st = self.st.borrow();
            let Some(pk) = st.agents.picker.as_ref() else {
                return;
            };
            let list = picker_list(&pk.apps, &pk.query);
            let mark = if list.is_empty() {
                -1
            } else {
                pk.mark.min(list.len() - 1) as i32
            };
            let rows: Vec<SetComboRow> = list
                .iter()
                .map(|a| {
                    let name = text(a, "name");
                    let label = Some(text(a, "label"))
                        .filter(|l| !l.is_empty())
                        .unwrap_or_else(|| name.clone());
                    SetComboRow {
                        header: false,
                        detail: if flag(a, "windowed") {
                            format!("{name}.exe")
                        } else {
                            format!("{name}.exe, no window")
                        }
                        .into(),
                        id: name.into(),
                        name: label.into(),
                        checked: flag(a, "watched"),
                    }
                })
                .collect();
            (rows, mark, pk.loading)
        };
        let s = self.s();
        s.set_picker_rows(ModelRc::new(VecModel::from(rows)));
        s.set_picker_loading(loading);
        s.set_picker_mark(mark);
        let k = self.scale.get();
        s.set_picker_scroll((mark.max(0) as f32 * 44.0 + 22.0) * k);
    }

    /// Adds the app, or takes it off the list when it is on it.
    pub(super) fn picker_toggle(&self, name: &str) {
        let (app, background) = {
            let st = self.st.borrow();
            let Some(pk) = st.agents.picker.as_ref() else {
                return;
            };
            (
                pk.apps.iter().find(|a| text(a, "name") == name).cloned(),
                pk.background,
            )
        };
        let Some(app) = app else {
            return;
        };
        let label = text(&app, "label");
        let (payload, said) = if flag(&app, "watched") {
            (
                json!({ "name": name, "remove": true }),
                format!("{label} was taken off the list."),
            )
        } else {
            (
                json!({ "name": name, "label": label }),
                format!("{label} is on the list."),
            )
        };
        self.agents_call("agents:watch", payload, move |p, r| {
            if r.is_some_and(|v| p.watch_take(&v)) {
                p.announce(&said, "polite");
            } else {
                p.announce(NOT_SAVED, "assertive");
            }
            // The list says again which apps are watched.
            p.picker_fetch(background);
        });
    }

    /// Up, Down, Enter and Esc in the open picker; every other key is the
    /// search field's.
    pub(super) fn picker_key(&self, k: &KeyPress) -> bool {
        let (count, mark, marked) = {
            let st = self.st.borrow();
            let Some(pk) = st.agents.picker.as_ref() else {
                return false;
            };
            let list = picker_list(&pk.apps, &pk.query);
            let mark = pk.mark.min(list.len().saturating_sub(1));
            (list.len(), mark, list.get(mark).map(|a| text(a, "name")))
        };
        let go = |to: usize| {
            if let Some(pk) = self.st.borrow_mut().agents.picker.as_mut() {
                pk.mark = to;
            }
            self.picker_render();
        };
        match k.vk {
            0x28 if count > 0 => go((mark + 1) % count),
            0x26 if count > 0 => go((mark + count - 1) % count),
            0x0D => {
                if let Some(name) = marked {
                    self.picker_toggle(&name);
                }
            }
            0x1B => self.picker_close(),
            _ => return false,
        }
        true
    }

    // ------------------------------------------------------ time worked

    pub(super) fn time_reset(&self, arg: &str) {
        let ask = arg == "ask";
        self.st.borrow_mut().agents.time_confirm = ask;
        self.s().set_time_confirm(ask);
        if arg != "yes" {
            return;
        }
        self.agents_call("agents:time-reset", Value::Null, |p, r| {
            let Some(time) = r else {
                p.announce("Couldn't reset the times. Try again.", "assertive");
                return;
            };
            if let Some(snap) = p.st.borrow_mut().agents.snap.as_mut() {
                snap["time"] = time.clone();
            }
            p.time_render(&time);
            p.announce("The times are reset.", "polite");
        });
    }

    pub(super) fn time_confirming(&self) -> bool {
        self.st.borrow().agents.time_confirm
    }

    // --------------------------------------------- replacing Aevalsistant

    fn takeover_load(&self) {
        self.agents_call("agents:takeover-status", Value::Null, |p, r| {
            if let Some(v) = r {
                p.st.borrow_mut().agents.takeover = Some(v);
            }
            p.takeover_render();
        });
    }

    fn takeover_render(&self) {
        let (status, steps, taking, installed) = {
            let st = self.st.borrow();
            (
                st.agents.takeover.clone(),
                st.agents.steps.clone(),
                st.agents.taking,
                st.agents
                    .snap
                    .as_ref()
                    .is_some_and(|s| flag(s, "aevalsistant")),
            )
        };
        let s = self.s();
        let rows: Vec<SetToggle> = steps
            .iter()
            .map(|step| {
                let state = text(step, "state");
                SetToggle {
                    id: text(step, "id").into(),
                    name: step_title(&text(step, "id"), &text(step, "title")).into(),
                    note: text(step, "detail").into(),
                    on: state == "done",
                    error: state == "failed",
                }
            })
            .collect();
        let nothing = Offer {
            lead: String::new(),
            does: Vec::new(),
            files: Vec::new(),
        };
        let (shown, offer, button) = match &status {
            Some(st) => {
                let pending = flag(st, "pending") || flag(st, "offer");
                let taken = flag(st, "takenOver");
                let can_undo = taken && flag(st, "canUndo");
                let offer = if pending {
                    let files: Vec<String> = st["files"]
                        .as_array()
                        .map(|l| {
                            l.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default();
                    takeover_offer(&text(st, "summary"), &files)
                } else if taken {
                    let mut o = nothing;
                    o.lead = "Aevaleron has taken over from Aevalsistant on this PC. Its files are still on disk; remove it from Windows' installed apps when you like.".to_string();
                    if can_undo {
                        o.does.push("Undo replace puts the files, your settings and Aevalsistant's start with Windows back as they were before.".to_string());
                    }
                    o
                } else {
                    let mut o = nothing;
                    o.lead = text(st, "summary");
                    o
                };
                (
                    pending || taken || flag(st, "installed") || !rows.is_empty(),
                    offer,
                    if pending {
                        "Replace Aevalsistant"
                    } else if can_undo {
                        UNDO
                    } else {
                        ""
                    },
                )
            }
            // No answer about it: go by whether its program is here.
            None => (
                installed || !rows.is_empty(),
                takeover_offer("Aevalsistant is on this PC.", &[]),
                "Replace Aevalsistant",
            ),
        };
        let lines = |l: &[String]| -> ModelRc<SharedString> {
            let l: Vec<SharedString> = l.iter().map(|x| x.as_str().into()).collect();
            ModelRc::new(VecModel::from(l))
        };
        s.set_takeover_shown(shown);
        s.set_takeover_line(offer.lead.as_str().into());
        s.set_takeover_does(lines(&offer.does));
        s.set_takeover_files(lines(&offer.files));
        s.set_takeover_button(button.into());
        s.set_takeover_busy(taking);
        s.set_takeover_steps(ModelRc::new(VecModel::from(rows)));
    }

    /// Runs the takeover and lists how each step went.
    pub(super) fn takeover_run(&self) {
        if std::mem::replace(&mut self.st.borrow_mut().agents.taking, true) {
            return;
        }
        // The one button is "Undo replace" once the takeover is done and
        // its note of what it changed is still there.
        let undo = self.s().get_takeover_button() == UNDO;
        self.takeover_render();
        let channel = if undo {
            "agents:takeover-undo"
        } else {
            "agents:takeover"
        };
        self.agents_call(channel, Value::Null, move |p, r| {
            {
                let mut st = p.st.borrow_mut();
                st.agents.taking = false;
                if let Some(v) = &r {
                    st.agents.steps = v["steps"].as_array().cloned().unwrap_or_default();
                    if v["status"].is_object() {
                        st.agents.takeover = Some(v["status"].clone());
                    }
                }
            }
            match &r {
                Some(v) => p.announce(&text(v, "summary"), "polite"),
                None if undo => p.announce("Couldn't undo that. Try again.", "assertive"),
                None => p.announce("Couldn't replace Aevalsistant. Try again.", "assertive"),
            }
            p.takeover_render();
            // The takeover switches watching on with the imported settings.
            p.call("agents:get", Value::Null, 0, |p, r| {
                if let Some(v) = r.value() {
                    p.watch_take(v);
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str, label: &str, windowed: bool, watched: bool) -> Value {
        json!({ "name": name, "label": label, "windowed": windowed, "watched": watched })
    }

    #[test]
    fn the_picker_lists_windowed_apps_first_and_background_ones_only_while_typing() {
        let apps = vec![
            app("svchost", "svchost", false, false),
            app("blender", "Blender", true, true),
            app("code", "Visual Studio Code", true, false),
            app("ffmpeg", "ffmpeg", false, false),
        ];
        let names = |q: &str| -> Vec<String> {
            picker_list(&apps, q)
                .iter()
                .map(|a| text(a, "name"))
                .collect()
        };
        assert_eq!(names(""), ["blender", "code"]);
        assert_eq!(names("FF"), ["ffmpeg"]);
        // A match on the label or on the program's name, windowed first.
        assert_eq!(names("s"), ["code", "svchost"]);
        assert!(names("nothing like this").is_empty());
    }

    #[test]
    fn a_watched_app_with_no_window_stays_listed_so_it_can_be_removed() {
        let apps = vec![app("render-node", "render-node", false, true)];
        assert_eq!(picker_list(&apps, "").len(), 1);
    }

    #[test]
    fn quitting_asks_only_while_something_would_be_cut_off() {
        let ask = |v: Value| SettingsPage::quit_question(&v);
        assert!(ask(json!({ "prefs": { "enabled": false }, "working": 3 })).is_none());
        assert!(ask(json!({ "prefs": { "enabled": true }, "working": 0 })).is_none());
        let one = ask(json!({ "prefs": { "enabled": true }, "working": 1 })).unwrap();
        assert!(one.starts_with("1 agent is working."));
        let two = ask(json!({ "prefs": { "enabled": true }, "working": 2 })).unwrap();
        assert!(two.starts_with("2 agents are working."));
        let held = ask(json!({ "prefs": { "enabled": true }, "working": 0, "holds": [{}] }));
        assert!(held.unwrap().starts_with("This PC is being kept awake"));
        let open = ask(json!({ "prefs": { "enabled": true }, "openApps": [{}] }));
        assert!(open.unwrap().starts_with("A watched app is open"));
    }

    #[test]
    fn the_replace_offer_names_every_file_it_changes() {
        let line = takeover_offer("Aevalsistant is on this PC.", &[]).whole();
        for part in [
            "over your current Coding agents settings",
            "each agent's settings file",
            "CLAUDE.md",
            "asks Aevalsistant to close",
            "starting with Windows",
            "putting this PC to sleep",
        ] {
            assert!(line.contains(part), "missing: {part}");
        }
    }

    #[test]
    fn the_replace_offer_lists_the_files_one_by_one() {
        let files = vec![
            "~/.claude/settings.json".to_string(),
            "~/.codex/hooks.json".to_string(),
            "~/.claude/CLAUDE.md".to_string(),
        ];
        let offer = takeover_offer("Aevalsistant is running.", &files);
        // Each file is its own line, as the status named it.
        assert_eq!(offer.files, files);
        assert!(offer.does.last().unwrap().ends_with("first:"));
        let whole = offer.whole();
        for part in [
            "Aevalsistant is running. Aevaleron does the same job.",
            "over your current Coding agents settings",
            "putting this PC to sleep",
            "asks Aevalsistant to close",
            "starting with Windows",
            "A copy of each is saved beside it first",
            "~/.codex/hooks.json",
        ] {
            assert!(whole.contains(part), "missing: {part}");
        }
        // One file: it says "this file".
        let one = takeover_offer("Aevalsistant is running.", &files[..1]);
        assert!(one.does.last().unwrap().contains("in this file"));
    }

    #[test]
    fn a_takeover_step_is_named_in_plain_words() {
        assert_eq!(
            step_title("hooks", "Point the agents at Aevaleron"),
            "Tell your coding agents to report to Aevaleron"
        );
        assert_eq!(
            step_title("guide", "Swap the guide in CLAUDE.md"),
            "Update the instructions file for Claude Code"
        );
        for id in ["quit", "autostart", "settings", "time", "files"] {
            let title = step_title(id, "x");
            assert_ne!(title, "x", "{id}");
            // No word a newcomer would not know.
            for jargon in ["hook", "guide", "Point"] {
                assert!(!title.contains(jargon), "{id}: {title}");
            }
        }
        // A step this page does not know keeps its own name.
        assert_eq!(step_title("later", "Something new"), "Something new");
    }

    #[test]
    fn an_awake_answer_is_taken_refused_or_not_one() {
        assert_eq!(awake_answer(None), None);
        assert_eq!(awake_answer(Some(&Value::Null)), None);
        assert_eq!(awake_answer(Some(&json!({ "ok": true }))), Some(Ok(())));
        assert_eq!(awake_answer(Some(&json!({ "key": "you" }))), Some(Ok(())));
        assert_eq!(
            awake_answer(Some(&json!("Keeping this PC awake for 2h."))),
            Some(Ok(()))
        );
        assert_eq!(
            awake_answer(Some(&json!({ "error": "Agent watching is off." }))),
            Some(Err("Agent watching is off.".to_string()))
        );
        assert_eq!(
            awake_answer(Some(&json!({ "ok": false }))),
            Some(Err(String::new()))
        );
    }

    #[test]
    fn the_summaries_say_work_and_seconds_not_turns() {
        assert_eq!(cards_summary(0, 1), "After any work, shown 8 seconds");
        assert_eq!(cards_summary(1, 1), "After 1 min of work, shown 8 seconds");
        assert_eq!(
            cards_summary(3, 2),
            "After 15 min of work, shown 14 seconds"
        );
        assert_eq!(hold_summary(0), "Not now");
        assert_eq!(hold_summary(2), "2 keeping it awake now");
    }

    #[test]
    fn time_worked_reads_in_hours_and_minutes() {
        assert_eq!(worked(0), "under a minute");
        assert_eq!(worked(59), "under a minute");
        assert_eq!(worked(60), "1m");
        assert_eq!(worked(3600), "1h");
        assert_eq!(worked(7500), "2h 5m");
    }

    #[test]
    fn a_segment_marks_the_choice_it_is_given() {
        use slint::Model;
        let m = choices(["a", "b", "c"], 1);
        let checked: Vec<bool> = m.iter().map(|c| c.checked).collect();
        assert_eq!(checked, [false, true, false]);
        assert_eq!(m.row_data(2).unwrap().id, "2");
    }
}
