//! Time worked: the seconds each kind of agent spent working and each
//! watched app stayed open, today and in total. Kept in the settings store
//! under `agentsTime` as
//! `{"day":"yyyy-mm-dd","today":{"agent:<id>":secs,"app:<name>":secs},"total":{...}}`.
//! Port of Aevalsistant's TimeLog and TimeKeys.
//!
//! Times are milliseconds, handed in by the caller, so the rules can be
//! tested with any clock.

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use super::sessions;

/// A longer gap between two looks is sleep or a stalled app, not work.
pub const MAX_STEP_MS: u64 = 60_000;

pub fn agent_key(id: &str) -> String {
    format!("agent:{id}")
}

pub fn app_key(name: &str) -> String {
    format!("app:{name}")
}

/// Today's date here, as the log's day: "2026-03-01".
pub fn today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TimeLog {
    pub day: String,
    /// Milliseconds per key.
    pub today: BTreeMap<String, u64>,
    pub total: BTreeMap<String, u64>,
    last_tick: Option<u64>,
    /// Something was credited or cleared since the last save.
    dirty: bool,
}

impl TimeLog {
    /// Credits the time since the last look, 60 s at most, to each active
    /// key, once however often it is named. A new day empties today's
    /// table first. Returns the milliseconds each key got.
    pub fn tick(&mut self, now: u64, day: &str, active: &[String]) -> u64 {
        let step = match self.last_tick {
            Some(last) => now.saturating_sub(last).min(MAX_STEP_MS),
            None => 0,
        };
        self.last_tick = Some(now);
        if day != self.day {
            self.day = day.to_string();
            self.dirty |= !self.today.is_empty();
            self.today.clear();
        }
        if step == 0 {
            return 0;
        }
        let mut seen: Vec<&String> = Vec::new();
        for key in active {
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
            *self.today.entry(key.clone()).or_insert(0) += step;
            *self.total.entry(key.clone()).or_insert(0) += step;
            self.dirty = true;
        }
        step
    }

    /// Forgets every time, today's and all.
    pub fn reset(&mut self) {
        self.today.clear();
        self.total.clear();
        self.dirty = true;
    }

    /// True once after a change, for the save that follows it.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::replace(&mut self.dirty, false)
    }

    #[cfg(test)]
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// The stored log was changed by another part of the app (taking over
    /// from Aevalsistant adds its times): this log becomes what is `stored`
    /// now, plus what was credited here since it was last `written`.
    pub fn rebase(&mut self, written: &Value, stored: &Value) {
        let before = TimeLog::from_json(written);
        let mut next = TimeLog::from_json(stored);
        let add = |into: &mut BTreeMap<String, u64>,
                   now: &BTreeMap<String, u64>,
                   then: Option<&BTreeMap<String, u64>>| {
            for (key, ms) in now {
                let had = then.and_then(|t| t.get(key)).copied().unwrap_or(0);
                let gained = ms.saturating_sub(had);
                if gained > 0 {
                    *into.entry(key.clone()).or_insert(0) += gained;
                }
            }
        };
        add(&mut next.total, &self.total, Some(&before.total));
        // Today's gain only counts for the day the stored log is on.
        if self.day == next.day {
            let then = (before.day == self.day).then_some(&before.today);
            add(&mut next.today, &self.today, then);
        }
        next.last_tick = self.last_tick;
        next.dirty = true;
        *self = next;
    }

    /// The log as the store keeps it, in whole seconds.
    pub fn to_json(&self) -> Value {
        let table = |t: &BTreeMap<String, u64>| -> Value {
            let map: Map<String, Value> = t
                .iter()
                .map(|(k, ms)| (k.clone(), json!((ms + 500) / 1000)))
                .collect();
            Value::Object(map)
        };
        json!({ "day": self.day, "today": table(&self.today), "total": table(&self.total) })
    }

    /// Reads what `to_json` wrote. Anything unreadable is left out.
    pub fn from_json(v: &Value) -> TimeLog {
        let table = |key: &str| -> BTreeMap<String, u64> {
            let Some(map) = v.get(key).and_then(Value::as_object) else {
                return BTreeMap::new();
            };
            map.iter()
                .filter_map(|(k, secs)| {
                    let secs = secs.as_f64().filter(|s| s.is_finite() && *s >= 0.0)?;
                    Some((k.clone(), (secs * 1000.0).round() as u64))
                })
                .collect()
        };
        TimeLog {
            day: v
                .get("day")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            today: table("today"),
            total: table("total"),
            last_tick: None,
            dirty: false,
        }
    }
}

/// "Claude Code 2h 5m, Blender 1h 10m": longest first; empty when nothing
/// reached a minute. `label` names a key.
pub fn summary(table: &BTreeMap<String, u64>, label: impl Fn(&str) -> String) -> String {
    let mut rows: Vec<(&String, u64)> = table
        .iter()
        .map(|(k, ms)| (k, *ms))
        .filter(|(_, ms)| *ms >= 60_000)
        .collect();
    rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    rows.iter()
        .map(|(k, ms)| format!("{} {}", label(k), sessions::duration(ms / 1000)))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn each_look_credits_the_time_since_the_last() {
        let mut log = TimeLog::default();
        let active = keys(&["agent:claude", "app:blender", "agent:claude"]);
        // The first look has nothing before it to credit.
        assert_eq!(log.tick(1_000, "2026-03-01", &active), 0);
        assert!(log.today.is_empty() && !log.is_dirty());
        assert_eq!(log.tick(6_000, "2026-03-01", &active), 5_000);
        // Two Claude sessions are one Claude Code working.
        assert_eq!(log.today["agent:claude"], 5_000);
        assert_eq!(log.total["app:blender"], 5_000);
        assert!(log.take_dirty() && !log.take_dirty());
        // Nothing active: the clock moves on and nobody is credited.
        assert_eq!(log.tick(11_000, "2026-03-01", &[]), 5_000);
        assert_eq!(log.today["agent:claude"], 5_000);
        assert!(!log.is_dirty());
    }

    #[test]
    fn a_long_gap_is_sleep_not_work() {
        let mut log = TimeLog::default();
        let active = keys(&["agent:codex"]);
        log.tick(0, "d", &active);
        // The PC slept for eight hours between two looks.
        assert_eq!(log.tick(8 * 60 * 60_000, "d", &active), MAX_STEP_MS);
        assert_eq!(log.today["agent:codex"], 60_000);
        // A clock that went backwards credits nothing.
        assert_eq!(log.tick(1_000, "d", &active), 0);
        assert_eq!(log.total["agent:codex"], 60_000);
    }

    #[test]
    fn a_new_day_starts_today_again_and_keeps_the_total() {
        let mut log = TimeLog::default();
        let active = keys(&["agent:claude"]);
        log.tick(0, "2026-03-01", &active);
        log.tick(30_000, "2026-03-01", &active);
        log.take_dirty();
        // Midnight passed between two looks: today starts from this step.
        assert_eq!(log.tick(35_000, "2026-03-02", &active), 5_000);
        assert_eq!(log.day, "2026-03-02");
        assert_eq!(log.today["agent:claude"], 5_000);
        assert_eq!(log.total["agent:claude"], 35_000);
        // A new day with nothing active still empties today, and is saved.
        log.take_dirty();
        log.tick(40_000, "2026-03-03", &[]);
        assert!(log.today.is_empty() && log.is_dirty());
        log.reset();
        assert!(log.total.is_empty() && log.is_dirty());
    }

    #[test]
    fn the_log_reads_back_from_the_store() {
        let mut log = TimeLog::default();
        log.tick(0, "2026-03-01", &keys(&["agent:claude", "app:blender"]));
        log.tick(
            59_600,
            "2026-03-01",
            &keys(&["agent:claude", "app:blender"]),
        );
        let stored = log.to_json();
        assert_eq!(
            stored,
            json!({
                "day": "2026-03-01",
                "today": { "agent:claude": 60, "app:blender": 60 },
                "total": { "agent:claude": 60, "app:blender": 60 },
            })
        );
        let read = TimeLog::from_json(&stored);
        assert_eq!(read.day, "2026-03-01");
        assert_eq!(read.today["agent:claude"], 60_000);
        assert!(!read.is_dirty());
        // Aevalsistant's time.ini holds fractions; junk is left out.
        let odd = json!({ "day": 3, "today": { "a": 1.4, "b": "x", "c": -2 }, "total": [] });
        let read = TimeLog::from_json(&odd);
        assert_eq!(read.day, "");
        assert_eq!(read.today.len(), 1);
        assert_eq!(read.today["a"], 1_400);
        assert!(read.total.is_empty());
        assert_eq!(TimeLog::from_json(&Value::Null), TimeLog::default());
    }

    #[test]
    fn times_added_to_the_store_by_someone_else_are_kept() {
        let day = "2026-03-01";
        let mut log = TimeLog::default();
        log.tick(0, day, &[]);
        log.tick(60_000, day, &keys(&["agent:claude"]));
        let written = log.to_json();
        assert!(log.take_dirty());
        // Thirty seconds more here, not yet saved.
        log.tick(90_000, day, &keys(&["agent:claude", "app:blender"]));
        // Meanwhile the stored log gained an hour of Codex from elsewhere.
        let stored = json!({
            "day": day,
            "today": { "agent:claude": 60 },
            "total": { "agent:claude": 60, "agent:codex": 3600 },
        });
        log.rebase(&written, &stored);
        assert!(log.is_dirty(), "the sum is still to be saved");
        assert_eq!(
            log.to_json(),
            json!({
                "day": day,
                "today": { "agent:claude": 90, "app:blender": 30 },
                "total": { "agent:claude": 90, "agent:codex": 3600, "app:blender": 30 },
            })
        );
        // The clock carries on from the last look, not from zero.
        assert_eq!(log.tick(100_000, day, &keys(&["agent:codex"])), 10_000);
        // A stored log for another day takes the totals, not today's.
        let mut old = TimeLog::default();
        old.tick(0, "2026-02-28", &[]);
        old.tick(60_000, "2026-02-28", &keys(&["agent:claude"]));
        old.rebase(&Value::Null, &stored);
        assert_eq!(old.day, day);
        assert_eq!(old.today.get("agent:claude"), Some(&60_000));
        assert_eq!(old.total.get("agent:claude"), Some(&120_000));
    }

    #[test]
    fn the_summary_lists_the_longest_first() {
        let mut table = BTreeMap::new();
        table.insert(agent_key("claude"), 125 * 60_000);
        table.insert(app_key("blender"), 70 * 60_000);
        table.insert(agent_key("codex"), 59_000);
        table.insert(app_key("apple"), 70 * 60_000);
        let label = |k: &str| match k {
            "agent:claude" => "Claude Code".to_string(),
            "app:blender" => "Blender".to_string(),
            other => other.to_string(),
        };
        assert_eq!(
            summary(&table, label),
            "Claude Code 2h 5m, app:apple 1h 10m, Blender 1h 10m"
        );
        assert_eq!(summary(&BTreeMap::new(), label), "");
        assert_eq!(today().len(), 10);
    }
}
