//! Holds: an agent asking to keep the computer awake past its own turn,
//! for work that keeps running after it (a render, a build, a download).
//! `Aevaleron.exe --awake 2h "render"` takes one and `--awake off` lets it
//! go. Port of Aevalsistant's Hold and AwakeHolds.
//!
//! Times are milliseconds since the Unix epoch, handed in by the caller.

use super::sessions;

/// An open-ended hold is let go after a day, in case nobody releases it.
pub const LONGEST_MS: u64 = 24 * 60 * 60_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hold {
    /// Who holds it: the agent process, else the folder it ran in.
    pub key: String,
    /// The project, as the tray names it.
    pub label: String,
    pub reason: String,
    pub since: u64,
    /// None: until released, or a day at most.
    pub until: Option<u64>,
    pub pid: u32,
    pub pid_start: u64,
}

/// The key a hold is kept under: the agent process and when it started,
/// so a recycled pid is another holder; without a process, the folder.
pub fn key_for(pid: u32, pid_start: u64, pwd: &str) -> String {
    if pid != 0 {
        format!("pid:{pid}:{pid_start}")
    } else {
        format!("cwd:{}", pwd.to_lowercase())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Holds(Vec<Hold>);

impl Holds {
    pub fn all(&self) -> &[Hold] {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// A new hold takes the place of the same holder's last one.
    pub fn add(&mut self, hold: Hold) {
        self.0.retain(|h| h.key != hold.key);
        self.0.push(hold);
    }

    /// True when there was one to let go.
    pub fn release(&mut self, key: &str) -> bool {
        let before = self.0.len();
        self.0.retain(|h| h.key != key);
        self.0.len() != before
    }

    /// True when there were any.
    pub fn clear(&mut self) -> bool {
        let any = !self.0.is_empty();
        self.0.clear();
        any
    }

    /// Drops holds that ran out, open-ended ones past a day, and those
    /// whose agent has exited. True when any went.
    pub fn sweep(&mut self, now: u64, alive: impl Fn(&Hold) -> bool) -> bool {
        let before = self.0.len();
        self.0.retain(|h| {
            let over = match h.until {
                Some(until) => until <= now,
                None => now.saturating_sub(h.since) > LONGEST_MS,
            };
            !over && (h.pid == 0 || alive(h))
        });
        self.0.len() != before
    }
}

/// "1h 59m left", or "until released".
pub fn left_text(h: &Hold, now: u64) -> String {
    match h.until {
        Some(until) => format!(
            "{} left",
            sessions::duration(until.saturating_sub(now) / 1000)
        ),
        None => "until released".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: u64 = 60_000;

    fn hold(key: &str, since: u64, minutes: Option<u64>, pid: u32) -> Hold {
        Hold {
            key: key.into(),
            label: "rover".into(),
            reason: "render".into(),
            since,
            until: minutes.map(|m| since + m * MIN),
            pid,
            pid_start: 7,
        }
    }

    #[test]
    fn a_hold_is_keyed_by_its_process_else_its_folder() {
        assert_eq!(key_for(41, 9, "C:\\Code\\Rover"), "pid:41:9");
        assert_eq!(key_for(0, 0, "C:\\Code\\Rover"), "cwd:c:\\code\\rover");
        // The same pid started at another time is another agent.
        assert_ne!(key_for(41, 9, ""), key_for(41, 10, ""));
    }

    #[test]
    fn a_new_hold_replaces_the_same_holders_last() {
        let mut holds = Holds::default();
        holds.add(hold("pid:1:7", 0, Some(30), 1));
        holds.add(hold("cwd:c:\\x", 0, None, 0));
        holds.add(hold("pid:1:7", 5 * MIN, Some(120), 1));
        assert_eq!(holds.all().len(), 2);
        assert_eq!(holds.all()[1].until, Some(125 * MIN));
        assert!(holds.release("pid:1:7"));
        assert!(!holds.release("pid:1:7"), "nothing left to release");
        assert!(holds.clear());
        assert!(holds.is_empty() && !holds.clear());
    }

    #[test]
    fn holds_end_at_their_time_after_a_day_or_with_their_agent() {
        let mut holds = Holds::default();
        holds.add(hold("timed", 0, Some(30), 0));
        holds.add(hold("open", 0, None, 0));
        holds.add(hold("agent", 0, None, 5));
        assert!(!holds.sweep(29 * MIN, |_| true), "nothing is due yet");
        // The timed one runs out at its minute, not before.
        assert!(holds.sweep(30 * MIN, |_| true));
        let keys = |h: &Holds| h.all().iter().map(|x| x.key.clone()).collect::<Vec<_>>();
        assert_eq!(keys(&holds), ["open", "agent"]);
        // The agent exited: its hold goes; one with no process is not asked.
        assert!(holds.sweep(31 * MIN, |h| h.pid != 5));
        assert_eq!(keys(&holds), ["open"]);
        // An open-ended hold lasts a day at most.
        assert!(!holds.sweep(LONGEST_MS, |_| true));
        assert!(holds.sweep(LONGEST_MS + 1, |_| true));
        assert!(holds.is_empty());
    }

    #[test]
    fn the_tray_says_how_long_is_left() {
        let h = hold("k", 0, Some(120), 0);
        assert_eq!(left_text(&h, MIN), "1h 59m left");
        assert_eq!(left_text(&h, 119 * MIN + 30_000), "under a minute left");
        assert_eq!(left_text(&hold("k", 0, None, 0), MIN), "until released");
    }
}
