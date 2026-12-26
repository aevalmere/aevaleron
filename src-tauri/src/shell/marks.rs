//! Moments of the start, in milliseconds since the process began: when the
//! tray icon was there, when the shortcuts were live. The smoke run prints
//! them (`trayMs`, `hotkeyReadyMs`), so a change that puts work in front of
//! either shows up as a number.

use std::sync::OnceLock;
use std::time::Instant;

use parking_lot::Mutex;

static START: OnceLock<Instant> = OnceLock::new();
static MARKS: Mutex<Vec<(&'static str, u64)>> = parking_lot::const_mutex(Vec::new());

/// The process began. Call first thing; later calls change nothing.
pub fn begin() {
    let _ = START.set(Instant::now());
}

/// Records `name` as happening now. The first time counts.
pub fn set(name: &'static str) {
    let Some(start) = START.get() else {
        return;
    };
    let ms = start.elapsed().as_millis() as u64;
    let mut marks = MARKS.lock();
    if !marks.iter().any(|(n, _)| *n == name) {
        marks.push((name, ms));
    }
}

/// When `name` happened, if it has.
pub fn get(name: &str) -> Option<u64> {
    MARKS.lock().iter().find(|(n, _)| *n == name).map(|m| m.1)
}
