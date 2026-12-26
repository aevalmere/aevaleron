//! What uninstalling the app undoes first. Its hooks leave every coding
//! agent's config, its section leaves `~/.claude/CLAUDE.md`, and a lid
//! setting it was holding is put back. Without this an agent would go on
//! calling an exe that is gone, Claude Code would go on reading about
//! commands that no longer exist, and a laptop could be left never
//! sleeping with its lid shut.
//!
//! The uninstaller runs the exe with `--uninstall-agents` before it deletes
//! it (installer.nsi). An update runs the uninstaller too, and skips this.
//! Aevalsistant's own hooks and section, where it is still installed, are
//! not this app's to remove and stay.

use std::path::Path;

use serde_json::Value;

use super::{guide, specs};

/// The `--uninstall-agents` command: 0 when everything was undone, 1 when
/// something could not be. What was left is printed, one line each, and
/// written to errors.log in the app's data folder (or, when there is no
/// such folder, to aevaleron-errors.log in the temp folder); the
/// uninstaller shows a message when the answer is not 0.
pub fn run() -> i32 {
    // A test profile or a CI check never touches the person's own files.
    if super::out_of_bounds() {
        return 0;
    }
    // `run()` in lib.rs said where errors go for this run before calling
    // here (`crash::log_only`): errors.log in the data folder, which is
    // never made for it.
    let Some(home) = guide::home() else {
        let why =
            "Your home folder could not be found, so the coding agents' settings were not checked.";
        crate::crash::write("agents-uninstall", why);
        return 1;
    };
    let settings = crate::paths::user_data_dir().join("aevaleron.json");
    let undo = || run_in(&home, &settings, super::power::restore_lid);
    let Some(left) = crate::crash::guard("agents-uninstall", undo) else {
        crate::crash::write("agents-uninstall", "The undo ran into an error.");
        return 1;
    };
    for why in &left {
        // Also printed, for whoever runs this by hand.
        crate::crash::write("agents-uninstall", why);
    }
    if left.is_empty() {
        println!("Aevaleron's hooks and its note for Claude Code are gone.");
    }
    i32::from(!left.is_empty())
}

/// Undoes what the app did outside its own folder: under `home`, and the
/// lid setting noted in its `settings` file. Each part is tried whatever
/// became of the others. Returns what could not be undone, in words.
pub fn run_in(home: &Path, settings: &Path, restore_lid: fn(&str) -> bool) -> Vec<String> {
    let mut left = Vec::new();
    for a in &specs::ALL {
        if let Err(why) = specs::set_in(a, home, None, false) {
            left.push(why);
        }
    }
    let guide = {
        let _one = guide::writing();
        guide::sync_in(home, "", false)
    };
    if let Err(why) = guide {
        left.push(why);
    }
    if let Err(why) = put_lid_back(settings, restore_lid) {
        left.push(why);
    }
    left
}

/// The settings file as the store writes it: JSON indented with tabs.
fn tabbed(root: &Value) -> Option<Vec<u8>> {
    use serde::Serialize;
    let mut out = Vec::new();
    let fmt = serde_json::ser::PrettyFormatter::with_indent(b"\t");
    let mut ser = serde_json::Serializer::with_formatter(&mut out, fmt);
    root.serialize(&mut ser).ok()?;
    Some(out)
}

/// Puts back the lid setting the app was holding (`agents.lidSaved`), and
/// forgets it, so a later install does not put an old setting back over a
/// newer one. The uninstaller has just closed the app by force, which gave
/// it no chance to do this itself.
fn put_lid_back(settings: &Path, restore_lid: fn(&str) -> bool) -> Result<(), String> {
    // No settings, or settings that cannot be read: nothing is known to
    // be held.
    let Ok(text) = std::fs::read_to_string(settings) else {
        return Ok(());
    };
    let Ok(mut root) = serde_json::from_str::<Value>(&text) else {
        return Ok(());
    };
    let Some(Value::String(saved)) = root.pointer("/agents/lidSaved").cloned() else {
        return Ok(());
    };
    if saved.is_empty() {
        return Ok(());
    }
    if !restore_lid(&saved) {
        return Err("The lid setting could not be put back. Check what closing the lid does, in Windows power settings.".into());
    }
    if let Some(slot) = root.pointer_mut("/agents/lidSaved") {
        *slot = Value::String(String::new());
    }
    let Some(bytes) = tabbed(&root) else {
        return Ok(());
    };
    // The lid is back either way; a file that would not take the note is
    // only read again by a later install, which then puts the same
    // setting back once more.
    let _ = crate::store::durable::write(settings, &bytes);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;
    use std::path::PathBuf;

    const OURS: &str = "C:/Users/me/AppData/Local/Aevaleron/Aevaleron.exe --hook";
    const THEIRS: &str = "C:/Users/me/AppData/Local/Aevalsistant/Aevalsistant.exe --hook";
    const MINE: &str = "# Skill receipt\n\nStart every reply with one line.\n";
    const SAVED: &str = "381b4222-f694-41f0-9685-ff5bb260df2e|1|1";

    thread_local! {
        /// What the lid was asked to go back to, in this test.
        static ASKED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    fn lid_goes_back(saved: &str) -> bool {
        ASKED.with(|a| a.borrow_mut().push(saved.to_string()));
        true
    }

    fn lid_refuses(saved: &str) -> bool {
        ASKED.with(|a| a.borrow_mut().push(saved.to_string()));
        false
    }

    fn asked() -> Vec<String> {
        ASKED.with(|a| a.borrow().clone())
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("aeval-uninstall-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn put(root: &Path, file: &str, text: &str) {
        let file = root.join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn text(root: &Path, file: &str) -> String {
        std::fs::read_to_string(root.join(file)).unwrap()
    }

    fn entry(command: &str) -> Value {
        json!({ "hooks": [ { "type": "command", "command": command, "timeout": 10 } ] })
    }

    /// The store's file, with a lid setting held.
    fn settings_holding(saved: &str) -> String {
        let root = json!({
            "model": "nvidia/nemotron",
            "agents": { "enabled": true, "lidAwake": true, "lidSaved": saved },
            "glassIntensity": 0.75
        });
        String::from_utf8(tabbed(&root).unwrap()).unwrap()
    }

    #[test]
    fn our_hooks_and_our_section_leave_and_everything_else_stays() {
        let dir = scratch("whole");
        let home = dir.join("home");
        // Claude Code: ours, Aevalsistant's and the person's own hook.
        put(
            &home,
            ".claude/settings.json",
            &json!({ "model": "opus", "hooks": {
                "Stop": [ entry("say done"), entry(THEIRS), entry(OURS) ],
                "UserPromptSubmit": [ entry(OURS) ]
            } })
            .to_string(),
        );
        // Cursor: only ours.
        put(
            &home,
            ".cursor/hooks.json",
            &json!({ "version": 1, "hooks": { "stop": [ { "command": format!("{OURS} cursor"), "timeout": 10 } ] } }).to_string(),
        );
        // The agents whose hooks are a file of this app's own, one of them
        // from while the app was AevalBuddy.
        put(&home, ".copilot/hooks/aevaleron.json", "{ \"version\": 1 }");
        put(
            &home,
            ".copilot/hooks/aevalbuddy.json",
            "{ \"version\": 1, \"hooks\": { \"agentStop\": [ { \"command\": \"C:/Users/me/AppData/Local/AevalBuddy/AevalBuddy.exe --hook copilot agentStop\" } ] } }",
        );
        put(
            &home,
            ".copilot/hooks/aevalsistant.json",
            "{ \"hooks\": \"--hook\" }",
        );
        put(
            &home,
            ".config/opencode/plugins/aevaleron.js",
            "// Aevaleron\n",
        );
        put(&home, ".config/opencode/plugins/mine.js", "// mine\n");
        let block = guide::block(
            "C:/Users/me/AppData/Local/Aevaleron/Aevaleron.exe",
            guide::Wording {
                awake: true,
                sleep: true,
                power: false,
                decides: false,
            },
        );
        put(&home, ".claude/CLAUDE.md", &format!("{MINE}\n{block}"));
        let settings = dir.join("data").join("aevaleron.json");
        put(&dir, "data/aevaleron.json", &settings_holding(SAVED));

        assert_eq!(
            run_in(&home, &settings, lid_goes_back),
            Vec::<String>::new()
        );

        let claude = text(&home, ".claude/settings.json");
        assert!(!specs::is_ours(&claude), "{claude}");
        let v: Value = serde_json::from_str(&claude).unwrap();
        assert_eq!(v["model"], "opus");
        assert_eq!(v["hooks"]["Stop"][0]["hooks"][0]["command"], "say done");
        // Aevalsistant is another app: its hook is not ours to take out.
        assert_eq!(v["hooks"]["Stop"][1]["hooks"][0]["command"], THEIRS);
        assert_eq!(v["hooks"]["Stop"].as_array().unwrap().len(), 2);
        assert!(v["hooks"].get("UserPromptSubmit").is_none());
        let cursor: Value = serde_json::from_str(&text(&home, ".cursor/hooks.json")).unwrap();
        assert_eq!(cursor, json!({ "version": 1 }));
        assert!(!home.join(".copilot/hooks/aevaleron.json").exists());
        assert!(!home.join(".copilot/hooks/aevalbuddy.json").exists());
        assert!(home.join(".copilot/hooks/aevalsistant.json").exists());
        assert!(!home.join(".config/opencode/plugins/aevaleron.js").exists());
        assert!(home.join(".config/opencode/plugins/mine.js").exists());
        // An agent that is not installed gets no folder.
        assert!(!home.join(".codex").exists() && !home.join(".gemini").exists());
        // The guide is gone and the person's own text is as it was.
        assert_eq!(text(&home, ".claude/CLAUDE.md"), MINE);

        // The lid went back to what was saved, and that is forgotten; the
        // rest of the settings file is as the store wrote it.
        assert_eq!(asked(), [SAVED]);
        let after = text(&dir, "data/aevaleron.json");
        assert_eq!(after, settings_holding(""));
        assert!(after.contains("\n\t\"agents\": {\n\t\t\"enabled\": true"));
        // Done twice, nothing is left to do and nothing is asked again.
        assert_eq!(
            run_in(&home, &settings, lid_goes_back),
            Vec::<String>::new()
        );
        assert_eq!(asked().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_cannot_be_undone_is_said_and_the_rest_still_is() {
        let dir = scratch("fails");
        let home = dir.join("home");
        put(&home, ".claude/settings.json", "{ nope");
        put(
            &home,
            ".codex/hooks.json",
            &json!({ "hooks": { "Stop": [ entry(&format!("{OURS} codex")) ] } }).to_string(),
        );
        // A file that held only this app's section goes altogether.
        let block = guide::block(
            "C:/Aevaleron.exe",
            guide::Wording {
                awake: false,
                sleep: false,
                power: false,
                decides: true,
            },
        );
        put(&home, ".claude/CLAUDE.md", &block);
        let settings = dir.join("aevaleron.json");
        let held = settings_holding(SAVED);
        put(&dir, "aevaleron.json", &held);

        let left = run_in(&home, &settings, lid_refuses);
        assert_eq!(left.len(), 2, "{left:?}");
        assert!(left[0]
            .starts_with("~/.claude/settings.json is not plain JSON, so it was left as it is"));
        assert_eq!(
            left[1],
            "The lid setting could not be put back. Check what closing the lid does, in Windows power settings."
        );
        assert_eq!(text(&home, ".claude/settings.json"), "{ nope");
        assert!(!text(&home, ".codex/hooks.json").contains("--hook"));
        assert!(!home.join(".claude/CLAUDE.md").exists());
        // The lid did not go back, so what was saved is kept for later.
        assert_eq!(text(&dir, "aevaleron.json"), held);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_lid_that_was_not_held_is_not_touched() {
        let dir = scratch("lid");
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        // No settings file, one that is not JSON, one without the key, and
        // one that holds nothing.
        let settings = dir.join("aevaleron.json");
        assert!(run_in(&home, &settings, lid_refuses).is_empty());
        for body in ["{ nope", "{ \"model\": \"x\" }", &settings_holding("")] {
            put(&dir, "aevaleron.json", body);
            assert!(run_in(&home, &settings, lid_refuses).is_empty());
            assert_eq!(text(&dir, "aevaleron.json"), body);
        }
        assert!(asked().is_empty());
        // An empty home folder stays empty.
        assert_eq!(std::fs::read_dir(&home).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
