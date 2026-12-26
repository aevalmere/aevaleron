//! One entry per coding agent: where its hooks live, what an entry looks
//! like, and how its payload maps onto the events `sessions` works in. Port of
//! Aevalsistant's `Agents.cs`.
//!
//! Every agent with a hook system gets the same treatment: one entry per
//! lifecycle event that runs `Aevaleron.exe --hook <agent>`. The config
//! formats differ in three ways:
//!
//! - Grouped: `event -> [ { matcher?, hooks: [ {type, command, ..} ] } ]`
//!   (Claude Code, Codex, Gemini CLI)
//! - Flat: `event -> [ {command, ..} ]` (Cursor, Windsurf)
//! - Own: a whole file that belongs to this app (Copilot CLI, OpenCode)
//!
//! Everything in a file that is not ours stays as it was. The one exception
//! is asked for by name: taking over from Aevalsistant (`take_over`) swaps
//! its entries for ours in the same write.

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use super::sessions::HookEvent;
use super::splice::{self, Refusal};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Grouped,
    Flat,
    Own,
}

#[derive(Debug)]
pub struct AgentSpec {
    /// The argument after `--hook`.
    pub id: &'static str,
    /// Shown in cards and Settings.
    pub name: &'static str,
    /// The config folder under the user profile; the agent counts as
    /// installed when it exists.
    pub dir: &'static str,
    /// The file edited or owned, relative to the profile.
    pub file: &'static str,
    pub layout: Layout,
    pub events: &'static [&'static str],
    /// A one-time step the person has to take, shown in Settings.
    pub note: &'static str,
}

const COPILOT_EVENTS: [&str; 4] = [
    "userPromptSubmitted",
    "agentStop",
    "errorOccurred",
    "sessionEnd",
];

pub static ALL: [AgentSpec; 7] = [
    AgentSpec {
        id: "claude",
        name: "Claude Code",
        dir: ".claude",
        file: ".claude\\settings.json",
        layout: Layout::Grouped,
        events: &[
            "UserPromptSubmit",
            "Stop",
            "StopFailure",
            "Notification",
            "SubagentStart",
            "SubagentStop",
            "SessionEnd",
        ],
        note: "Restart open sessions once.",
    },
    AgentSpec {
        id: "codex",
        name: "Codex",
        dir: ".codex",
        file: ".codex\\hooks.json",
        layout: Layout::Grouped,
        events: &[
            "UserPromptSubmit",
            "Stop",
            "PermissionRequest",
            "Interrupt",
            "SubagentStart",
            "SubagentStop",
            "SessionEnd",
        ],
        note: "One more step: in Codex, type /hooks and approve Aevaleron's entry.",
    },
    AgentSpec {
        id: "gemini",
        name: "Gemini CLI",
        dir: ".gemini",
        file: ".gemini\\settings.json",
        layout: Layout::Grouped,
        events: &["BeforeAgent", "AfterAgent", "Notification", "SessionEnd"],
        note: "Restart open sessions once.",
    },
    AgentSpec {
        id: "copilot",
        name: "Copilot CLI",
        dir: ".copilot",
        file: ".copilot\\hooks\\aevaleron.json",
        layout: Layout::Own,
        events: &COPILOT_EVENTS,
        note: "Restart open sessions once.",
    },
    AgentSpec {
        id: "cursor",
        name: "Cursor",
        dir: ".cursor",
        file: ".cursor\\hooks.json",
        layout: Layout::Flat,
        events: &[
            "beforeSubmitPrompt",
            "afterAgentResponse",
            "stop",
            "sessionEnd",
        ],
        note: "",
    },
    AgentSpec {
        id: "windsurf",
        name: "Windsurf",
        dir: ".codeium\\windsurf",
        file: ".codeium\\windsurf\\hooks.json",
        layout: Layout::Flat,
        events: &["pre_user_prompt", "post_cascade_response"],
        note: "",
    },
    AgentSpec {
        id: "opencode",
        name: "OpenCode",
        dir: ".config\\opencode",
        file: ".config\\opencode\\plugins\\aevaleron.js",
        layout: Layout::Own,
        events: &[],
        note: "Restart OpenCode once.",
    },
];

/// The spec for `id`; Claude Code's for an id this build does not know.
pub fn get(id: &str) -> &'static AgentSpec {
    ALL.iter().find(|a| a.id == id).unwrap_or(&ALL[0])
}

/// What people call an agent, including the two that are watched without
/// hooks (`freebuff`, `chats`), which have no spec.
pub fn name_of(id: &str) -> &'static str {
    match id {
        "freebuff" => "Freebuff",
        "chat" => "Chat apps",
        _ => get(id).name,
    }
}

/// As `name_of`, but None for an id this build does not know, where
/// `name_of` would say Claude Code: for words that name who did something.
pub fn known_name(id: &str) -> Option<&'static str> {
    match id {
        "freebuff" | "chat" => Some(name_of(id)),
        _ => ALL.iter().find(|a| a.id == id).map(|a| a.name),
    }
}

/// An agent's file as a person would write it: "~/.claude/settings.json".
pub fn shown(a: &AgentSpec) -> String {
    format!("~/{}", a.file.replace('\\', "/"))
}

/// One hook entry for `event`.
fn entry(a: &AgentSpec, event: &str, cmd: &str) -> Value {
    match a.id {
        // Async so Claude Code never waits on us; SessionEnd stays
        // synchronous so the message leaves before the session exits.
        "claude" if event == "SessionEnd" => {
            json!({ "type": "command", "command": cmd, "timeout": 10 })
        }
        // Interrupt and SessionEnd allow at most 3 seconds.
        "codex" if event == "SessionEnd" || event == "Interrupt" => {
            json!({ "type": "command", "command": cmd, "timeout": 3 })
        }
        "claude" | "codex" => {
            json!({ "type": "command", "command": cmd, "timeout": 10, "async": true })
        }
        // Milliseconds.
        "gemini" => {
            json!({ "name": "aevaleron", "type": "command", "command": cmd, "timeout": 5000 })
        }
        // On Windows Windsurf runs the "powershell" field.
        "windsurf" => {
            json!({ "command": cmd, "powershell": powershell(cmd), "show_output": false })
        }
        _ => json!({ "command": cmd, "timeout": 10 }),
    }
}

/// The whole file for an `Own` agent.
fn own_content(a: &AgentSpec, cmd: &str) -> String {
    if a.id == "opencode" {
        return opencode_plugin(cmd);
    }
    // Copilot's camelCase payloads carry no event name, so the command line
    // does. On Windows Copilot runs the "powershell" field, falling back to
    // "command".
    let mut hooks = Map::new();
    for ev in COPILOT_EVENTS {
        let one = json!({
            "type": "command",
            "command": format!("{cmd} {ev}"),
            "powershell": format!("{} {ev}", powershell(cmd)),
            "timeoutSec": 10,
        });
        hooks.insert(ev.to_string(), json!([one]));
    }
    let root = json!({ "version": 1, "hooks": hooks });
    format!("{}\n", pretty(&root))
}

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

/// PowerShell runs a quoted path only behind its call operator.
fn powershell(command: &str) -> String {
    if command.starts_with('"') {
        format!("& {command}")
    } else {
        command.to_string()
    }
}

fn shell_safe(part: &str) -> bool {
    !part.is_empty()
        && part
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '~' | ':'))
}

/// The exe path as a hook command can carry it. Hook commands run through
/// whichever shell each agent uses (bash, cmd or PowerShell), so the path
/// should work unquoted in all of them: forward slashes, and a folder whose
/// name has a space or a shell character swapped for its 8.3 short name
/// (`short_name` of the path up to that folder). With short names turned
/// off the path is quoted, which bash and cmd accept.
pub fn hook_path(exe: &str, short_name: impl Fn(&str) -> Option<String>) -> String {
    let parts: Vec<&str> = exe.split('\\').collect();
    let mut result: Vec<String> = parts.iter().map(|p| p.to_string()).collect();
    for i in 1..parts.len() {
        if shell_safe(parts[i]) {
            continue;
        }
        let upto = parts[..=i].join("\\");
        if let Some(short) = short_name(&upto) {
            if let Some(last) = short.rsplit('\\').next().filter(|l| !l.is_empty()) {
                result[i] = last.to_string();
            }
        }
    }
    let path = result.join("/");
    if result.iter().all(|p| shell_safe(p)) {
        path
    } else {
        format!("\"{path}\"")
    }
}

/// Claude Code takes the bare `--hook` form; every other agent names itself.
pub fn command_for(a: &AgentSpec, base: &str) -> String {
    if a.id == "claude" {
        base.to_string()
    } else {
        format!("{base} {}", a.id)
    }
}

/// Where a session runs, as shown after the title: "VS Code",
/// "Codex · Terminal", "Cursor".
pub fn place(agent: &str, host: &str) -> String {
    if agent.is_empty() || agent == "claude" || agent == "chat" {
        return host.to_string();
    }
    let name = name_of(agent);
    if host.is_empty() || host == name {
        name.to_string()
    } else {
        format!("{name} \u{b7} {host}")
    }
}

/// Whether a hook command is one this app wrote, under its name now or as
/// AevalBuddy (`OLD_NAME`): an upgrade replaces those instead of leaving a
/// hook that runs an exe which is gone.
pub fn is_ours(command: &str) -> bool {
    runs_one_of(command, &["aevaleron", OLD_NAME])
}

/// The file name of the program a hook command runs, in lower case: what
/// stands before the ` --hook` argument, without quotes, PowerShell's call
/// operator or folders. None when the command has no such argument.
fn hook_exe(command: &str) -> Option<String> {
    let lower = command.to_lowercase();
    let (at, _) = lower.match_indices(" --hook").find(|(i, found)| {
        let after = &lower[i + found.len()..];
        after.is_empty() || after.starts_with(' ')
    })?;
    let exe = lower[..at].trim();
    let exe = exe.strip_prefix('&').unwrap_or(exe).trim();
    let exe = exe.trim_matches(['"', '\'']);
    let name = exe.rsplit(['/', '\\']).next().unwrap_or_default();
    (!name.is_empty()).then(|| name.to_string())
}

/// Whether a hook command runs an exe called one of `names` (or that name
/// with a suffix, as a renamed or a development build has) with `--hook`.
/// The name of a folder on the way does not count: a person's own script
/// kept in a folder called "aevalbuddy" is theirs.
fn runs_one_of(command: &str, names: &[&str]) -> bool {
    let Some(exe) = hook_exe(command) else {
        return false;
    };
    let Some(stem) = exe.strip_suffix(".exe") else {
        return false;
    };
    names.iter().any(|name| {
        stem.strip_prefix(name)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(['-', '_', '.', ' ']))
    })
}

/// The app's name before 2.0, as it appears in hook commands and file names.
pub const OLD_NAME: &str = "aevalbuddy";

/// Where an agent's own-file hooks were while the app was AevalBuddy.
pub fn old_file(a: &AgentSpec) -> Option<String> {
    (a.layout == Layout::Own).then(|| a.file.replace("aevaleron", OLD_NAME))
}

/// Whether `text`, a whole file under the old name, is the one this app
/// wrote as AevalBuddy. A file someone else keeps under that name stays.
pub fn is_old_file(text: &str) -> bool {
    text.to_lowercase().contains(OLD_NAME) && text.contains("--hook")
}

/// Aevalsistant, the tray app this is a port of, as its name appears in the
/// hook commands and the file names it wrote.
pub const THEIR_NAME: &str = "aevalsistant";

/// Whether a hook command is one Aevalsistant wrote (its `IsOurs`). Those
/// are left alone, except while taking over from it.
pub fn is_aevalsistants(command: &str) -> bool {
    runs_one_of(command, &[THEIR_NAME])
}

/// The whole file Aevalsistant keeps for an agent whose hooks are a file of
/// their own (Copilot CLI, OpenCode).
pub fn their_file(a: &AgentSpec) -> Option<String> {
    (a.layout == Layout::Own).then(|| a.file.replace("aevaleron", THEIR_NAME))
}

/// Whether `text`, one of those whole files, is Aevalsistant's. A file
/// someone else put under that name is not touched.
pub fn is_their_file(text: &str) -> bool {
    text.to_lowercase().contains(THEIR_NAME) && text.contains("--hook")
}

/// Whether an entry runs this app (`theirs` false) or this app or
/// Aevalsistant (`theirs` true).
fn entry_is(entry: &Value, theirs: bool) -> bool {
    let has = |k: &str| {
        entry
            .get(k)
            .and_then(Value::as_str)
            .is_some_and(|c| is_ours(c) || (theirs && is_aevalsistants(c)))
    };
    entry.is_object() && (has("command") || has("powershell"))
}

/// Takes our entries out of one event's list, and with `theirs` also
/// Aevalsistant's.
fn strip(list: &mut Vec<Value>, layout: Layout, theirs: bool) {
    if layout == Layout::Flat {
        list.retain(|h| !entry_is(h, theirs));
        return;
    }
    list.retain_mut(|group| {
        let Some(inner) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
            return true;
        };
        let before = inner.len();
        inner.retain(|h| !entry_is(h, theirs));
        // A group that held only those goes with them.
        !(inner.len() < before && inner.is_empty())
    });
}

/// Whether an agent's config holds hooks Aevalsistant wrote, under any
/// event. A file that cannot be read as JSON holds none that can be found.
pub fn holds_aevalsistants(a: &AgentSpec, text: &str) -> bool {
    if a.layout == Layout::Own {
        return false;
    }
    let Ok(root) = serde_json::from_str::<Value>(split_mark(text).1) else {
        return false;
    };
    let Some(hooks) = root.get("hooks").and_then(Value::as_object) else {
        return false;
    };
    let theirs = |entry: &Value| {
        let has = |k: &str| {
            entry
                .get(k)
                .and_then(Value::as_str)
                .is_some_and(is_aevalsistants)
        };
        has("command") || has("powershell")
    };
    hooks
        .values()
        .filter_map(Value::as_array)
        .flatten()
        .any(|item| match a.layout {
            Layout::Flat => theirs(item),
            _ => item
                .get("hooks")
                .and_then(Value::as_array)
                .is_some_and(|inner| inner.iter().any(theirs)),
        })
}

/// The file text with our hooks added (`command` given) or removed (`None`),
/// and whether that changed anything. `Ok(None)` means the file should not
/// exist (an owned file on removal). The app goes through `set_in`; this
/// is the same edit on text alone.
#[cfg(test)]
pub fn apply(
    a: &AgentSpec,
    text: Option<&str>,
    command: Option<&str>,
) -> Result<(Option<String>, bool), String> {
    edit(a, text, command, false)
}

/// As `apply`, and Aevalsistant's hooks leave in the same write, under
/// whichever event they sit: taking over from it. With `command` None
/// (an agent switched off) only the removing is done. The app goes through
/// `set_in`; this is the same edit on text alone.
#[cfg(test)]
pub fn take_over(
    a: &AgentSpec,
    text: Option<&str>,
    command: Option<&str>,
) -> Result<(Option<String>, bool), String> {
    edit(a, text, command, true)
}

fn edit(
    a: &AgentSpec,
    text: Option<&str>,
    command: Option<&str>,
    theirs: bool,
) -> Result<(Option<String>, bool), String> {
    if a.layout == Layout::Own {
        let want = command.map(|c| own_content(a, c));
        let changed = want.as_deref() != text;
        return Ok((want, changed));
    }
    let file = shown(a);
    // A byte order mark (Windows PowerShell writes one) is not JSON, and
    // stays where it is.
    let (mark, raw) = split_mark(text.unwrap_or_default());
    let blank = raw.trim().is_empty();
    let shape = Shape::of(raw);
    let before: Option<Map<String, Value>> = if blank {
        None
    } else {
        match serde_json::from_str::<Value>(raw) {
            Ok(Value::Object(m)) => Some(m),
            Ok(_) => {
                return Err(format!(
                    "{file} is not a JSON object, so it was left as it is."
                ))
            }
            Err(e) => {
                return Err(format!(
                    "{file} is not plain JSON, so it was left as it is ({e})."
                ))
            }
        }
    };
    let mut root = before.clone().unwrap_or_default();

    if a.id == "cursor" && command.is_some() && !root.contains_key("version") {
        root.insert("version".into(), json!(1));
    }
    if root.get("hooks").is_some_and(|h| !h.is_object()) {
        return Err(format!(
            "\"hooks\" in {file} is not an object, so it was left as it is."
        ));
    }
    if command.is_some() && !root.contains_key("hooks") {
        root.insert("hooks".into(), json!({}));
    }
    if let Some(Value::Object(hooks)) = root.get_mut("hooks") {
        if theirs {
            // Aevalsistant's entries go wherever they are, also under an
            // event this build has no hook for.
            let others: Vec<String> = hooks
                .keys()
                .filter(|k| !a.events.contains(&k.as_str()))
                .cloned()
                .collect();
            for ev in others {
                let Some(Value::Array(list)) = hooks.get_mut(&ev) else {
                    continue;
                };
                let had = list.len();
                strip(list, a.layout, true);
                if list.is_empty() && had > 0 {
                    hooks.shift_remove(&ev);
                }
            }
        }
        for ev in a.events {
            if let Some(Value::Array(list)) = hooks.get_mut(*ev) {
                strip(list, a.layout, theirs);
            }
            match command {
                Some(cmd) => {
                    let one = entry(a, ev, cmd);
                    let item = if a.layout == Layout::Grouped {
                        json!({ "hooks": [one] })
                    } else {
                        one
                    };
                    match hooks.get_mut(*ev) {
                        Some(Value::Array(list)) => list.push(item),
                        _ => {
                            hooks.insert((*ev).to_string(), json!([item]));
                        }
                    }
                }
                None => {
                    let empty = hooks
                        .get(*ev)
                        .and_then(Value::as_array)
                        .is_some_and(Vec::is_empty);
                    if empty {
                        hooks.shift_remove(*ev);
                    }
                }
            }
        }
    }
    let no_hooks = root
        .get("hooks")
        .and_then(Value::as_object)
        .is_some_and(Map::is_empty);
    if command.is_none() && no_hooks {
        root.shift_remove("hooks");
    }
    let after = Value::Object(root);
    let Some(before) = before.map(Value::Object) else {
        // Nothing of the person's to keep: the file is written whole.
        let text = format!("{mark}{}{}", shape.write(&after), shape.line_end);
        return Ok((Some(text), command.is_some()));
    };
    if before == after {
        return Ok((text.map(String::from), false));
    }
    // The person's file is never printed again as a whole: what did not
    // change keeps every byte (numbers as written, layout, keys named
    // twice), and only our own entries are written fresh.
    let lay = splice::Layout {
        indent: &shape.indent,
        line_end: shape.line_end,
    };
    match splice::splice(raw, &before, &after, &lay) {
        Ok(next) => Ok((Some(format!("{mark}{next}")), true)),
        Err(why) => {
            let why = match why {
                Refusal::Twice(key) => format!("has the key \"{key}\" twice in one place, which Aevaleron cannot write back exactly"),
                Refusal::Number(n) => format!("has the number {n}, which Aevaleron cannot write back exactly"),
                Refusal::Mismatch => "could not be changed without changing something else in it".to_string(),
            };
            Err(format!("{file} {why}, so it was left as it is."))
        }
    }
}

/// A text split into its byte order mark, if it starts with one, and the
/// rest.
fn split_mark(text: &str) -> (&str, &str) {
    match text.strip_prefix('\u{feff}') {
        Some(rest) => (&text[..text.len() - rest.len()], rest),
        None => ("", text),
    }
}

/// How the person's file is laid out, so it is written back the same way:
/// what one level is indented with, and its line ends.
struct Shape {
    indent: String,
    line_end: &'static str,
}

impl Shape {
    fn of(text: &str) -> Shape {
        let indent = text
            .lines()
            .skip(1)
            .map(|line| &line[..line.len() - line.trim_start_matches([' ', '\t']).len()])
            .find(|lead| !lead.is_empty())
            .filter(|lead| lead.len() <= 8)
            .unwrap_or("  ");
        Shape {
            indent: indent.to_string(),
            line_end: if text.contains("\r\n") { "\r\n" } else { "\n" },
        }
    }

    fn write(&self, v: &Value) -> String {
        use serde::Serialize;
        let mut out = Vec::new();
        let fmt = serde_json::ser::PrettyFormatter::with_indent(self.indent.as_bytes());
        let mut ser = serde_json::Serializer::with_formatter(&mut out, fmt);
        if v.serialize(&mut ser).is_err() {
            return String::new();
        }
        let text = String::from_utf8(out).unwrap_or_default();
        if self.line_end == "\n" {
            text
        } else {
            // A JSON string never holds a bare line end, so only the
            // layout's own are changed.
            text.replace('\n', self.line_end)
        }
    }
}

/// Whether every event of `a` already runs `command`.
pub fn is_installed(a: &AgentSpec, text: Option<&str>, command: &str) -> bool {
    if a.layout == Layout::Own {
        return text.is_some_and(|t| t == own_content(a, command));
    }
    let Some(root) = text.and_then(|t| serde_json::from_str::<Value>(split_mark(t).1).ok()) else {
        return false;
    };
    let Some(hooks) = root.get("hooks").and_then(Value::as_object) else {
        return false;
    };
    let runs = |entry: &Value| entry.get("command").and_then(Value::as_str) == Some(command);
    a.events.iter().all(|ev| {
        let Some(list) = hooks.get(*ev).and_then(Value::as_array) else {
            return false;
        };
        list.iter().any(|item| match a.layout {
            Layout::Flat => runs(item),
            _ => item
                .get("hooks")
                .and_then(Value::as_array)
                .is_some_and(|inner| inner.iter().any(runs)),
        })
    })
}

// ---------------------------------------------------------------- adapters

/// Fills `e` from one agent's hook payload. Event names come out as Claude
/// Code's, which is what `SessionBook` works in; Interrupt and AgentText are
/// the two additions. `e.name` may already hold the event from the command
/// line (Copilot).
pub fn normalize(agent: &str, h: &Value, e: &mut HookEvent, pwd: &str) {
    let s = |k: &str| {
        h.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    match agent {
        "codex" => {
            e.session_id = s("session_id");
            e.cwd = s("cwd");
            e.transcript = s("transcript_path");
            e.agent_id = s("agent_id");
            e.agent_type = s("agent_type");
            e.last_assistant = s("last_assistant_message");
            e.name = s("hook_event_name");
            if e.name == "PermissionRequest" {
                e.name = "Notification".into();
                e.notification_type = "permission_prompt".into();
                let tool = s("tool_name");
                let why = h["tool_input"]["description"].as_str().unwrap_or_default();
                e.message = if !why.is_empty() {
                    why.to_string()
                } else if !tool.is_empty() {
                    format!("Codex wants to use {tool}")
                } else {
                    "Codex is asking for permission.".to_string()
                };
            }
        }
        "gemini" => {
            e.session_id = s("session_id");
            e.cwd = s("cwd");
            e.transcript = s("transcript_path");
            match s("hook_event_name").as_str() {
                "BeforeAgent" => e.name = "UserPromptSubmit".into(),
                "AfterAgent" => {
                    e.name = "Stop".into();
                    e.last_assistant = s("prompt_response");
                }
                "SessionEnd" => e.name = "SessionEnd".into(),
                "Notification" => {
                    // Gemini also sends errors, warnings and info here. Only
                    // a tool permission request needs you; versions without
                    // the type sent only those.
                    let kind = s("notification_type");
                    if kind.is_empty() || kind == "ToolPermission" {
                        e.name = "Notification".into();
                        e.notification_type = "permission_prompt".into();
                        e.message = or(s("message"), "Gemini is asking for permission.");
                    }
                }
                _ => {}
            }
        }
        "copilot" => {
            e.session_id = or(s("sessionId"), &s("session_id"));
            e.cwd = s("cwd");
            e.transcript = s("transcriptPath");
            e.name = match e.name.as_str() {
                "userPromptSubmitted" => "UserPromptSubmit",
                "agentStop" => "Stop",
                "sessionEnd" => "SessionEnd",
                // A recoverable error does not end the turn.
                "errorOccurred" if h["recoverable"] == true => "",
                "errorOccurred" => "StopFailure",
                other => other,
            }
            .to_string();
        }
        "cursor" => {
            e.session_id = s("conversation_id");
            e.transcript = s("transcript_path");
            e.cwd = h["workspace_roots"]
                .as_array()
                .and_then(|roots| roots.iter().find_map(Value::as_str))
                .unwrap_or_default()
                .to_string();
            match s("hook_event_name").as_str() {
                "beforeSubmitPrompt" => e.name = "UserPromptSubmit".into(),
                "afterAgentResponse" => {
                    e.name = "AgentText".into();
                    e.last_assistant = s("text");
                }
                "sessionEnd" => e.name = "SessionEnd".into(),
                "stop" => {
                    e.name = match s("status").as_str() {
                        "aborted" => "Interrupt",
                        "error" => "StopFailure",
                        _ => "Stop",
                    }
                    .to_string();
                }
                _ => {}
            }
        }
        "windsurf" => {
            e.session_id = s("trajectory_id");
            match s("agent_action_name").as_str() {
                "pre_user_prompt" => e.name = "UserPromptSubmit".into(),
                "post_cascade_response" => {
                    e.name = "Stop".into();
                    let reply = h["tool_info"]["response"].as_str().unwrap_or_default();
                    e.last_assistant = reply.to_string();
                }
                _ => {}
            }
        }
        "opencode" => {
            // Sent by our own plugin: {"event": "..", "session": "..",
            // "cwd": ".."}.
            e.session_id = s("session");
            e.cwd = s("cwd");
            match s("event").as_str() {
                "busy" => e.name = "UserPromptSubmit".into(),
                "idle" => e.name = "Stop".into(),
                "error" => e.name = "StopFailure".into(),
                "permission" => {
                    e.name = "Notification".into();
                    e.notification_type = "permission_prompt".into();
                    e.message = or(s("message"), "OpenCode is asking for permission.");
                }
                _ => {}
            }
        }
        _ => {
            // Claude Code.
            e.name = s("hook_event_name");
            e.session_id = s("session_id");
            e.cwd = s("cwd");
            e.transcript = s("transcript_path");
            e.message = s("message");
            e.notification_type = s("notification_type");
            e.last_assistant = s("last_assistant_message");
            e.agent_id = s("agent_id");
            e.agent_type = s("agent_type");
        }
    }
    // No folder in the payload: the hook runs in the agent's working folder,
    // which is the next best guess. A guess never replaces a folder the
    // session already has.
    if e.cwd.is_empty() && !pwd.is_empty() {
        e.cwd = pwd.to_string();
        e.cwd_guessed = true;
    }
    // Session ids are only unique per agent.
    if !e.session_id.is_empty() && agent != "claude" {
        e.session_id = format!("{agent}:{}", e.session_id);
    }
}

fn or(text: String, default: &str) -> String {
    if text.is_empty() {
        default.to_string()
    } else {
        text
    }
}

// ----------------------------------------------------------------- writing

/// Keeps the person's file as it was before this app first changed it, as
/// `<file>.aevaleron.bak`. Written once: a later change never replaces it.
pub fn backup_once(file: &Path, old: &str) -> std::io::Result<()> {
    let mut bak = file.as_os_str().to_owned();
    bak.push(".aevaleron.bak");
    let bak = PathBuf::from(bak);
    if bak.exists() {
        return Ok(());
    }
    // Whole or not at all: a backup cut short by a crash would be taken
    // for a good one ever after.
    whole(&bak, old)
}

/// What a takeover changed outside the app's own folder, so "Undo replace"
/// can put it back (`takeover`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// The file that was written or deleted.
    pub file: PathBuf,
    /// The copy of it made right before.
    pub backup: PathBuf,
    /// `fingerprint` of what was written; None when the file was deleted.
    pub after: Option<u64>,
}

/// The backups one takeover makes: each file as it was the moment before
/// the takeover first touched it, under a name that carries the time, so
/// an old `.aevaleron.bak` never passes for the current state.
#[derive(Debug, Default)]
pub struct Backups {
    /// "20261225-101112".
    pub stamp: String,
    pub made: Vec<Change>,
}

impl Backups {
    pub fn at(stamp: &str) -> Backups {
        Backups {
            stamp: stamp.to_string(),
            made: Vec::new(),
        }
    }

    /// Copies `old`, the text of `file` as it is now, beside it, and notes
    /// what the file is about to become (`after`; None when it is deleted).
    /// A file this takeover already backed up keeps that first copy.
    pub fn keep(&mut self, file: &Path, old: &str, after: Option<&str>) -> std::io::Result<()> {
        let after = after.map(fingerprint);
        if let Some(had) = self.made.iter_mut().find(|c| c.file == file) {
            had.after = after;
            return Ok(());
        }
        let mut n = 1;
        let backup = loop {
            let mut name = file.as_os_str().to_owned();
            let again = if n > 1 {
                format!("-{n}")
            } else {
                String::new()
            };
            name.push(format!(".aevaleron-takeover-{}{again}.bak", self.stamp));
            let path = PathBuf::from(name);
            if !path.exists() {
                break path;
            }
            n += 1;
        };
        whole(&backup, old)?;
        self.made.push(Change {
            file: file.to_path_buf(),
            backup,
            after,
        });
        Ok(())
    }
}

/// A short number that tells one text from another (FNV-1a), the same in
/// every build, so a file changed since a takeover is not overwritten by
/// its undo.
pub fn fingerprint(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// One writer at a time for the agents' files: the ten-minute check, a
/// change in Settings and a takeover can all come at once.
static WRITING: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// A name beside `file` no other write uses.
fn temp_beside(file: &Path) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut name = file.as_os_str().to_owned();
    name.push(format!(".aevaleron.{}.{n}.tmp", std::process::id()));
    PathBuf::from(name)
}

/// Writes `text` to a new file at `path` and has Windows put it on the
/// disk before returning.
fn synced(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()
}

/// Makes `path` hold `text`, whole or not at all: written under another
/// name first, then moved into place.
fn whole(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = temp_beside(path);
    synced(&tmp, text)
        .and_then(|()| swap_in(&tmp, path))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
}

#[link(name = "kernel32")]
extern "system" {
    fn ReplaceFileW(
        replaced: *const u16,
        replacement: *const u16,
        backup: *const u16,
        flags: u32,
        exclude: *const std::ffi::c_void,
        reserved: *const std::ffi::c_void,
    ) -> i32;
}

const REPLACEFILE_IGNORE_MERGE_ERRORS: u32 = 2;

/// Moves `tmp` over `file`. A file that is already there keeps its
/// permissions and attributes (`ReplaceFileW` carries them over); where
/// that is refused, and for a new file, it is a plain move.
fn swap_in(tmp: &Path, file: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    if file.exists() {
        let wide = |p: &Path| -> Vec<u16> { p.as_os_str().encode_wide().chain(Some(0)).collect() };
        let (to, from) = (wide(file), wide(tmp));
        // SAFETY: two NUL-terminated paths that outlive the call; the
        // other arguments are "none".
        let done = unsafe {
            ReplaceFileW(
                to.as_ptr(),
                from.as_ptr(),
                std::ptr::null(),
                REPLACEFILE_IGNORE_MERGE_ERRORS,
                std::ptr::null(),
                std::ptr::null(),
            )
        };
        if done != 0 {
            return Ok(());
        }
    }
    std::fs::rename(tmp, file)
}

/// Writes `text` over `file` in one step, so a crash or a power cut never
/// leaves half a settings file: the text goes to a file of its own beside
/// it, is put on the disk, and is then moved into place. A symlink (dotfile
/// managers keep these files that way) stays a symlink: the file it points
/// at is the one replaced. Hard links to the file are not kept.
pub fn write_file(file: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let link = std::fs::symlink_metadata(file).is_ok_and(|m| m.file_type().is_symlink());
    if link {
        return match std::fs::canonicalize(file) {
            Ok(target) => whole(&target, text),
            // A link to nothing: written through, which makes its file.
            Err(_) => std::fs::write(file, text),
        };
    }
    whole(file, text)
}

/// Whether Aevalsistant's hooks for `a` are in place under `home`.
pub fn aevalsistant_in(a: &AgentSpec, home: &Path) -> bool {
    let read = |file: &str| std::fs::read_to_string(home.join(file)).ok();
    match their_file(a) {
        Some(file) => read(&file).is_some_and(|t| is_their_file(&t)),
        None => read(a.file).is_some_and(|t| holds_aevalsistants(a, &t)),
    }
}

/// Brings one agent's hooks under `home` in line: ours run `command`, or
/// are taken out (`None`), and with `theirs` Aevalsistant's leave in the
/// same write. True when a file changed. An agent whose config folder does
/// not exist is not installed, and nothing is made for it.
pub fn set_in(
    a: &AgentSpec,
    home: &Path,
    command: Option<&str>,
    theirs: bool,
) -> Result<bool, String> {
    set_in_keeping(a, home, command, theirs, None)
}

/// As `set_in`, for a takeover: every file is copied into `backups` the
/// moment before it is changed or deleted.
pub fn set_in_keeping(
    a: &AgentSpec,
    home: &Path,
    command: Option<&str>,
    theirs: bool,
    mut backups: Option<&mut Backups>,
) -> Result<bool, String> {
    if !home.join(a.dir).is_dir() {
        return Ok(false);
    }
    let _one = WRITING.lock();
    let failed = |e: std::io::Error| format!("{} could not be changed ({e}).", shown(a));
    let mut changed = false;
    // The hooks file this app wrote for the agent while it was AevalBuddy.
    // Only that one: a file someone else keeps under the name stays.
    if let Some(old) = old_file(a) {
        let old = home.join(old);
        if std::fs::read_to_string(&old).is_ok_and(|t| is_old_file(&t)) {
            changed |= std::fs::remove_file(&old).is_ok();
        }
    }
    if let (true, Some(file)) = (theirs, their_file(a)) {
        let file = home.join(file);
        if let Some(text) = std::fs::read_to_string(&file)
            .ok()
            .filter(|t| is_their_file(t))
        {
            if let Some(backups) = backups.as_deref_mut() {
                backups.keep(&file, &text, None).map_err(failed)?;
            }
            std::fs::remove_file(&file).map_err(failed)?;
            changed = true;
        }
    }
    let file = home.join(a.file);
    let text = match std::fs::read_to_string(&file) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("{} could not be read ({e}).", shown(a))),
    };
    let (next, edited) = edit(a, text.as_deref(), command, theirs)?;
    if !edited {
        return Ok(changed);
    }
    match next {
        Some(new) => {
            // The person's file, as it was before this app first touched it.
            if let (Some(old), true) = (&text, a.layout != Layout::Own) {
                if let Some(backups) = backups {
                    backups.keep(&file, old, Some(&new)).map_err(failed)?;
                }
                backup_once(&file, old).map_err(failed)?;
            }
            write_file(&file, &new).map_err(failed)?;
        }
        None => std::fs::remove_file(&file).map_err(failed)?,
    }
    Ok(true)
}

/// OpenCode loads plugins from `~/.config/opencode/plugins`. This one
/// forwards session state changes to the same `--hook` entry point the other
/// agents use.
fn opencode_plugin(command: &str) -> String {
    let exe = match command.rfind(" --hook") {
        Some(cut) if cut > 0 => &command[..cut],
        _ => command,
    };
    let exe = serde_json::to_string(exe.trim_matches('"')).unwrap_or_default();
    OPENCODE_PLUGIN.replace("__EXE__", &exe)
}

const OPENCODE_PLUGIN: &str = r#"// Aevaleron: tells the app when an OpenCode session starts and stops working.
// Written by Aevaleron; removed by turning off "Connect coding agents" in its Settings.
const EXE = __EXE__;

export const Aevaleron = async ({ directory }) => {
  const send = (event, session, message) => {
    try {
      const body = JSON.stringify({ event, session: session || "", cwd: directory || "", message: message || "" });
      Bun.spawn([EXE, "--hook", "opencode"], { stdin: new Blob([body]), stdout: "ignore", stderr: "ignore" });
    } catch (e) {
      // Aevaleron is not installed or not reachable; OpenCode carries on.
    }
  };
  // session.status and the older session.idle both report a finish, so a finish is sent only
  // for a session that was busy, and only once.
  const busy = {};
  return {
    event: async ({ event }) => {
      const p = event.properties || {};
      const id = p.sessionID || (p.info && p.info.id) || "";
      const status = event.type === "session.status" && p.status ? p.status.type : "";
      if (status === "busy") { if (!busy[id]) { busy[id] = true; send("busy", id); } }
      else if (status === "idle" || event.type === "session.idle") { if (busy[id]) { busy[id] = false; send("idle", id); } }
      else if (event.type === "session.error") { busy[id] = false; send("error", id); }
      else if (event.type === "permission.asked") {
        const what = (p.permission || "") + (p.patterns && p.patterns.length ? ": " + p.patterns.join(", ") : "");
        send("permission", id, what ? "OpenCode wants to use " + what : "");
      }
    },
  };
};
"#;

#[cfg(test)]
mod tests {
    use super::*;

    const CMD: &str = "C:/Users/me/AppData/Local/Aevaleron/Aevaleron.exe --hook";

    fn applied(a: &AgentSpec, text: Option<&str>, cmd: Option<&str>) -> (Option<String>, bool) {
        apply(a, text, cmd).unwrap()
    }

    #[test]
    fn hooks_go_in_once_and_come_out_clean() {
        let claude = get("claude");
        let theirs = r#"{
  "model": "opus",
  "hooks": {
    "Stop": [
      { "hooks": [ { "type": "command", "command": "say done" } ] }
    ]
  }
}"#;
        let (text, changed) = applied(claude, Some(theirs), Some(CMD));
        let text = text.unwrap();
        assert!(changed);
        assert!(is_installed(claude, Some(&text), CMD));
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["model"], "opus");
        assert_eq!(v["hooks"]["Stop"].as_array().unwrap().len(), 2);
        assert_eq!(v["hooks"]["Stop"][0]["hooks"][0]["command"], "say done");
        assert_eq!(v["hooks"]["Stop"][1]["hooks"][0]["async"], true);
        assert!(v["hooks"]["SessionEnd"][0]["hooks"][0]
            .get("async")
            .is_none());
        // A second sync changes nothing.
        let (again, changed) = applied(claude, Some(&text), Some(CMD));
        assert!(!changed);
        assert_eq!(again.unwrap(), text);
        // Removal leaves what was there before, and nothing of ours.
        let (clean, changed) = applied(claude, Some(&text), None);
        let clean = clean.unwrap();
        assert!(changed);
        assert!(!clean.to_lowercase().contains("aevaleron"));
        let v: Value = serde_json::from_str(&clean).unwrap();
        assert_eq!(v["hooks"]["Stop"].as_array().unwrap().len(), 1);
        assert!(v["hooks"].get("UserPromptSubmit").is_none());
        assert!(!is_installed(claude, Some(&clean), CMD));
    }

    #[test]
    fn another_apps_hooks_are_left_alone() {
        let claude = get("claude");
        let other = "C:/Users/me/AppData/Local/Aevalsistant/Aevalsistant.exe --hook";
        let theirs = json!({ "hooks": { "Stop": [ { "hooks": [
            { "type": "command", "command": other } ] } ] } });
        let (text, _) = applied(claude, Some(&theirs.to_string()), Some(CMD));
        let (clean, _) = applied(claude, text.as_deref(), None);
        let v: Value = serde_json::from_str(&clean.unwrap()).unwrap();
        assert_eq!(v["hooks"]["Stop"][0]["hooks"][0]["command"], other);
        assert!(!is_ours(other));
        assert!(is_ours(CMD));
    }

    #[test]
    fn hooks_from_before_the_rename_are_replaced() {
        let claude = get("claude");
        let old = "C:/Users/me/AppData/Local/AevalBuddy/AevalBuddy.exe --hook claude Stop";
        assert!(is_ours(old));
        let before = json!({ "hooks": { "Stop": [ { "hooks": [
            { "type": "command", "command": old } ] } ] } });
        let (text, changed) = applied(claude, Some(&before.to_string()), Some(CMD));
        let text = text.unwrap();
        assert!(changed);
        assert!(!text.contains("AevalBuddy"));
        assert!(is_installed(claude, Some(&text), CMD));
        let file = old_file(get("copilot"));
        assert_eq!(file.as_deref(), Some(".copilot\\hooks\\aevalbuddy.json"));
        assert_eq!(old_file(claude), None);
    }

    #[test]
    fn empty_and_broken_files() {
        let claude = get("claude");
        let (text, changed) = applied(claude, None, Some(CMD));
        assert!(changed && is_installed(claude, text.as_deref(), CMD));
        // Removing from nothing writes nothing new.
        let (_, changed) = applied(claude, Some("  "), None);
        assert!(!changed);
        // With only ours in it, removal empties the file's hooks.
        let (clean, _) = applied(claude, text.as_deref(), None);
        assert_eq!(clean.unwrap(), "{}\n");
        assert!(apply(claude, Some("[1]"), Some(CMD)).is_err());
        assert!(apply(claude, Some("{ nope"), Some(CMD)).is_err());
        assert!(apply(claude, Some(r#"{"hooks": 3}"#), Some(CMD)).is_err());
    }

    #[test]
    fn flat_and_owned_layouts() {
        let cursor = get("cursor");
        let cmd = command_for(cursor, CMD);
        assert!(cmd.ends_with("--hook cursor"));
        let (text, _) = applied(cursor, Some("{}"), Some(&cmd));
        let text = text.unwrap();
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["version"], 1);
        assert_eq!(v["hooks"]["stop"][0]["command"], cmd.as_str());
        assert!(is_installed(cursor, Some(&text), &cmd));
        let (clean, _) = applied(cursor, Some(&text), None);
        assert!(!clean.unwrap().contains("--hook"));

        let copilot = get("copilot");
        let cmd = command_for(copilot, CMD);
        let (file, changed) = applied(copilot, None, Some(&cmd));
        let file = file.unwrap();
        assert!(changed && is_installed(copilot, Some(&file), &cmd));
        let v: Value = serde_json::from_str(&file).unwrap();
        let stop = &v["hooks"]["agentStop"][0];
        assert!(stop["command"]
            .as_str()
            .unwrap()
            .ends_with("--hook copilot agentStop"));
        assert!(!applied(copilot, Some(&file), Some(&cmd)).1);
        assert_eq!(applied(copilot, Some(&file), None), (None, true));

        let opencode = get("opencode");
        let (plugin, _) = applied(opencode, None, Some(&command_for(opencode, CMD)));
        let plugin = plugin.unwrap();
        assert!(
            plugin.contains(r#"const EXE = "C:/Users/me/AppData/Local/Aevaleron/Aevaleron.exe";"#)
        );
        assert!(!plugin.contains("__EXE__"));
    }

    #[test]
    fn hook_paths_survive_every_shell() {
        let none = |_: &str| None;
        let plain = hook_path(
            "C:\\Users\\me\\AppData\\Local\\Aevaleron\\Aevaleron.exe",
            none,
        );
        assert_eq!(plain, "C:/Users/me/AppData/Local/Aevaleron/Aevaleron.exe");
        let spaced = "C:\\Users\\Ada Lovelace\\AppData\\Local\\Aevaleron\\Aevaleron.exe";
        let short = |upto: &str| {
            upto.ends_with("Lovelace")
                .then(|| "C:\\Users\\ADALOV~1".to_string())
        };
        let fixed = hook_path(spaced, short);
        assert_eq!(
            fixed,
            "C:/Users/ADALOV~1/AppData/Local/Aevaleron/Aevaleron.exe"
        );
        // Short names off: quoted.
        let quoted = hook_path(spaced, none);
        assert!(quoted.starts_with('"') && quoted.ends_with('"'));
        assert_eq!(powershell(&quoted), format!("& {quoted}"));
    }

    fn norm(agent: &str, event: &str, raw: Value) -> HookEvent {
        let mut e = HookEvent {
            name: event.into(),
            ..HookEvent::default()
        };
        normalize(agent, &raw, &mut e, "C:\\pwd");
        e
    }

    #[test]
    fn every_agent_maps_onto_the_same_events() {
        let e = norm(
            "codex",
            "",
            json!({ "hook_event_name": "PermissionRequest",
            "session_id": "1", "tool_name": "shell" }),
        );
        assert_eq!(
            (e.name.as_str(), e.session_id.as_str()),
            ("Notification", "codex:1")
        );
        assert_eq!(e.message, "Codex wants to use shell");
        assert!(e.cwd_guessed && e.cwd == "C:\\pwd");

        let e = norm(
            "gemini",
            "",
            json!({ "hook_event_name": "AfterAgent",
            "session_id": "g", "cwd": "C:\\site", "prompt_response": "done" }),
        );
        assert_eq!(
            (e.name.as_str(), e.last_assistant.as_str()),
            ("Stop", "done")
        );
        assert!(!e.cwd_guessed);
        let e = norm(
            "gemini",
            "",
            json!({ "hook_event_name": "Notification",
            "session_id": "g", "notification_type": "Info" }),
        );
        assert_eq!(e.name, "");

        let e = norm(
            "copilot",
            "errorOccurred",
            json!({ "sessionId": "c", "recoverable": true }),
        );
        assert_eq!(e.name, "");
        let e = norm("copilot", "errorOccurred", json!({ "sessionId": "c" }));
        assert_eq!(e.name, "StopFailure");
        let e = norm("copilot", "agentStop", json!({ "sessionId": "c" }));
        assert_eq!(
            (e.name.as_str(), e.session_id.as_str()),
            ("Stop", "copilot:c")
        );

        let e = norm(
            "cursor",
            "",
            json!({ "hook_event_name": "stop", "status": "aborted",
            "conversation_id": "k", "workspace_roots": ["C:\\code\\app"] }),
        );
        assert_eq!(
            (e.name.as_str(), e.cwd.as_str()),
            ("Interrupt", "C:\\code\\app")
        );
        let e = norm(
            "cursor",
            "",
            json!({ "hook_event_name": "afterAgentResponse",
            "conversation_id": "k", "text": "hi" }),
        );
        assert_eq!(
            (e.name.as_str(), e.last_assistant.as_str()),
            ("AgentText", "hi")
        );

        let e = norm(
            "windsurf",
            "",
            json!({ "agent_action_name": "post_cascade_response",
            "trajectory_id": "w", "tool_info": { "response": "ok" } }),
        );
        assert_eq!((e.name.as_str(), e.last_assistant.as_str()), ("Stop", "ok"));

        let e = norm(
            "opencode",
            "",
            json!({ "event": "permission", "session": "o" }),
        );
        assert_eq!(e.message, "OpenCode is asking for permission.");

        let e = norm(
            "claude",
            "",
            json!({ "hook_event_name": "SubagentStart",
            "session_id": "s", "agent_id": "a1", "agent_type": "Explore" }),
        );
        assert_eq!(
            (e.session_id.as_str(), e.agent_type.as_str()),
            ("s", "Explore")
        );
    }

    #[test]
    fn places_name_the_agent_and_its_app() {
        assert_eq!(place("claude", "VS Code"), "VS Code");
        assert_eq!(place("codex", "Terminal"), "Codex \u{b7} Terminal");
        assert_eq!(place("cursor", "Cursor"), "Cursor");
        assert_eq!(place("gemini", ""), "Gemini CLI");
        assert_eq!(place("chat", "ChatGPT"), "ChatGPT");
        // Freebuff has no spec of its own; it is not Claude Code.
        assert_eq!(place("freebuff", "Freebuff"), "Freebuff");
        assert_eq!(name_of("freebuff"), "Freebuff");
        assert_eq!(name_of("chat"), "Chat apps");
        assert_eq!(name_of("codex"), "Codex");
        assert_eq!(shown(get("windsurf")), "~/.codeium/windsurf/hooks.json");
    }

    const THEIRS: &str = "C:/Users/me/AppData/Local/Aevalsistant/Aevalsistant.exe --hook";

    /// Claude Code's settings as they are on a PC that runs Aevalsistant:
    /// its hooks beside the person's own, one of them under an event this
    /// app has no hook for.
    fn claude_with_aevalsistant() -> String {
        json!({
            "model": "opus",
            "permissions": { "allow": ["Bash(git status)"] },
            "hooks": {
                "UserPromptSubmit": [
                    { "hooks": [ { "type": "command", "command": THEIRS, "timeout": 10, "async": true } ] }
                ],
                "Stop": [
                    { "hooks": [ { "type": "command", "command": "say done" } ] },
                    { "hooks": [ { "type": "command", "command": THEIRS, "timeout": 10, "async": true } ] }
                ],
                "PreToolUse": [
                    { "matcher": "Bash", "hooks": [
                        { "type": "command", "command": "python ~/.claude/check.py" },
                        { "type": "command", "command": THEIRS }
                    ] }
                ],
                "SessionStart": [
                    { "hooks": [ { "type": "command", "command": THEIRS } ] }
                ],
                "SessionEnd": [
                    { "hooks": [ { "type": "command", "command": THEIRS, "timeout": 10 } ] }
                ]
            }
        })
        .to_string()
    }

    #[test]
    fn taking_over_swaps_aevalsistants_hooks_for_ours_in_one_write() {
        let claude = get("claude");
        let before = claude_with_aevalsistant();
        assert!(holds_aevalsistants(claude, &before));
        assert!(is_aevalsistants(THEIRS) && !is_ours(THEIRS));
        assert!(!is_aevalsistants(CMD));
        // An ordinary sync leaves the other app's hooks where they are.
        let (kept, _) = applied(claude, Some(&before), Some(CMD));
        assert!(holds_aevalsistants(claude, &kept.unwrap()));

        let (text, changed) = take_over(claude, Some(&before), Some(CMD)).unwrap();
        let text = text.unwrap();
        assert!(changed);
        assert!(!text.to_lowercase().contains("aevalsistant"));
        assert!(!holds_aevalsistants(claude, &text));
        assert!(is_installed(claude, Some(&text), CMD));
        let v: Value = serde_json::from_str(&text).unwrap();
        // What was the person's own is all still there.
        assert_eq!(v["model"], "opus");
        assert_eq!(v["permissions"]["allow"][0], "Bash(git status)");
        assert_eq!(v["hooks"]["Stop"][0]["hooks"][0]["command"], "say done");
        assert_eq!(v["hooks"]["Stop"].as_array().unwrap().len(), 2);
        let tool = &v["hooks"]["PreToolUse"][0];
        assert_eq!(tool["matcher"], "Bash");
        assert_eq!(tool["hooks"].as_array().unwrap().len(), 1);
        assert_eq!(tool["hooks"][0]["command"], "python ~/.claude/check.py");
        // An event that held only Aevalsistant's hook goes with it.
        assert!(v["hooks"].get("SessionStart").is_none());
        // One entry of ours per event, not one beside a leftover.
        assert_eq!(v["hooks"]["UserPromptSubmit"].as_array().unwrap().len(), 1);
        assert_eq!(v["hooks"]["SessionEnd"][0]["hooks"][0]["command"], CMD);
        // Done twice, nothing more changes.
        let (again, changed) = take_over(claude, Some(&text), Some(CMD)).unwrap();
        assert!(!changed);
        assert_eq!(again.unwrap(), text);
    }

    #[test]
    fn taking_over_an_agent_that_is_switched_off_only_removes() {
        let cursor = get("cursor");
        let theirs = format!("{THEIRS} cursor");
        let before = json!({
            "version": 1,
            "hooks": {
                "beforeSubmitPrompt": [ { "command": theirs, "timeout": 10 } ],
                "stop": [
                    { "command": "node notify.js" },
                    { "command": theirs, "timeout": 10 }
                ]
            }
        })
        .to_string();
        assert!(holds_aevalsistants(cursor, &before));
        let (text, changed) = take_over(cursor, Some(&before), None).unwrap();
        let text = text.unwrap();
        assert!(changed && !text.contains("--hook"));
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["hooks"]["stop"][0]["command"], "node notify.js");
        assert!(v["hooks"].get("beforeSubmitPrompt").is_none());
        // Windsurf's entry names Aevalsistant in its PowerShell form too.
        let windsurf = get("windsurf");
        let quoted =
            "\"C:/Users/Ada Lovelace/AppData/Local/Aevalsistant/Aevalsistant.exe\" --hook windsurf";
        let before = json!({ "hooks": { "pre_user_prompt": [
            { "command": quoted, "powershell": format!("& {quoted}"), "show_output": false }
        ] } })
        .to_string();
        assert!(holds_aevalsistants(windsurf, &before));
        let cmd = command_for(windsurf, CMD);
        let (text, _) = take_over(windsurf, Some(&before), Some(&cmd)).unwrap();
        let text = text.unwrap();
        assert!(is_installed(windsurf, Some(&text), &cmd));
        assert!(!holds_aevalsistants(windsurf, &text));
        // Nothing of Aevalsistant's in a file: nothing found, and broken
        // JSON holds none that can be found.
        assert!(!holds_aevalsistants(windsurf, &text));
        assert!(!holds_aevalsistants(windsurf, "{ nope"));
        assert!(!holds_aevalsistants(windsurf, "{}"));
    }

    #[test]
    fn aevalsistants_own_files_are_told_from_someone_elses() {
        let copilot = get("copilot");
        let file = their_file(copilot);
        assert_eq!(file.as_deref(), Some(".copilot\\hooks\\aevalsistant.json"));
        let opencode = their_file(get("opencode"));
        assert_eq!(
            opencode.as_deref(),
            Some(".config\\opencode\\plugins\\aevalsistant.js")
        );
        assert_eq!(their_file(get("claude")), None);
        // What Aevalsistant writes there, and a file that only has the name.
        let theirs = own_content(copilot, &format!("{THEIRS} copilot"));
        assert!(is_their_file(&theirs));
        let plugin =
            "// Aevalsistant: tells the tray app...\nBun.spawn([EXE, \"--hook\", \"opencode\"]);";
        assert!(is_their_file(plugin));
        assert!(!is_their_file("{ \"hooks\": {} }"));
        // A whole-file agent's config never holds entries to pick out.
        assert!(!holds_aevalsistants(copilot, &theirs));
    }

    #[test]
    fn a_file_that_cannot_be_edited_is_named_the_way_people_write_it() {
        let why = apply(get("claude"), Some("{ nope"), Some(CMD)).unwrap_err();
        assert!(why.starts_with("~/.claude/settings.json is not plain JSON"));
        let why = apply(get("cursor"), Some("[1]"), Some(CMD)).unwrap_err();
        assert!(why.starts_with("~/.cursor/hooks.json is not a JSON object"));
        let why = take_over(get("codex"), Some(r#"{"hooks": 3}"#), None).unwrap_err();
        assert!(why.contains("~/.codex/hooks.json"));
    }

    #[test]
    fn a_file_is_backed_up_once_and_written_in_one_step() {
        let dir = std::env::temp_dir().join(format!("aeval-specs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("deep").join("settings.json");
        // The folder is made on the way; no temp file is left behind.
        write_file(&file, "one").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "one");
        backup_once(&file, "one").unwrap();
        write_file(&file, "two").unwrap();
        // The backup is the file before the first change, whatever follows.
        backup_once(&file, "two").unwrap();
        let bak = dir.join("deep").join("settings.json.aevaleron.bak");
        assert_eq!(std::fs::read_to_string(&bak).unwrap(), "one");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "two");
        let left: Vec<String> = std::fs::read_dir(dir.join("deep"))
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(left.is_empty(), "{left:?}");
        // A symlink stays one (where this PC lets a test make one).
        let real = dir.join("real.json");
        std::fs::write(&real, "a").unwrap();
        let link = dir.join("link.json");
        if std::os::windows::fs::symlink_file(&real, &link).is_ok() {
            write_file(&link, "b").unwrap();
            assert!(std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink());
            assert_eq!(std::fs::read_to_string(&real).unwrap(), "b");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hooks_are_set_under_a_home_folder_and_others_are_kept() {
        let home = std::env::temp_dir().join(format!("aeval-specs-home-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let read = |file: &str| std::fs::read_to_string(home.join(file)).unwrap();
        let (claude, copilot) = (get("claude"), get("copilot"));
        // No folder: the agent is not installed, and nothing is made for it.
        assert_eq!(set_in(claude, &home, Some(CMD), true), Ok(false));
        assert!(!home.join(".claude").exists());
        assert!(!aevalsistant_in(claude, &home));

        std::fs::create_dir_all(home.join(".claude")).unwrap();
        let before = claude_with_aevalsistant();
        std::fs::write(home.join(claude.file), &before).unwrap();
        assert!(aevalsistant_in(claude, &home));
        // An ordinary sync adds ours and leaves Aevalsistant's.
        assert_eq!(set_in(claude, &home, Some(CMD), false), Ok(true));
        assert!(aevalsistant_in(claude, &home));
        // Taking over removes them, in the file the person keeps.
        assert_eq!(set_in(claude, &home, Some(CMD), true), Ok(true));
        let text = read(claude.file);
        assert!(!aevalsistant_in(claude, &home));
        assert!(is_installed(claude, Some(&text), CMD));
        assert!(text.contains("say done") && text.contains("check.py"));
        // The backup is the file before this app first changed it.
        assert_eq!(read(".claude/settings.json.aevaleron.bak"), before);
        // Nothing left to do: nothing is written.
        assert_eq!(set_in(claude, &home, Some(CMD), true), Ok(false));
        // Taken out again, the person's own hooks are what is left.
        assert_eq!(set_in(claude, &home, None, false), Ok(true));
        let text = read(claude.file);
        assert!(!text.contains("--hook") && text.contains("say done"));
        assert_eq!(set_in(claude, &home, None, false), Ok(false));
        // A file that is not JSON is left as it is, and named.
        std::fs::write(home.join(claude.file), "{ nope").unwrap();
        let why = set_in(claude, &home, Some(CMD), true).unwrap_err();
        assert!(why.starts_with("~/.claude/settings.json is not plain JSON"));
        assert_eq!(read(claude.file), "{ nope");

        // An agent whose hooks are a file of their own: Aevalsistant's file
        // goes, ours comes, and a file someone else keeps there stays.
        let hooks = home.join(".copilot").join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        let theirs = own_content(copilot, &command_for(copilot, THEIRS));
        std::fs::write(hooks.join("aevalsistant.json"), &theirs).unwrap();
        std::fs::write(hooks.join("mine.json"), "{}").unwrap();
        assert!(aevalsistant_in(copilot, &home));
        let cmd = command_for(copilot, CMD);
        assert_eq!(set_in(copilot, &home, Some(&cmd), true), Ok(true));
        assert!(!hooks.join("aevalsistant.json").exists());
        assert!(hooks.join("mine.json").exists());
        assert!(is_installed(copilot, Some(&read(copilot.file)), &cmd));
        // A whole file is ours to replace: no backup of it is kept.
        assert!(!hooks.join("aevaleron.json.aevaleron.bak").exists());
        // A file under Aevalsistant's name that is not its own is kept.
        std::fs::write(hooks.join("aevalsistant.json"), "{ \"mine\": true }").unwrap();
        assert!(!aevalsistant_in(copilot, &home));
        assert_eq!(set_in(copilot, &home, None, true), Ok(true));
        assert!(hooks.join("aevalsistant.json").exists());
        assert!(!home.join(copilot.file).exists());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn only_the_apps_own_exe_makes_a_hook_ours() {
        // A person's own hook, run from a folder that happens to carry the
        // name, is theirs: it is neither ours nor Aevalsistant's.
        for own in [
            "node C:/Users/x/Development/aevalbuddy/tools/x.js --hook-mode",
            "node C:/Users/x/Development/aevalbuddy/tools/x.js --hook",
            "python C:/code/aevaleron/notify.py --hook claude",
            "C:/tools/aevalsistant/run.cmd --hook",
            "C:/Apps/Aevaleron/Aevaleron.exe --hooked",
            "C:/Apps/Aevaleron/Aevaleron.exe --status",
            "echo aevaleron --hook",
        ] {
            assert!(!is_ours(own) && !is_aevalsistants(own), "{own}");
        }
        // The app's own, in every form it writes them.
        for ours in [
            CMD,
            "C:/Users/me/AppData/Local/Aevaleron/Aevaleron.exe --hook codex",
            "C:/Users/me/AppData/Local/Aevaleron/Aevaleron.exe --hook copilot agentStop",
            "\"C:/Users/Ada Lovelace/AppData/Local/Aevaleron/Aevaleron.exe\" --hook",
            "& \"C:/Users/Ada Lovelace/AppData/Local/Aevaleron/Aevaleron.exe\" --hook windsurf",
            "C:\\Users\\me\\AppData\\Local\\AevalBuddy\\AevalBuddy.exe --hook",
            // A development build, and a copy someone renamed.
            "C:/ct/native/debug/aevaleron.exe --hook",
            "D:/portable/Aevaleron-2.1.exe --hook cursor",
        ] {
            assert!(is_ours(ours) && !is_aevalsistants(ours), "{ours}");
        }
        assert!(
            is_aevalsistants("C:/x/Aevalsistant.exe --hook")
                && !is_ours("C:/x/Aevalsistant.exe --hook")
        );
        // Their hook stays through a sync and a removal.
        let claude = get("claude");
        let own = "node C:/Users/x/Development/aevalbuddy/tools/x.js --hook-mode";
        let before = json!({ "hooks": { "Stop": [ { "hooks": [ { "type": "command", "command": own } ] } ] } }).to_string();
        let (with, _) = applied(claude, Some(&before), Some(CMD));
        let (without, _) = applied(claude, with.as_deref(), None);
        let v: Value = serde_json::from_str(&without.unwrap()).unwrap();
        assert_eq!(v["hooks"]["Stop"][0]["hooks"][0]["command"], own);
    }

    #[test]
    fn a_file_under_the_old_name_goes_only_when_it_is_the_apps_own() {
        let home = std::env::temp_dir().join(format!("aeval-specs-old-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let copilot = get("copilot");
        let hooks = home.join(".copilot").join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        let old = hooks.join("aevalbuddy.json");
        // Someone else's file under that name: kept.
        std::fs::write(&old, "{ \"mine\": true }").unwrap();
        let cmd = command_for(copilot, CMD);
        assert_eq!(set_in(copilot, &home, Some(&cmd), false), Ok(true));
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "{ \"mine\": true }");
        // The one this app wrote as AevalBuddy: gone.
        let was = own_content(
            copilot,
            "C:/Users/me/AppData/Local/AevalBuddy/AevalBuddy.exe --hook copilot",
        );
        assert!(is_old_file(&was) && !is_old_file("{ \"mine\": true }"));
        std::fs::write(&old, was).unwrap();
        assert_eq!(set_in(copilot, &home, Some(&cmd), false), Ok(true));
        assert!(!old.exists());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_file_with_unusual_numbers_comes_back_byte_for_byte() {
        let claude = get("claude");
        // Numbers a printer would write differently: too long for 64
        // bits, in exponent form, with a trailing zero, minus zero. Each
        // used to make the app refuse the file.
        let odd = "{\n  \"big\": 123456789012345678901234567890,\n  \"exp\": 1e3,\n  \"list\": [1, 2.50, -0, 1E+2],\n  \"tiny\": 0.1234567890123456789012345,\n  \"max\": 18446744073709551615,\n  \"min\": -9223372036854775808,\n  \"s\": \"1e3 and 007 and \\\"2.50\\\"\",\n  \"path\": \"C:\\\\x\\\\1e3\"\n}\n";
        let (with, changed) = applied(claude, Some(odd), Some(CMD));
        let with = with.unwrap();
        assert!(changed && is_installed(claude, Some(&with), CMD));
        // Every byte of the person's own part is still there, in place.
        assert!(with.starts_with(&odd[..odd.len() - 3]), "{with}");
        // Run again: nothing to do, and the text is the same text.
        assert_eq!(
            applied(claude, Some(&with), Some(CMD)),
            (Some(with.clone()), false)
        );
        // Taken out again: the file as it was, to the byte.
        let (back, changed) = applied(claude, Some(&with), None);
        assert!(changed);
        assert_eq!(back.as_deref(), Some(odd));
        // The same with the person's own hook beside ours, on one line,
        // with a timeout written 1.50, in a file that ends without a line
        // end and uses Windows line ends and tabs.
        let own = "{\r\n\t\"hooks\": {\r\n\t\t\"Stop\": [ { \"hooks\": [ { \"type\": \"command\", \"command\": \"say done\", \"timeout\": 1.50 } ] } ]\r\n\t},\r\n\t\"budget\": 2.50e1\r\n}";
        let (with, _) = applied(claude, Some(own), Some(CMD));
        let with = with.unwrap();
        assert!(with.contains("\"Stop\": [ { \"hooks\": [ { \"type\": \"command\", \"command\": \"say done\", \"timeout\": 1.50 } ] },"));
        assert!(
            with.ends_with("\r\n\t},\r\n\t\"budget\": 2.50e1\r\n}"),
            "{with}"
        );
        assert!(
            !with.replace("\r\n", "").contains('\n'),
            "no bare line ends"
        );
        let v: Value = serde_json::from_str(&with).unwrap();
        assert_eq!(v["hooks"]["Stop"].as_array().unwrap().len(), 2);
        let (back, _) = applied(claude, Some(&with), None);
        assert_eq!(back.as_deref(), Some(own));
        // A takeover goes the same way: Aevalsistant's entry leaves, ours
        // arrives, and nothing else moves.
        let theirs = "C:/Users/me/AppData/Local/Aevalsistant/Aevalsistant.exe --hook claude";
        let both = format!("{{\n  \"n\": 1e3,\n  \"hooks\": {{\n    \"Stop\": [\n      {{ \"hooks\": [ {{ \"type\": \"command\", \"command\": \"say done\", \"timeout\": 1.50 }} ] }},\n      {{ \"hooks\": [ {{ \"type\": \"command\", \"command\": \"{theirs}\" }} ] }}\n    ]\n  }}\n}}\n");
        let (taken, changed) = take_over(claude, Some(&both), Some(CMD)).unwrap();
        let taken = taken.unwrap();
        assert!(changed && !taken.contains("Aevalsistant"));
        assert!(taken.starts_with("{\n  \"n\": 1e3,\n  \"hooks\": {\n    \"Stop\": [\n      { \"hooks\": [ { \"type\": \"command\", \"command\": \"say done\", \"timeout\": 1.50 } ] },\n"), "{taken}");
    }

    #[test]
    fn a_byte_order_mark_stays_and_the_file_is_still_read() {
        let claude = get("claude");
        let marked = "\u{feff}{\n  \"model\": \"opus\"\n}\n";
        let (with, changed) = applied(claude, Some(marked), Some(CMD));
        let with = with.unwrap();
        assert!(changed && with.starts_with("\u{feff}{\n  \"model\": \"opus\",\n  \"hooks\": {"));
        assert!(is_installed(claude, Some(&with), CMD));
        let (back, _) = applied(claude, Some(&with), None);
        assert_eq!(back.as_deref(), Some(marked));
    }

    #[test]
    fn a_key_named_twice_is_kept_unless_it_is_the_one_to_change() {
        let claude = get("claude");
        // Named twice somewhere the edit does not reach: both stay, as
        // written, and come back to the byte.
        let twice = "{ \"model\": \"a\", \"model\": \"b\" }";
        let (with, _) = applied(claude, Some(twice), Some(CMD));
        let with = with.unwrap();
        assert!(
            with.starts_with("{ \"model\": \"a\", \"model\": \"b\", \"hooks\":"),
            "{with}"
        );
        let (back, _) = applied(claude, Some(&with), None);
        assert_eq!(back.as_deref(), Some(twice));
        // "hooks" itself named twice: which one to add to cannot be
        // known, and the file is left as it is.
        let hooks = "{ \"hooks\": {}, \"hooks\": { \"Stop\": [] } }";
        let why = apply(claude, Some(hooks), Some(CMD)).unwrap_err();
        assert_eq!(why, "~/.claude/settings.json has the key \"hooks\" twice in one place, which Aevaleron cannot write back exactly, so it was left as it is.");
        // The same key in two different objects is not twice in one.
        let apart = "{ \"a\": { \"x\": 1 }, \"b\": { \"x\": 2 } }";
        assert!(apply(claude, Some(apart), Some(CMD)).is_ok());
    }

    #[test]
    fn the_file_keeps_its_indentation_and_line_ends() {
        let claude = get("claude");
        // Four spaces.
        let four = "{\n    \"model\": \"opus\",\n    \"env\": {\n        \"A\": \"1\"\n    }\n}\n";
        let (with, _) = applied(claude, Some(four), Some(CMD));
        let with = with.unwrap();
        assert!(with.starts_with("{\n    \"model\": \"opus\",\n    \"env\": {\n        \"A\": \"1\"\n    },\n    \"hooks\": {\n        \""));
        // Taken out again, it is byte for byte what it was.
        let (back, _) = applied(claude, Some(&with), None);
        assert_eq!(back.unwrap(), four);
        // Tabs, and Windows line ends.
        let tabs = "{\r\n\t\"model\": \"opus\"\r\n}\r\n";
        let (with, _) = applied(claude, Some(tabs), Some(CMD));
        let with = with.unwrap();
        assert!(with.starts_with("{\r\n\t\"model\": \"opus\",\r\n\t\"hooks\": {\r\n\t\t\""));
        assert!(
            !with.replace("\r\n", "").contains('\n'),
            "no bare line ends"
        );
        let (back, _) = applied(claude, Some(&with), None);
        assert_eq!(back.unwrap(), tabs);
        // One line stays one line, with what was there untouched, and is
        // the same line again once the hooks are taken out. (It used to be
        // spread over lines for good.)
        let one = "{\"model\":\"opus\"}";
        let (with, _) = applied(claude, Some(one), Some(CMD));
        let with = with.unwrap();
        assert!(
            with.starts_with("{\"model\":\"opus\",\"hooks\":{"),
            "{with}"
        );
        assert!(!with.contains('\n'));
        let (back, _) = applied(claude, Some(&with), None);
        assert_eq!(back.unwrap(), one);
        // Nothing to go by (no file yet): two spaces.
        let (new, _) = applied(claude, None, Some(CMD));
        assert!(new.unwrap().starts_with("{\n  \"hooks\": {\n    \""));
    }

    #[test]
    fn a_takeover_copy_is_whole_and_carries_its_time() {
        let dir = std::env::temp_dir().join(format!("aeval-specs-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings.json");
        std::fs::write(&file, "now").unwrap();
        let mut backups = Backups::at("20261225-101112");
        backups.keep(&file, "now", Some("next")).unwrap();
        // A second change to the same file in one takeover keeps the first
        // copy, and notes what the file holds in the end.
        backups.keep(&file, "next", Some("last")).unwrap();
        assert_eq!(backups.made.len(), 1);
        let kept = &backups.made[0];
        assert_eq!(
            kept.backup,
            dir.join("settings.json.aevaleron-takeover-20261225-101112.bak")
        );
        assert_eq!(std::fs::read_to_string(&kept.backup).unwrap(), "now");
        assert_eq!(kept.after, Some(fingerprint("last")));
        // Another takeover in the same second does not write over it.
        let mut again = Backups::at("20261225-101112");
        again.keep(&file, "later", None).unwrap();
        assert_eq!(
            again.made[0].backup,
            dir.join("settings.json.aevaleron-takeover-20261225-101112-2.bak")
        );
        assert_eq!(again.made[0].after, None);
        assert_eq!(std::fs::read_to_string(&kept.backup).unwrap(), "now");
        // The same in every build.
        assert_eq!(fingerprint(""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fingerprint("a"), 0xaf63_dc4c_8601_ec8c);
        assert_ne!(fingerprint("ab"), fingerprint("ba"));
        // No temp file is left beside them.
        let left: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(left.is_empty(), "{left:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
