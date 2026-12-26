//! The `agents:*` channels. The notification page says when it is ready, how
//! tall the notification is, where the pointer is, and what was clicked;
//! Settings reads and changes the Agents page, lists the running apps for
//! its picker, reads and resets the time worked, takes and lets go of a
//! hold, calls off a countdown, plays a chime, and replaces Aevalsistant
//! or undoes that. `None` for any other channel, which
//! falls through to the next router.

use serde_json::{json, Value};

use crate::shell::AppHandle;

/// Runs one of Settings' actions (`super::act`) off the IPC thread: they
/// read the process list, other apps' files or the settings file.
async fn blocking(verb: &'static str, p: &Value) -> Value {
    let p = p.clone();
    crate::shell::async_runtime::spawn_blocking(move || super::act(verb, &p))
        .await
        .map_err(|e| e.to_string())
        .unwrap_or_else(|why| json!({ "error": why }))
}

pub async fn route(app: &AppHandle, channel: &str, p: &Value) -> Option<Result<Value, String>> {
    let out = match channel {
        // The page loaded (or reloaded): it gets the notification that is up.
        "agents:ready" => {
            super::send_card(app, &super::prefs(), true);
            json!({ "ok": true })
        }
        "agents:size" => super::page_size(app, p),
        // Sent once at start; the native card always takes the mouse.
        "agents:pass" => super::page_pass(),
        // The card has lifted away: the window may hide.
        "agents:hidden" => super::page_hidden(app),
        // The countdown waits while the pointer is on the card.
        "agents:hover" => {
            let on = p.get("on").and_then(Value::as_bool).unwrap_or(false);
            super::state().lock().hover = on;
            json!({ "ok": true })
        }
        "agents:open" => super::open(p),
        // A right click.
        "agents:dismiss" => {
            super::dismiss();
            json!({ "ok": true })
        }
        "agents:get" => super::snapshot(),
        "agents:set" => {
            let patch = p.clone();
            // Hooks are files in other tools' folders: off the IPC thread.
            // With `do` it is one of the actions below under this channel's
            // name, for a page that may not call them by their own yet.
            crate::shell::async_runtime::spawn_blocking(move || {
                match patch.get("do").and_then(Value::as_str) {
                    Some(verb) => super::act(verb, &patch),
                    None => super::set(&patch),
                }
            })
            .await
            .map_err(|e| e.to_string())
            .unwrap_or_else(|why| json!({ "error": why }))
        }
        "agents:test" => super::test_card(),
        // The apps running now, for the picker: {background?}.
        "agents:apps" => blocking("apps", p).await,
        // Adds, changes or removes a watched app: {name, label?, on?, remove?}.
        "agents:watch" => blocking("watch", p).await,
        // The time worked, and forgetting it.
        "agents:time" => super::act("time", p),
        "agents:time-reset" => blocking("timeReset", p).await,
        // Lets go of an agent's hold: {key}.
        "agents:release" => blocking("release", p).await,
        // Calls off a sleep, restart or shutdown that is counting down.
        "agents:cancel" => super::act("cancel", p),
        // "Keep awake now" in Settings: a hold in the person's own name,
        // {minutes?, reason?}; 0 or no minutes holds until released.
        "agents:awake" => blocking("awake", p).await,
        // Plays a chime, for trying a style or a volume:
        // {needsYou?, style?, volume?}.
        "agents:chime" => super::act("chime", p),
        // L4: what of Aevalsistant is on this PC, and replacing it with
        // this app, step by step (`takeover`).
        "agents:takeover-status" => super::takeover::status().await,
        "agents:takeover" => super::takeover::run().await,
        // Puts back what the takeover changed, from the note it left.
        "agents:takeover-undo" => super::takeover::undo().await,
        _ => return None,
    };
    Some(Ok(out))
}
