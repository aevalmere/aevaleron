//! The guide: a short section in `~/.claude/CLAUDE.md` that tells Claude Code
//! what it can ask Aevaleron for from the shell (`--notify`, `--awake`,
//! `--sleep`). It sits between two marker comments, is written again
//! whenever a setting that changes its wording does, and leaves when the
//! switch for it is off. The file is backed up once before the first change,
//! like the agents' hook files. Port of Aevalsistant's `AgentGuide`.
//!
//! Aevalsistant keeps the same kind of section under its own markers; when
//! this app takes over from it (`takeover`), that one is taken out in the
//! same write.

use std::path::{Path, PathBuf};

use parking_lot::Mutex;

use super::{specs, Prefs};

pub const START: &str = "<!-- aevaleron:start -->";
pub const END: &str = "<!-- aevaleron:end -->";
const THEIR_START: &str = "<!-- aevalsistant:start -->";
const THEIR_END: &str = "<!-- aevalsistant:end -->";
const THEIR_HEADING: &str = "## Aevalsistant";

/// What Settings lets agents do, which is what the guide tells them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wording {
    /// `--awake` is allowed.
    pub awake: bool,
    /// `--sleep` is allowed.
    pub sleep: bool,
    /// `--restart` and `--shutdown` are allowed.
    pub power: bool,
    /// Cards for finished turns are off and left to the agent.
    pub decides: bool,
}

impl Wording {
    /// What these settings ask for; None when the guide is switched off, or
    /// agent watching is.
    pub fn of(p: &Prefs) -> Option<Wording> {
        (p.enabled && p.agent_guide).then_some(Wording {
            awake: p.agent_awake,
            sleep: p.agent_sleep,
            power: p.agent_power,
            decides: p.agent_decides && !p.notify_done,
        })
    }
}

/// The section, from its first marker to its last. `exe` is this app's path
/// as a shell command carries it.
pub fn block(exe: &str, w: Wording) -> String {
    let mut lines = vec![
        START.to_string(),
        "## Aevaleron".to_string(),
        String::new(),
        "Aevaleron is the user's desktop app that keeps this computer awake while agents work and shows notification cards. You can run these commands from the shell; each prints what happened.".to_string(),
        String::new(),
        format!("- `{exe} --notify \"<title>\" \"<detail>\"` shows a card. Add `--needs-you` when you are blocked until the user answers."),
    ];
    if w.awake {
        lines.push(format!("- `{exe} --awake 2h \"<reason>\"` keeps the computer awake after your turn ends, for work that keeps running such as a render, a build, or a download. Use a duration like 30m, 2h or 1h30m, or `on` to hold until `{exe} --awake off`. Release it when that work is done."));
    }
    if w.sleep {
        lines.push(format!(
            "- `{exe} --sleep` puts the computer to sleep. Only when the user asks for it."
        ));
    }
    if w.power {
        lines.push(format!("- `{exe} --restart` and `{exe} --shutdown` restart or shut down the computer. Only when the user asks for it."));
    }
    if w.sleep || w.power {
        lines.push("- The app refuses these while another agent or a watched app is busy, and gives the user time to cancel.".to_string());
    }
    lines.push(String::new());
    lines.push(
        if w.decides {
            "The user lets you decide when to notify them: automatic cards for finished turns are off. Run `--notify` when you finish something the user should look at, or when you are blocked on them, and not for quick back-and-forth replies."
        } else {
            "Cards for finished turns and permission prompts are automatic, so use `--notify` only when the user asks for one or for work that finishes after your turn."
        }
        .to_string(),
    );
    lines.push(END.to_string());
    lines.join("\n") + "\n"
}

fn trim_end(text: &str) -> &str {
    text.trim_end_matches(['\n', '\r'])
}

fn trim_start(text: &str) -> &str {
    text.trim_start_matches(['\n', '\r'])
}

/// The line end the file is kept with: Windows' when it has any.
fn line_end(text: &str) -> &'static str {
    if text.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

/// `before` and `after` with one blank line between them, or whichever
/// of the two there is.
fn join(before: &str, after: &str, end: &str) -> String {
    let (before, after) = (trim_end(before), trim_start(after));
    if before.is_empty() {
        after.to_string()
    } else if after.is_empty() {
        before.to_string()
    } else {
        format!("{before}{end}{end}{after}")
    }
}

/// Whether a line is one Aevalsistant writes under its heading: its opening
/// sentence, a command (a bullet that starts with its exe in backticks),
/// the bullet about refusing, or its closing sentence. Blank lines between
/// them count too.
fn is_their_line(line: &str) -> bool {
    let line = line.trim();
    line.is_empty()
        || line.starts_with("Aevalsistant is the user's tray app")
        || (line.starts_with("- `") && line.to_lowercase().contains("aevalsistant.exe"))
        || line.starts_with("- The app refuses these while")
        || line.starts_with("Cards for finished turns and permission prompts are automatic")
        || line.starts_with("The user lets you decide when to notify them")
}

/// Aevalsistant's section when its markers are gone (someone tidied the
/// file): from the line `## Aevalsistant` over the lines that are in
/// Aevalsistant's own words, and no further. It stops at the first line
/// that is anything else, so notes the person wrote under the heading, a
/// subsection of their own or a code block all stay. A heading inside a
/// code fence is text, not a heading. None unless the lines found name
/// `--notify`, which its section always does: a section of the person's
/// own under that heading is not it.
fn bare_theirs(text: &str) -> Option<(usize, usize)> {
    let mut at = 0;
    let mut start = None;
    let mut end = 0;
    let mut fenced = false;
    let mut notify = false;
    for line in text.split_inclusive('\n') {
        let here = at;
        at += line.len();
        match start {
            None => {
                let line = line.trim_end();
                if line.trim_start().starts_with("```") {
                    fenced = !fenced;
                } else if !fenced && line == THEIR_HEADING {
                    start = Some(here);
                    end = at;
                }
            }
            Some(_) if is_their_line(line) => {
                if !line.trim().is_empty() {
                    end = at;
                    notify |= line.contains("--notify");
                }
            }
            Some(_) => break,
        }
    }
    start.filter(|_| notify).map(|from| (from, end))
}

/// Where a section sits between its two markers.
fn marked(text: &str, start: &str, end: &str) -> Option<(usize, usize)> {
    let a = text.find(start)?;
    let b = text[a..].find(end)?;
    Some((a, a + b + end.len()))
}

/// Where Aevalsistant's section is: between its markers, or under its
/// heading when the markers are gone (`bare_theirs`).
fn theirs(text: &str) -> Option<(usize, usize)> {
    marked(text, THEIR_START, THEIR_END).or_else(|| bare_theirs(text))
}

fn cut(text: &str, (a, b): (usize, usize), end: &str) -> String {
    join(&text[..a], &text[b..], end)
}

/// Whether the file holds Aevalsistant's section.
pub fn has_theirs(text: &str) -> bool {
    theirs(text).is_some()
}

/// Whether the file has a line `## Aevalsistant` that is not the start of
/// a section this app can tell is Aevalsistant's: what is under it is left
/// for the person to look at.
pub fn their_heading_left(text: &str) -> bool {
    let mut fenced = false;
    let heading = text.lines().any(|line| {
        let line = line.trim_end();
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        !fenced && line == THEIR_HEADING
    });
    heading && theirs(text).is_none()
}

/// The file with our section replaced, added, or (with an empty `block`)
/// taken out; with `also_theirs`, Aevalsistant's section goes too. The section
/// always ends up last. None when there was no file and nothing to add.
///
/// The person's own text is never rewritten: a file with nothing of ours
/// (or of Aevalsistant's) to take out and nothing to add comes back byte
/// for byte, and only the section itself is written with the file's line
/// ends.
pub fn apply(text: Option<&str>, block: &str, also_theirs: bool) -> Option<String> {
    let text = text?;
    let end = line_end(text);
    let mut rest = text.to_string();
    let mut found_any = false;
    if also_theirs {
        if let Some(found) = theirs(&rest) {
            rest = cut(&rest, found, end);
            found_any = true;
        }
    }
    // Ours is found by its markers only: a section the person wrote under
    // the same heading is theirs to keep.
    if let Some(found) = marked(&rest, START, END) {
        rest = cut(&rest, found, end);
        found_any = true;
    }
    if !found_any && block.is_empty() {
        return Some(text.to_string());
    }
    let rest = trim_end(&rest);
    // The block is built with plain line ends.
    let block = if end == "\n" {
        block.to_string()
    } else {
        block.replace('\n', end)
    };
    Some(if block.is_empty() {
        if rest.is_empty() {
            String::new()
        } else {
            format!("{rest}{end}")
        }
    } else if rest.is_empty() {
        block
    } else {
        format!("{rest}{end}{end}{block}")
    })
}

/// As `apply`, for a file that may not exist yet: a new file is just the
/// block.
fn next_text(text: Option<&str>, block: &str, theirs: bool) -> Option<String> {
    match text {
        Some(_) => apply(text, block, theirs),
        None if block.is_empty() => None,
        None => Some(block.to_string()),
    }
}

pub fn file_in(home: &Path) -> PathBuf {
    home.join(".claude").join("CLAUDE.md")
}

/// Brings `CLAUDE.md` under `home` in line: `block` is the section it
/// should hold, empty for none. True when the file changed. Without a
/// `.claude` folder Claude Code is not installed, and nothing is made for it.
pub fn sync_in(home: &Path, block: &str, theirs: bool) -> Result<bool, String> {
    sync_in_keeping(home, block, theirs, None)
}

/// As `sync_in`, for a takeover: the file is copied into `backups` the
/// moment before it is changed or deleted.
pub fn sync_in_keeping(
    home: &Path,
    block: &str,
    theirs: bool,
    backups: Option<&mut specs::Backups>,
) -> Result<bool, String> {
    if !home.join(".claude").is_dir() {
        return Ok(false);
    }
    let file = file_in(home);
    let text = match std::fs::read_to_string(&file) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("~/.claude/CLAUDE.md could not be read ({e}).")),
    };
    let Some(next) = next_text(text.as_deref(), block, theirs) else {
        return Ok(false);
    };
    if text.as_deref() == Some(next.as_str()) {
        return Ok(false);
    }
    let failed = |e: std::io::Error| format!("~/.claude/CLAUDE.md could not be written ({e}).");
    // The backup is of what the person wrote. A file that held nothing but
    // this section (or Aevalsistant's) has none of that to keep.
    let has_own_text = |old: &str| apply(Some(old), "", true).is_some_and(|rest| !rest.is_empty());
    if let (Some(old), Some(backups)) = (text.as_deref(), backups) {
        let after = (!next.is_empty()).then_some(next.as_str());
        backups.keep(&file, old, after).map_err(failed)?;
    }
    if let Some(old) = text.as_deref().filter(|old| has_own_text(old)) {
        specs::backup_once(&file, old).map_err(failed)?;
    }
    if next.is_empty() {
        // Ours was all it held: no empty file is left behind.
        std::fs::remove_file(&file).map_err(failed)?;
    } else {
        specs::write_file(&file, &next).map_err(failed)?;
    }
    Ok(true)
}

// ------------------------------------------------------------------ the app

/// One writer at a time: a change in Settings can follow the start closely.
static WRITING: Mutex<()> = Mutex::new(());
/// The section last asked for, so a change to a setting that does not
/// touch its wording reads no file and starts no thread.
static ASKED: Mutex<Option<String>> = Mutex::new(None);

/// Held by whoever reads and writes the file, for as long as that takes.
pub(super) fn writing() -> parking_lot::MutexGuard<'static, ()> {
    WRITING.lock()
}

/// This app's exe as a shell command can carry it (`specs::hook_path`).
pub(super) fn own_exe() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let exe = exe.to_string_lossy();
    let exe = exe.strip_prefix(r"\\?\").unwrap_or(&exe);
    Some(specs::hook_path(exe, super::native::short_path))
}

pub(super) fn home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
}

/// Writes the guide into the person's own `CLAUDE.md`, or with an empty
/// `block` takes it out.
fn sync(block: &str) {
    let Some(home) = home() else {
        return;
    };
    let _one = writing();
    match sync_in(&home, block, false) {
        // Remembered, so a later start with the guide off knows whether
        // there can be anything of ours in the file to take out.
        Ok(_) => {
            let written = !block.is_empty();
            super::update_prefs(|p| p.guide_written = written);
        }
        Err(why) => crate::crash::write("agents-guide", &why),
    }
}

/// Whether the first call after a start has any business with the person's
/// `CLAUDE.md`: a section to write, or one this app (or the takeover from
/// Aevalsistant) may have left there. With the guide off and nothing ever
/// written, the file is not even opened.
fn owed_at_start(block: &str, written: bool, taken_over: bool) -> bool {
    !block.is_empty() || written || taken_over
}

/// Called at start and after a change in Settings: the two things outside
/// the session book that follow the switches by themselves, which are
/// watching Freebuff and this guide. Neither holds up the caller.
pub(super) fn follow(p: &Prefs) {
    // A test profile or a CI check leaves the person's own files alone.
    if super::out_of_bounds() {
        return;
    }
    super::freebuff::set(p.enabled && p.freebuff);
    let Some(exe) = own_exe() else {
        return;
    };
    let block = Wording::of(p).map(|w| block(&exe, w)).unwrap_or_default();
    {
        let mut asked = ASKED.lock();
        if asked.as_deref() == Some(block.as_str()) {
            return;
        }
        let first = asked.is_none();
        *asked = Some(block.clone());
        if first && !owed_at_start(&block, p.guide_written, p.taken_over) {
            return;
        }
    }
    std::thread::spawn(move || {
        let _ = crate::crash::guard("agents-guide", || sync(&block));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = "C:/Users/me/AppData/Local/Aevaleron/Aevaleron.exe";
    const ALL: Wording = Wording {
        awake: true,
        sleep: true,
        power: true,
        decides: false,
    };
    const DEFAULT: Wording = Wording {
        awake: true,
        sleep: true,
        power: false,
        decides: false,
    };

    #[test]
    fn a_start_with_the_guide_off_leaves_the_file_unopened() {
        // Off, never written, no takeover: nothing to do with the file.
        assert!(!owed_at_start("", false, false));
        // A section to write, or one that may be there to take out.
        assert!(owed_at_start(&block(EXE, DEFAULT), false, false));
        assert!(owed_at_start("", true, false));
        assert!(owed_at_start("", false, true));
    }

    /// Aevalsistant's section as it writes it, markers and all.
    fn theirs_marked() -> String {
        let c = "C:/Users/me/AppData/Local/Aevalsistant/Aevalsistant.exe";
        format!(
            "<!-- aevalsistant:start -->\n## Aevalsistant\n\nAevalsistant is the user's tray app that keeps this computer awake while agents work and shows notification cards. You can run these commands from the shell; each prints what happened.\n\n- `{c} --notify \"<title>\" \"<detail>\"` shows a card. Add `--needs-you` when you are blocked until the user answers.\n- `{c} --sleep` puts the computer to sleep. Only when the user asks for it.\n- The app refuses these while another agent or a watched app is busy, and gives the user time to cancel.\n\nCards for finished turns and permission prompts are automatic, so use `--notify` only when the user asks for one or for work that finishes after your turn.\n<!-- aevalsistant:end -->\n"
        )
    }

    /// The same section after the markers were lost.
    fn theirs_bare() -> String {
        theirs_marked()
            .replace("<!-- aevalsistant:start -->\n", "")
            .replace("<!-- aevalsistant:end -->\n", "")
    }

    const MINE: &str = "# Skill receipt\n\nStart every reply with one line.\n\n# graphify\n- **graphify** any input to knowledge graph.\n";

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("aeval-guide-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".claude")).unwrap();
        dir
    }

    #[test]
    fn the_wording_follows_what_agents_may_do() {
        let all = block(EXE, ALL);
        assert!(all.starts_with("<!-- aevaleron:start -->\n## Aevaleron\n\nAevaleron is "));
        assert!(all.ends_with("your turn.\n<!-- aevaleron:end -->\n"));
        assert!(all.contains(&format!(
            "- `{EXE} --notify \"<title>\" \"<detail>\"` shows a card."
        )));
        assert!(all.contains(&format!(
            "- `{EXE} --awake 2h \"<reason>\"` keeps the computer awake"
        )));
        assert!(all.contains(&format!("to hold until `{EXE} --awake off`.")));
        assert!(all.contains(&format!("- `{EXE} --sleep` puts the computer to sleep.")));
        assert!(all.contains(&format!(
            "- `{EXE} --restart` and `{EXE} --shutdown` restart"
        )));
        assert!(all.contains("- The app refuses these while another agent"));
        assert!(!all.contains("Aevalsistant"));
        // The usual settings: no restart or shut down.
        let usual = block(EXE, DEFAULT);
        assert!(usual.contains("--sleep") && !usual.contains("--restart"));
        assert!(usual.contains("- The app refuses these"));
        // Nothing but cards: no line about refusing what is not offered.
        let bare = block(
            EXE,
            Wording {
                awake: false,
                sleep: false,
                power: false,
                decides: false,
            },
        );
        assert!(!bare.contains("--awake") && !bare.contains("--sleep"));
        assert!(!bare.contains("The app refuses"));
        assert_eq!(bare.lines().count(), 9);
        // The agent decides when to tell you.
        let decides = block(
            EXE,
            Wording {
                decides: true,
                ..DEFAULT
            },
        );
        assert!(decides.contains("The user lets you decide when to notify them"));
        assert!(!decides.contains("are automatic, so use"));
    }

    #[test]
    fn the_wording_comes_from_settings() {
        let off = Prefs::default();
        assert_eq!(Wording::of(&off), None, "agent watching is off");
        let on = Prefs {
            enabled: true,
            ..Prefs::default()
        };
        assert_eq!(Wording::of(&on), Some(DEFAULT));
        let no_guide = Prefs {
            agent_guide: false,
            ..on.clone()
        };
        assert_eq!(Wording::of(&no_guide), None);
        // "Agent decides" only counts with finish cards off.
        let decides = Prefs {
            agent_decides: true,
            ..on.clone()
        };
        assert!(!Wording::of(&decides).unwrap().decides);
        let decides = Prefs {
            notify_done: false,
            ..decides
        };
        assert!(Wording::of(&decides).unwrap().decides);
        let power = Prefs {
            agent_power: true,
            agent_awake: false,
            agent_sleep: false,
            ..on
        };
        assert_eq!(
            Wording::of(&power),
            Some(Wording {
                awake: false,
                sleep: false,
                power: true,
                decides: false,
            })
        );
    }

    #[test]
    fn the_section_goes_in_is_replaced_and_comes_out() {
        let ours = block(EXE, DEFAULT);
        // A file of the person's own: the section is added after it.
        let with = apply(Some(MINE), &ours, false).unwrap();
        assert_eq!(with, format!("{}\n\n{ours}", MINE.trim_end()));
        // Written again with other settings: one section, not two.
        let again = apply(Some(&with), &block(EXE, ALL), false).unwrap();
        assert_eq!(again.matches(START).count(), 1);
        assert!(again.contains("--restart") && again.starts_with("# Skill receipt"));
        // The same settings change nothing.
        assert_eq!(apply(Some(&with), &ours, false).unwrap(), with);
        // Switched off: the file is the person's own again.
        assert_eq!(apply(Some(&again), "", false).unwrap(), MINE);
        // A section in the middle leaves the text around it one blank
        // line apart, and moves to the end when written again.
        let middle = format!("# Top\n\n{ours}\n# Bottom\ntext\n");
        assert_eq!(
            apply(Some(&middle), "", false).unwrap(),
            "# Top\n\n# Bottom\ntext\n"
        );
        assert_eq!(
            apply(Some(&middle), &ours, false).unwrap(),
            format!("# Top\n\n# Bottom\ntext\n\n{ours}")
        );
        // Nothing but ours: an empty file; no file and nothing to add: none.
        assert_eq!(apply(Some(&ours), "", false).unwrap(), "");
        assert_eq!(apply(None, "", false), None);
        assert_eq!(next_text(None, &ours, false), Some(ours.clone()));
        assert_eq!(next_text(None, "", false), None);
        // A section the person wrote under the same heading has no markers
        // and is theirs: it stays.
        let own = format!("{MINE}\n## Aevaleron\nMy own notes about it.\n");
        let kept = apply(Some(&own), &ours, false).unwrap();
        assert!(kept.contains("## Aevaleron\nMy own notes about it.") && kept.ends_with(&ours));
        assert_eq!(apply(Some(&kept), "", false).unwrap(), own);
    }

    #[test]
    fn aevalsistants_section_is_swapped_with_or_without_its_markers() {
        let ours = block(EXE, DEFAULT);
        for theirs in [theirs_marked(), theirs_bare()] {
            let file = format!("{MINE}\n{theirs}");
            assert!(has_theirs(&file));
            // An ordinary sync leaves Aevalsistant's section alone.
            let both = apply(Some(&file), &ours, false).unwrap();
            assert!(has_theirs(&both) && both.contains(START));
            // The takeover swaps it for ours.
            let swapped = apply(Some(&file), &ours, true).unwrap();
            assert!(!has_theirs(&swapped));
            assert!(!swapped.contains("Aevalsistant"));
            assert_eq!(swapped, format!("{}\n\n{ours}", MINE.trim_end()));
            // With the guide switched off it is only taken out.
            assert_eq!(apply(Some(&file), "", true).unwrap(), MINE);
        }
        // Without markers only the lines in Aevalsistant's own words go:
        // what the person wrote under the heading stays, whether it is a
        // deeper heading, a code block or a plain line.
        let nested = format!(
            "# Mine\n\n{}\n### Details\nmore\n```\n## not a heading\n```\n\n## Next\nkept\n",
            theirs_bare().trim_end()
        );
        assert_eq!(
            apply(Some(&nested), "", true).unwrap(),
            "# Mine\n\n### Details\nmore\n```\n## not a heading\n```\n\n## Next\nkept\n"
        );
        let noted = format!("{}\nMy own line about it.\n", theirs_bare().trim_end());
        assert_eq!(
            apply(Some(&noted), "", true).unwrap(),
            "My own line about it.\n"
        );
        // A section at the very end with nothing after it goes whole.
        assert_eq!(apply(Some(&theirs_bare()), "", true).unwrap(), "");
        // The heading inside a code block is text.
        let fenced = format!("```\n{}```\n", theirs_bare());
        assert!(!has_theirs(&fenced) && !their_heading_left(&fenced));
        assert!(!has_theirs(MINE));
        assert!(!has_theirs("About Aevalsistant, in passing.\n"));
        // The person's own notes under that heading are not its section.
        let own = "## Aevalsistant\nI used this until March.\n";
        assert!(!has_theirs(own));
        assert!(their_heading_left(own));
        assert!(!their_heading_left(&theirs_bare()) && !their_heading_left(MINE));
        assert_eq!(apply(Some(own), "", true).unwrap(), own);
        // Their heading with notes that happen to mention --notify, but no
        // command of Aevalsistant's: still the person's own.
        let mention = "## Aevalsistant\nIt had a --notify command I liked.\n";
        assert!(!has_theirs(mention));
        assert_eq!(apply(Some(mention), "", true).unwrap(), mention);
    }

    #[test]
    fn a_file_with_nothing_of_ours_is_left_byte_for_byte() {
        // No final line end, several, and mixed line ends: with no section
        // to take out and none to add, nothing is rewritten.
        for own in [
            "# Mine\nno final line end",
            "# Mine\n\n\n\n",
            "# Mine\r\nwindows\nand unix\r\n",
            "",
        ] {
            assert_eq!(apply(Some(own), "", false).unwrap(), own);
            assert_eq!(apply(Some(own), "", true).unwrap(), own);
        }
        let home = scratch("untouched");
        let file = file_in(&home);
        let own = "# Mine\r\nwindows\nand unix";
        std::fs::write(&file, own).unwrap();
        assert_eq!(sync_in(&home, "", false), Ok(false));
        assert_eq!(sync_in(&home, "", true), Ok(false));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), own);
        let bak = home.join(".claude").join("CLAUDE.md.aevaleron.bak");
        assert!(!bak.exists(), "nothing changed, so nothing is backed up");
        // Adding the section leaves the person's lines as they wrote them:
        // the bare line end in the middle is still bare.
        let ours = block(EXE, DEFAULT);
        let with = apply(Some(own), &ours, false).unwrap();
        assert!(with.starts_with("# Mine\r\nwindows\nand unix\r\n\r\n<!-- aevaleron:start -->\r\n"));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_takeover_keeps_a_copy_of_the_file_as_it_is_now() {
        let home = scratch("keeping");
        let file = file_in(&home);
        let ours = block(EXE, DEFAULT);
        // Watching was switched on long ago: the first backup is old.
        std::fs::write(&file, MINE).unwrap();
        assert_eq!(sync_in(&home, &ours, false), Ok(true));
        let old_bak = home.join(".claude").join("CLAUDE.md.aevaleron.bak");
        assert_eq!(std::fs::read_to_string(&old_bak).unwrap(), MINE);
        // Weeks of the person's own edits later, the takeover.
        let now = format!("# Written since\n\n{}\n{}", theirs_marked(), ours);
        std::fs::write(&file, &now).unwrap();
        let mut backups = specs::Backups::at("20261225-101112");
        assert_eq!(
            sync_in_keeping(&home, &ours, true, Some(&mut backups)),
            Ok(true)
        );
        assert_eq!(backups.made.len(), 1);
        let kept = &backups.made[0];
        assert!(kept
            .backup
            .to_string_lossy()
            .ends_with("CLAUDE.md.aevaleron-takeover-20261225-101112.bak"));
        assert_eq!(std::fs::read_to_string(&kept.backup).unwrap(), now);
        let after = std::fs::read_to_string(&file).unwrap();
        assert_eq!(kept.after, Some(specs::fingerprint(&after)));
        assert_eq!(std::fs::read_to_string(&old_bak).unwrap(), MINE);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn windows_line_ends_are_kept() {
        let ours = block(EXE, DEFAULT);
        let file = MINE.replace('\n', "\r\n");
        let with = apply(Some(&file), &ours, false).unwrap();
        assert!(
            !with.replace("\r\n", "").contains('\n'),
            "no bare line ends"
        );
        assert!(with.contains("<!-- aevaleron:end -->\r\n"));
        let back = apply(Some(&with), "", false).unwrap();
        assert_eq!(back, file);
    }

    #[test]
    fn the_file_is_backed_up_once_and_left_alone_when_nothing_changes() {
        let home = scratch("sync");
        let file = file_in(&home);
        let ours = block(EXE, DEFAULT);
        // No file yet: one is made, and there is nothing to back up.
        assert_eq!(sync_in(&home, &ours, false), Ok(true));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), ours);
        let bak = home.join(".claude").join("CLAUDE.md.aevaleron.bak");
        assert!(!bak.exists());
        // Taken out again: no empty file stays.
        assert_eq!(sync_in(&home, "", false), Ok(true));
        assert!(!file.exists());
        assert_eq!(sync_in(&home, "", false), Ok(false));
        // The person's own file, with Aevalsistant's section in it.
        let before = format!("{MINE}\n{}", theirs_marked());
        std::fs::write(&file, &before).unwrap();
        assert_eq!(sync_in(&home, &ours, true), Ok(true));
        assert_eq!(std::fs::read_to_string(&bak).unwrap(), before);
        let after = std::fs::read_to_string(&file).unwrap();
        assert!(after.starts_with(MINE.trim_end()) && after.ends_with(&ours));
        assert!(!after.contains("Aevalsistant"));
        // Nothing to change: the file is not written again.
        let stamp = std::fs::metadata(&file).unwrap().modified().unwrap();
        assert_eq!(sync_in(&home, &ours, false), Ok(false));
        assert_eq!(std::fs::metadata(&file).unwrap().modified().unwrap(), stamp);
        // A later change keeps the first backup.
        assert_eq!(sync_in(&home, &block(EXE, ALL), false), Ok(true));
        assert_eq!(std::fs::read_to_string(&bak).unwrap(), before);
        assert_eq!(sync_in(&home, "", false), Ok(true));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), MINE);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_pc_without_claude_code_gets_no_file() {
        let home = std::env::temp_dir().join(format!("aeval-guide-{}-none", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        assert_eq!(sync_in(&home, &block(EXE, DEFAULT), false), Ok(false));
        assert!(!home.join(".claude").exists());
        let _ = std::fs::remove_dir_all(&home);
    }
}
