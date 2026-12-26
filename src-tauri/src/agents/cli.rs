//! The commands an agent, or a person, runs from a shell:
//! `Aevaleron.exe --awake 2h "render"`, `--sleep`, `--notify "Done" "details"`
//! and the rest. This is the client: it works out where it was run from,
//! asks the running app over the command pipe, prints the app's answer and
//! exits. It runs before anything else in the app starts and opens no
//! window. Port of Aevalsistant's AgentClient.
//!
//! Exit codes: 0 done, 1 refused or not shown, 2 for a command that makes
//! no sense or an app that is not running.

use std::io::Write;

use super::cmd::{self, Request};
use super::native;
use super::sessions::project_of;

/// The first word of a command call.
pub const COMMANDS: [&str; 6] = [
    "--awake",
    "--sleep",
    "--restart",
    "--shutdown",
    "--notify",
    "--status",
];

pub const USAGE: &str = "Usage: Aevaleron.exe <command> [--agent <id>]
  --awake <30m|2h|1h30m|on> [reason]   keep the computer awake after your turn ends
  --awake off                          release that hold
  --sleep | --restart | --shutdown     only when the user asks; refused while anything is busy
  --notify <title> [detail] [--needs-you]   show a card
  --status                             what Aevaleron is doing
";

/// "2h", "1h30m", "30m", or bare minutes ("45"): the minutes, from one to
/// a day's worth. "on" is 0, until released. None when it is none of these.
pub fn parse_minutes(text: &str) -> Option<u32> {
    let s = text.trim().to_lowercase();
    if s == "on" {
        return Some(0);
    }
    let digits = |part: &str| -> Option<u64> {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    };
    let total = if let Some(minutes) = digits(&s) {
        minutes
    } else {
        // Hours, minutes, or both, in that order.
        let (hours, rest) = match s.split_once('h') {
            Some((h, rest)) => (digits(h)?, rest),
            None => (0, s.as_str()),
        };
        let minutes = match rest.strip_suffix('m') {
            Some(m) => digits(m)?,
            None if rest.is_empty() && s.contains('h') => 0,
            None => return None,
        };
        hours.checked_mul(60)?.checked_add(minutes)?
    };
    (1..=u64::from(cmd::MAX_MINUTES))
        .contains(&total)
        .then_some(total as u32)
}

/// Whether the arguments after the exe are a command call, so the app
/// itself does not start. `--agent` and `--needs-you` only mean something
/// with a command, so they count: a slip gets the usage text, not an app
/// window.
pub fn is_call(args: &[String]) -> bool {
    args.first().is_some_and(|first| {
        COMMANDS.contains(&first.as_str()) || first == "--agent" || first == "--needs-you"
    })
}

/// The arguments after the exe as a request. None when they do not make a
/// command. `--agent <id>` and `--needs-you` may stand anywhere.
pub fn parse(args: &[String]) -> Option<Request> {
    let mut r = Request {
        cmd: "agent".to_string(),
        agent: "claude".to_string(),
        ..Request::default()
    };
    let mut rest: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--needs-you" => r.needs_you = true,
            "--agent" if i + 1 < args.len() => {
                i += 1;
                r.agent = args[i].clone();
            }
            other => rest.push(other),
        }
        i += 1;
    }
    let words = |from: usize| -> String {
        rest.get(from..)
            .unwrap_or_default()
            .join(" ")
            .trim()
            .to_string()
    };
    match *rest.first()? {
        "--awake" => {
            let length = rest.get(1)?;
            if length.trim().eq_ignore_ascii_case("off") {
                r.action = "release".to_string();
                return Some(r);
            }
            r.minutes = parse_minutes(length)?;
            r.action = "awake".to_string();
            r.reason = words(2);
        }
        "--sleep" => r.action = "sleep".to_string(),
        "--restart" => r.action = "restart".to_string(),
        "--shutdown" => r.action = "shutdown".to_string(),
        "--status" => r.action = "status".to_string(),
        "--notify" => {
            let title = rest.get(1)?.trim();
            if title.is_empty() {
                return None;
            }
            r.action = "notify".to_string();
            r.title = title.to_string();
            r.detail = words(2);
        }
        _ => return None,
    }
    Some(r)
}

/// The exit code an answer stands for.
pub fn exit_code(reply: &str) -> i32 {
    if reply.starts_with("Refused") || reply.starts_with("Not shown") {
        1
    } else {
        0
    }
}

/// Prints to whoever ran the command. An agent's shell hands down a pipe;
/// a person at a terminal gets the terminal itself, since the app is not a
/// console program and starts with nowhere to print.
fn say(text: &str, error: bool) {
    if native::has_output(error) {
        let sent = if error {
            let mut out = std::io::stderr();
            out.write_all(text.as_bytes()).and_then(|()| out.flush())
        } else {
            let mut out = std::io::stdout();
            out.write_all(text.as_bytes()).and_then(|()| out.flush())
        };
        // A handle that is there but dead (the walk up the process tree
        // joins and leaves the parent's console, which can leave one):
        // the terminal itself is tried below.
        if sent.is_ok() {
            return;
        }
    }
    if native::attach_parent_console() {
        if let Ok(mut console) = std::fs::OpenOptions::new().write(true).open("CONOUT$") {
            let _ = console.write_all(text.as_bytes());
        }
    }
}

/// Runs the command client when the command line asks for it. The exit
/// code when it did, and the process should end with it.
pub fn run_if_asked() -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !is_call(&args) {
        return None;
    }
    let code = std::panic::catch_unwind(|| run(&args)).unwrap_or(2);
    Some(code)
}

fn run(args: &[String]) -> i32 {
    let Some(mut req) = parse(args) else {
        say(USAGE, true);
        return 2;
    };
    // Before anything else: with no app running, say so at once.
    let pipe = match native::Pipe::open(&cmd::pipe_name(), cmd::TIMEOUT_MS as u32) {
        Ok(pipe) => pipe,
        Err(native::PipeError::Absent) => {
            say("Aevaleron is not running.\n", true);
            return 2;
        }
        Err(native::PipeError::Silent) => {
            say("Aevaleron did not answer.\n", true);
            return 2;
        }
        Err(native::PipeError::Refused) => {
            say(
                "Aevaleron is running as administrator, so agents cannot reach it. Close it and start it again the usual way.\n",
                true,
            );
            return 2;
        }
        Err(native::PipeError::NotOurs) => {
            say(
                "Another account on this computer is using Aevaleron's name, so nothing was sent. Aevaleron is not running for you.\n",
                true,
            );
            return 2;
        }
    };
    req.pwd = std::env::current_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    // Which window and which agent process this came from. The walk is a
    // nicety: without it the folder still finds the session.
    let project = project_of(&req.pwd).unwrap_or_default();
    let agent = req.agent.clone();
    if let Ok(found) = std::panic::catch_unwind(|| native::from_hook_process(&project, &agent)) {
        req.host = found.host;
        req.hwnd = found.window;
        req.pid = found.agent_pid;
        req.pid_start = found.agent_start;
    }
    let Some(reply) = cmd::ask(pipe, req.to_json()) else {
        say("Aevaleron did not answer.\n", true);
        return 2;
    };
    let code = exit_code(&reply);
    if reply.ends_with('\n') {
        say(&reply, false);
    } else {
        say(&format!("{reply}\n"), false);
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn durations_read_as_minutes() {
        for (text, minutes) in [
            ("30m", 30),
            ("2h", 120),
            ("1h30m", 90),
            ("45", 45),
            ("1", 1),
            ("24h", 1440),
            ("1440", 1440),
            ("23h60m", 1440),
            ("0h5m", 5),
            (" 2H ", 120),
            ("90m", 90),
            ("on", 0),
            ("ON", 0),
        ] {
            assert_eq!(parse_minutes(text), Some(minutes), "{text}");
        }
        for text in [
            "",
            "0",
            "0m",
            "0h",
            "1441",
            "24h1m",
            "25h",
            "h",
            "m",
            "hm",
            "2h30",
            "30m2h",
            "1.5h",
            "-5",
            "+5",
            "2 h",
            "2hh",
            "5mm",
            "soon",
            "off",
            "99999999999999999999",
            "99999999999999999999h",
        ] {
            assert_eq!(parse_minutes(text), None, "{text}");
        }
    }

    #[test]
    fn the_command_line_reads_as_a_request() {
        let r = parse(&args(&["--awake", "2h", "final", "render"])).unwrap();
        assert_eq!((r.cmd.as_str(), r.action.as_str()), ("agent", "awake"));
        assert_eq!((r.minutes, r.reason.as_str()), (120, "final render"));
        assert_eq!(r.agent, "claude");
        let r = parse(&args(&["--awake", "on"])).unwrap();
        assert_eq!((r.action.as_str(), r.minutes), ("awake", 0));
        assert!(r.reason.is_empty());
        assert_eq!(parse(&args(&["--awake", "OFF"])).unwrap().action, "release");
        for (flag, action) in [
            ("--sleep", "sleep"),
            ("--restart", "restart"),
            ("--shutdown", "shutdown"),
            ("--status", "status"),
        ] {
            assert_eq!(parse(&args(&[flag])).unwrap().action, action);
        }
        let r = parse(&args(&[
            "--notify",
            " Render finished ",
            "All",
            "240 frames",
        ]))
        .unwrap();
        assert_eq!(r.action, "notify");
        assert_eq!(r.title, "Render finished");
        assert_eq!(r.detail, "All 240 frames");
        assert!(!r.needs_you);
        // --agent and --needs-you may stand anywhere.
        let r = parse(&args(&[
            "--agent",
            "codex",
            "--notify",
            "Blocked",
            "--needs-you",
            "Pick a branch",
        ]))
        .unwrap();
        assert_eq!((r.agent.as_str(), r.needs_you), ("codex", true));
        assert_eq!(
            (r.title.as_str(), r.detail.as_str()),
            ("Blocked", "Pick a branch")
        );
        let r = parse(&args(&["--status", "--agent", "gemini"])).unwrap();
        assert_eq!((r.action.as_str(), r.agent.as_str()), ("status", "gemini"));
    }

    #[test]
    fn a_command_that_makes_no_sense_is_no_request() {
        for bad in [
            &[][..],
            &["--awake"],
            &["--awake", "soon"],
            &["--awake", "0"],
            &["--notify"],
            &["--notify", "  "],
            &["--needs-you"],
            &["--agent", "codex"],
            &["--hook"],
            &["render", "--awake", "2h"],
        ] {
            assert_eq!(parse(&args(bad)), None, "{bad:?}");
        }
    }

    #[test]
    fn only_a_command_call_keeps_the_app_from_starting() {
        for call in [
            &["--status"][..],
            &["--awake", "2h"],
            &["--awake"],
            &["--notify", "x"],
            &["--sleep"],
            &["--restart"],
            &["--shutdown"],
            &["--agent", "codex", "--status"],
            &["--needs-you", "--notify", "x"],
        ] {
            assert!(is_call(&args(call)), "{call:?}");
        }
        for start in [
            &[][..],
            &["--hidden"],
            &["--hook"],
            &["status"],
            &["x", "--status"],
        ] {
            assert!(!is_call(&args(start)), "{start:?}");
        }
    }

    #[test]
    fn a_refusal_exits_with_one() {
        assert_eq!(exit_code("Released."), 0);
        assert_eq!(exit_code("Shown."), 0);
        assert_eq!(exit_code("Keeping the computer awake for 2h 0m."), 0);
        assert_eq!(exit_code("Nothing to release."), 0);
        assert_eq!(exit_code("Refused: still busy: rover."), 1);
        assert_eq!(
            exit_code("Not shown: notifications are off (Aevaleron settings)."),
            1
        );
        assert!(USAGE.starts_with("Usage: Aevaleron.exe"));
        assert!(COMMANDS.iter().all(|c| USAGE.contains(c)));
    }
}
