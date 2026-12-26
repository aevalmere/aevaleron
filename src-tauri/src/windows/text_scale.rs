//! Text size (design-ux U8, DESIGN Accessibility, D-24). Pages scale their
//! type by `--text-scale`: the Windows text size (Settings, Accessibility,
//! Text size) times the person's own factor, at most 2.5. Rust sends it as
//! `ui:text-scale {scale}` to every window when either changes, and to each
//! page when it says hello. The person's factor is the stored `textScale`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::shell::{AppHandle, Manager};
use serde_json::json;
use windows::core::IInspectable;
use windows::Foundation::TypedEventHandler;
use windows::UI::ViewManagement::UISettings;

use crate::store;

/// The person's own factor: 100% to 200% in steps of 10%.
pub const USER_MIN: f64 = 1.0;
pub const USER_MAX: f64 = 2.0;
/// The effective scale never goes past this.
pub const MAX: f64 = 2.5;

/// A requested factor as kept: 1.0 to 2.0, to one decimal.
pub fn clamp_user(v: f64) -> f64 {
    if !v.is_finite() {
        return USER_MIN;
    }
    (v.clamp(USER_MIN, USER_MAX) * 10.0).round() / 10.0
}

/// What pages apply: the Windows factor times the person's, at most 2.5,
/// to three decimals.
pub fn effective(os: f64, user: f64) -> f64 {
    let os = if os.is_finite() { os.max(1.0) } else { 1.0 };
    ((os * clamp_user(user)).min(MAX) * 1000.0).round() / 1000.0
}

/// Windows' text size as last read, and when.
fn remembered() -> &'static Mutex<Option<(f64, Instant)>> {
    static R: OnceLock<Mutex<Option<(f64, Instant)>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(None))
}

/// How long a read is good for when nothing would say it changed: only
/// while the change event could not be registered. With the event in place
/// (`WATCHED`) a read is good until the event forgets it.
const FRESH: Duration = Duration::from_secs(30);

/// Whether TextScaleFactorChanged is registered, so a change always reaches
/// `invalidate`.
static WATCHED: AtomicBool = AtomicBool::new(false);

/// Whether a read made `age` ago still stands.
fn still_fresh(age: Duration, watched: bool) -> bool {
    watched || age < FRESH
}

/// Windows' text size changed, or may have: the next question reads it.
pub fn invalidate() {
    *remembered().lock() = None;
}

/// Windows' text size, 1.0 to 2.25. Reading it activates a WinRT object,
/// and one open of the bar asks several times, so the answer is remembered
/// until Windows says it changed (`invalidate`).
pub fn os_factor() -> f64 {
    if let Some((v, at)) = *remembered().lock() {
        if still_fresh(at.elapsed(), WATCHED.load(Ordering::Relaxed)) {
            return v;
        }
    }
    let v = read_os_factor();
    *remembered().lock() = Some((v, Instant::now()));
    v
}

/// UISettings.TextScaleFactor, or where Settings writes it when WinRT
/// cannot be reached.
fn read_os_factor() -> f64 {
    ui_settings_factor()
        .or_else(registry_factor)
        .filter(|v| (1.0..=2.25).contains(v))
        .unwrap_or(1.0)
}

fn ui_settings_factor() -> Option<f64> {
    UISettings::new().ok()?.TextScaleFactor().ok()
}

fn registry_factor() -> Option<f64> {
    use winreg::enums::HKEY_CURRENT_USER;
    winreg::RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Accessibility")
        .and_then(|k| k.get_value::<u32, _>("TextScaleFactor"))
        .map(|p| f64::from(p) / 100.0)
        .ok()
}

/// The person's own factor (`settings:get.textScale`), stored as
/// `textScale` (K-08).
pub fn user_factor() -> f64 {
    let stored = store::get()
        .raw("textScale")
        .and_then(|v| v.as_f64())
        .unwrap_or(USER_MIN);
    clamp_user(stored)
}

/// The scale pages apply now.
pub fn scale() -> f64 {
    effective(os_factor(), user_factor())
}

/// `settings:set-text-scale`: stores the person's factor and tells every
/// window. Returns the factor as kept.
pub fn set_user(app: &AppHandle, v: f64) -> f64 {
    let v = clamp_user(v);
    store::get().set_raw("textScale", json!(v));
    broadcast(app);
    v
}

/// `ui:text-scale` to one window (its hello).
pub fn send_to(app: &AppHandle, label: &str) {
    super::emit(app, label, "ui:text-scale", json!({ "scale": scale() }));
}

/// `ui:text-scale` to every window. The open bar's stage grows with the
/// type, so it is placed again.
pub fn broadcast(app: &AppHandle) {
    let s = scale();
    for (label, _) in app.webview_windows() {
        super::emit(app, &label, "ui:text-scale", json!({ "scale": s }));
    }
    super::restage_bar(app);
}

/// Follows the Windows text size: UISettings' TextScaleFactorChanged tells
/// every window; where it cannot be had, a look every 2 s does.
pub fn start_watch(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        // The settings object lives on this thread, which keeps it; the
        // event comes on a pool thread.
        if let Some(_settings) = watch_ui_settings(&app) {
            loop {
                std::thread::park();
            }
        }
        poll(&app);
    });
}

fn watch_ui_settings(app: &AppHandle) -> Option<UISettings> {
    let settings = UISettings::new().ok()?;
    let a = app.clone();
    let changed = TypedEventHandler::<UISettings, IInspectable>::new(move |_, _| {
        invalidate();
        broadcast(&a);
        Ok(())
    });
    settings.TextScaleFactorChanged(&changed).ok()?;
    // From here a change is always told; a read made before this instant
    // is dropped in case one slipped between the read and the registration.
    WATCHED.store(true, Ordering::Relaxed);
    invalidate();
    Some(settings)
}

fn poll(app: &AppHandle) {
    let mut last = read_os_factor();
    loop {
        std::thread::sleep(Duration::from_secs(2));
        let now = read_os_factor();
        if (now - last).abs() > 0.001 {
            last = now;
            invalidate();
            broadcast(app);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_stands_until_told_when_the_event_is_registered() {
        // Watched: an hour-old read is still the answer, so opening the bar
        // never activates the WinRT object again.
        assert!(still_fresh(Duration::from_secs(3600), true));
        // Not watched: it expires, so a change is seen without the event.
        assert!(still_fresh(Duration::from_secs(29), false));
        assert!(!still_fresh(Duration::from_secs(31), false));
    }

    #[test]
    fn the_scale_is_clamped() {
        assert_eq!(effective(2.25, 2.0), MAX);
        assert_eq!(effective(f64::NAN, 1.0), 1.0);
        assert_eq!(clamp_user(1.26), 1.3);
    }
}
