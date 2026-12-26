//! Apps that keep the PC awake while they are open, as if an agent were
//! working: a render in Blender, a long export. The person picks them in
//! Settings from the apps running now. Port of Aevalsistant's WatchedApp,
//! WatchMatch and RunningApp.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::native;

/// One watched app. `name` is the process name in lower case with no
/// ".exe" ("blender"); `label` is what Settings and the tray show.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WatchedApp {
    pub name: String,
    pub label: String,
    pub on: bool,
}

impl Default for WatchedApp {
    fn default() -> Self {
        WatchedApp {
            name: String::new(),
            label: String::new(),
            on: true,
        }
    }
}

/// What a new profile watches: Blender, as Aevalsistant does.
pub fn defaults() -> Vec<WatchedApp> {
    vec![WatchedApp {
        name: "blender".into(),
        label: "Blender".into(),
        on: true,
    }]
}

/// A process name as it is kept: lower case, no ".exe" or ".app".
pub fn stem(process: &str) -> String {
    let p = process.trim().to_lowercase();
    match p.strip_suffix(".exe").or_else(|| p.strip_suffix(".app")) {
        Some(s) => s.to_string(),
        None => p,
    }
}

/// The list as it is kept: tidy names, a label for each, no name twice.
pub fn tidy(list: Vec<WatchedApp>) -> Vec<WatchedApp> {
    let mut out: Vec<WatchedApp> = Vec::new();
    for a in list {
        let name = stem(&a.name);
        if name.is_empty() || out.iter().any(|b| b.name == name) {
            continue;
        }
        let label = a.label.trim();
        out.push(WatchedApp {
            label: if label.is_empty() {
                capital(&name)
            } else {
                label.to_string()
            },
            name,
            on: a.on,
        });
    }
    out
}

/// "blender" matches blender, Blender.exe, blender-launcher and
/// Blender.app, so every part of an app counts as it being open. It does
/// not match "blenderbot": the name must end there or at a separator.
pub fn matches(watch: &str, process: &str) -> bool {
    let w = watch.trim().to_lowercase();
    let p = stem(process);
    if w.is_empty() || p.is_empty() {
        return false;
    }
    if p == w {
        return true;
    }
    p.strip_prefix(w.as_str())
        .and_then(|rest| rest.chars().next())
        .is_some_and(|c| matches!(c, '-' | '_' | '.' | ' '))
}

/// Whether anything in `list` is switched on, so the process list is only
/// read when there is something to look for.
pub fn any_on(list: &[WatchedApp]) -> bool {
    list.iter().any(|a| a.on)
}

/// The names of the watched apps that are open, in the list's order.
pub fn open_among(list: &[WatchedApp], running: &[String]) -> Vec<String> {
    list.iter()
        .filter(|a| a.on && running.iter().any(|p| matches(&a.name, p)))
        .map(|a| a.name.clone())
        .collect()
}

/// What Settings calls an app: its label, else its name.
pub fn label_of(list: &[WatchedApp], name: &str) -> String {
    list.iter()
        .find(|a| a.name == name)
        .map_or_else(|| name.to_string(), |a| a.label.clone())
}

/// The watched apps open right now, oldest first, with when each was first
/// seen open (ms).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Open(Vec<(String, u64)>);

impl Open {
    /// Takes the names open now. True when the set changed.
    pub fn update(&mut self, open: &[String], now: u64) -> bool {
        let before = self.0.len();
        self.0.retain(|(name, _)| open.contains(name));
        let mut changed = self.0.len() != before;
        for name in open {
            if !self.0.iter().any(|(n, _)| n == name) {
                self.0.push((name.clone(), now));
                changed = true;
            }
        }
        changed
    }

    pub fn list(&self) -> &[(String, u64)] {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    #[cfg(test)]
    pub fn has(&self, name: &str) -> bool {
        self.0.iter().any(|(n, _)| n == name)
    }

    #[cfg(test)]
    pub fn since(&self, name: &str) -> Option<u64> {
        self.0.iter().find(|(n, _)| n == name).map(|(_, at)| *at)
    }
}

/// A running app the picker can offer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RunningApp {
    /// The process name in lower case, no ".exe".
    pub name: String,
    pub label: String,
    /// It has a window you can see; the rest only run in the background.
    pub windowed: bool,
}

fn capital(name: &str) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// One entry per process name, apps with a window first, each group by
/// label. `describe` gives a windowed app the name its exe states
/// ("Blender"); it is asked once per app, and only for apps with a window,
/// since reading it opens the exe.
fn arrange(
    procs: &[(u32, String)],
    windowed: &HashSet<u32>,
    own: u32,
    describe: impl Fn(u32) -> Option<String>,
) -> Vec<RunningApp> {
    let mut order: Vec<String> = Vec::new();
    let mut seen: HashMap<String, Option<u32>> = HashMap::new();
    for (pid, exe) in procs {
        // The idle process, System, and this app itself.
        if *pid <= 4 || *pid == own {
            continue;
        }
        let name = stem(exe);
        if name.is_empty() {
            continue;
        }
        let window = windowed.contains(pid).then_some(*pid);
        match seen.get_mut(&name) {
            Some(known) => {
                if known.is_none() {
                    *known = window;
                }
            }
            None => {
                order.push(name.clone());
                seen.insert(name, window);
            }
        }
    }
    let mut out: Vec<RunningApp> = order
        .into_iter()
        .map(|name| {
            let window = seen.get(&name).copied().flatten();
            let label = window
                .and_then(&describe)
                .map(|d| d.trim().to_string())
                .filter(|d| !d.is_empty() && d.chars().count() <= 60);
            RunningApp {
                label: match (label, window) {
                    (Some(l), _) => l,
                    (None, Some(_)) => capital(&name),
                    (None, None) => name.clone(),
                },
                windowed: window.is_some(),
                name,
            }
        })
        .collect();
    out.sort_by(|a, b| {
        b.windowed
            .cmp(&a.windowed)
            .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

/// The apps running now, for the picker: those with a window, and with
/// `background` every other process too. Reads each windowed app's exe for
/// its name, so it takes a moment: call it off the UI thread.
pub fn running(background: bool) -> Vec<RunningApp> {
    let procs = native::processes();
    let windowed = native::windowed_pids();
    let all = arrange(&procs, &windowed, native::own_pid(), |pid| {
        native::description(&native::image_path(pid))
    });
    all.into_iter()
        .filter(|a| background || a.windowed)
        .collect()
}

/// Every running process's exe name, for the watched-apps check.
pub fn running_names() -> Vec<String> {
    let mut names: Vec<String> = native::processes().into_iter().map(|(_, n)| n).collect();
    names.sort_unstable();
    names.dedup();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str, label: &str, on: bool) -> WatchedApp {
        WatchedApp {
            name: name.into(),
            label: label.into(),
            on,
        }
    }

    #[test]
    fn a_name_matches_every_part_of_its_app() {
        for process in [
            "blender",
            "Blender.exe",
            "blender-launcher.exe",
            "blender_crashpad",
            "Blender.app",
            "blender 4.2.exe",
            "blender.bin.exe",
        ] {
            assert!(matches("blender", process), "{process}");
        }
        for process in ["blenderbot.exe", "myblender.exe", "blend.exe", "", "  "] {
            assert!(!matches("blender", process), "{process}");
        }
        assert!(!matches("", "blender.exe"));
        assert!(matches(" Blender ", "BLENDER.EXE"), "case and spaces");
        assert_eq!(stem("OBS64.exe"), "obs64");
        assert_eq!(stem("code"), "code");
    }

    #[test]
    fn only_switched_on_apps_count_as_open() {
        let list = [
            app("blender", "Blender", true),
            app("obs64", "OBS Studio", false),
            app("resolve", "DaVinci Resolve", true),
        ];
        let running: Vec<String> = ["explorer.exe", "obs64.exe", "Blender.exe"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(open_among(&list, &running), ["blender"]);
        assert!(any_on(&list));
        assert!(!any_on(&list[1..2]));
        assert_eq!(label_of(&list, "resolve"), "DaVinci Resolve");
        assert_eq!(label_of(&list, "krita"), "krita");
    }

    #[test]
    fn the_open_set_remembers_when_each_app_opened() {
        let mut open = Open::default();
        assert!(!open.update(&[], 1_000));
        assert!(open.update(&["blender".to_string()], 2_000));
        // Still open: nothing changed, and its time is kept.
        assert!(!open.update(&["blender".to_string()], 9_000));
        assert_eq!(open.since("blender"), Some(2_000));
        assert!(open.update(&["blender".to_string(), "obs64".to_string()], 10_000));
        assert_eq!(
            open.list(),
            [
                ("blender".to_string(), 2_000),
                ("obs64".to_string(), 10_000)
            ]
        );
        assert!(open.update(&["obs64".to_string()], 11_000));
        assert!(!open.has("blender") && open.has("obs64"));
        assert!(open.update(&[], 12_000));
        assert!(open.is_empty());
    }

    #[test]
    fn the_list_is_kept_tidy() {
        let list = tidy(vec![
            app("Blender.exe", "", true),
            app("blender", "Again", false),
            app("  ", "Nothing", true),
            app("obs64", " OBS Studio ", false),
        ]);
        assert_eq!(
            list,
            [
                app("blender", "Blender", true),
                app("obs64", "OBS Studio", false)
            ]
        );
        assert_eq!(defaults(), [app("blender", "Blender", true)]);
        // A stored entry with only a name reads as switched on.
        let read: WatchedApp = serde_json::from_str(r#"{"name":"krita"}"#).unwrap();
        assert_eq!(read, app("krita", "", true));
    }

    #[test]
    fn the_picker_lists_windowed_apps_first() {
        let procs: Vec<(u32, String)> = [
            (0, "[System Process]"),
            (4, "System"),
            (10, "svchost.exe"),
            (20, "Code.exe"),
            (21, "Code.exe"),
            (30, "blender.exe"),
            (40, "Aevaleron.exe"),
            (50, "zed.exe"),
        ]
        .iter()
        .map(|(pid, n)| (*pid, n.to_string()))
        .collect();
        // The second Code process is the one with the window.
        let windowed: HashSet<u32> = [21, 30, 50].into_iter().collect();
        let list = arrange(&procs, &windowed, 40, |pid| match pid {
            21 => Some("Visual Studio Code".to_string()),
            30 => Some(" Blender ".to_string()),
            _ => None,
        });
        let seen: Vec<(&str, &str, bool)> = list
            .iter()
            .map(|a| (a.name.as_str(), a.label.as_str(), a.windowed))
            .collect();
        assert_eq!(
            seen,
            [
                ("blender", "Blender", true),
                ("code", "Visual Studio Code", true),
                ("zed", "Zed", true),
                ("svchost", "svchost", false),
            ]
        );
    }

    #[test]
    fn this_process_is_among_the_running_names() {
        let names = running_names();
        let me = native::image_path(native::own_pid()).to_lowercase();
        assert!(names.iter().any(|n| me.ends_with(&n.to_lowercase())));
    }
}
