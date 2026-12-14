//! What makes a task quick, and the tools that came with it.
//!
//! - **One Claude Code process for the task** ([`Ctx::warm`],
//!   [`Ctx::try_session`]): it starts as the run begins, boots while the
//!   screen is read, and each turn sends only what it has not seen.
//! - **Several steps a turn** ([`Ctx::execute`], [`Ctx::run_steps`]): a
//!   `batch`, or a tool that is several steps (`navigate`, the tab tools).
//!   Every step still goes through the gate by itself; only the reads of
//!   the window between them are dropped.
//! - The tools the run loop's own `dispatch` does not hold: tabs, window
//!   size, the file picker, recordings.

use super::*;

use crate::agent::describe::paths_of;
use crate::agent::gate::has_state;
use crate::agent::media;
use crate::agent::tools::batch_calls;
use crate::llm::cli::{self, Part};

/// A kept process is replaced once this much has gone into it: it holds
/// every earlier read of the window in full, which a fresh one does not.
const SESSION_CHARS: usize = 400_000;
/// What a screenshot counts as against [`SESSION_CHARS`].
const IMAGE_CHARS: usize = 6000;
/// The most frames one recording keeps.
const FRAMES_MAX: usize = 80;
/// Each frame of an exported recording shows this long, in 1/100 s.
const FRAME_CS: u16 = 80;
/// `open` waits this long for a window to appear or change.
const OPEN_WAIT_MS: u64 = 1500;

const NEW_WINDOW: &str = "Not executed: a window opened before this step. Read it first.";
const AFTER_SKIP: &str = "Not executed: the user skipped the step before it.";
const NO_PICKER: &str = "no file picker is open; click the upload button first so it opens, \
then call file_upload";
const NO_FRAMES: &str = "nothing was recorded; call gif_creator start_recording first";
const GIF_ACTIONS: &str = "gif_creator needs action: start_recording, stop_recording, export \
or clear";

/// Programs whose windows `navigate` drives through the address bar.
const BROWSERS: [&str; 11] = [
    "chrome",
    "msedge",
    "firefox",
    "brave",
    "opera",
    "vivaldi",
    "arc",
    "zen",
    "chromium",
    "librewolf",
    "thorium",
];

impl Ctx {
    /// Starts Claude Code for this task's turns, and a second one for
    /// automatic mode's check, when the run is on the Claude CLI. Both boot
    /// while the first read of the screen is taken. Must run inside the
    /// runtime.
    pub(super) fn warm(&self) {
        let (active, model, use_tools) =
            self.st(|s| (s.active.clone(), s.model.clone(), s.use_tools));
        if use_tools {
            return;
        }
        let llm = &self.a.llm;
        let session = llm.cli_session(&active, &model, &system_prompt(false), true);
        let reviewer = match self.settings().auto && session.is_some() {
            true => llm.cli_session(&active, &model, auto::SYSTEM, true),
            false => None,
        };
        self.st(|s| {
            s.session = session;
            s.reviewer = reviewer;
            s.sent = 0;
            s.session_chars = 0;
        });
    }

    /// One turn through the kept process: only the messages it has not
    /// seen go in. `None` when there is no usable session, or it failed in
    /// a way another process may not: the turn then goes the ordinary way,
    /// with the whole conversation.
    pub(super) async fn try_session(&self) -> Option<Result<Turn, ApiError>> {
        if self.st(|s| s.session.is_some() && s.session_chars > SESSION_CHARS) {
            let (active, model) = self.st(|s| (s.active.clone(), s.model.clone()));
            let llm = &self.a.llm;
            let fresh = llm.cli_session(&active, &model, &system_prompt(false), true);
            self.st(|s| {
                s.session = fresh;
                s.sent = 0;
                s.session_chars = 0;
            });
        }
        let (session, total, parts) = self.st(|s| {
            let session = s.session.clone().filter(|x| x.usable());
            if session.is_none() {
                s.session = None;
            }
            let session = session?;
            let total = s.messages.len();
            let parts = match s.sent {
                // A process that has seen nothing gets the conversation so
                // far, older reads of the window collapsed.
                0 => cli::render(&json!({ "messages": wire_messages(&s.messages) })).parts,
                n => cli::flat(&s.messages[n.min(total)..]),
            };
            Some((session, total, parts))
        })?;
        let parts = match parts.is_empty() {
            true => vec![Part::Text("Go on.".into())],
            false => parts,
        };
        let size: usize = parts
            .iter()
            .map(|p| match p {
                Part::Text(t) => t.len(),
                Part::Image(_) => IMAGE_CHARS,
            })
            .sum();
        let cancel = self.r.cancel.child_token();
        let t0 = Instant::now();
        let limit = tokio::time::sleep(Duration::from_millis(NATIVE_TURN_MS));
        let said = tokio::select! {
            said = session.turn(&parts, &cancel) => said,
            _ = limit => {
                cancel.cancel();
                let secs = NATIVE_TURN_MS / 1000;
                let slow = format!("the model took over {secs} seconds to answer");
                Err(ApiError::http(408, slow))
            }
        };
        match said {
            Ok(said) => {
                self.st(|s| {
                    s.sent = total;
                    s.session_chars += size + said.text.len();
                    let u = &mut s.usage;
                    u.calls += 1;
                    if u.ttft_ms == 0 {
                        u.ttft_ms = t0.elapsed().as_millis() as u64;
                    }
                    u.prompt += said.prompt;
                    u.completion += said.completion;
                });
                let turn = Turn {
                    content: said.text,
                    ..Turn::default()
                };
                Some(Ok(turn))
            }
            Err(e) => {
                self.st(|s| {
                    s.session = None;
                    s.sent = 0;
                });
                // Stopped, too slow, not signed in, over the plan's limit:
                // a new process would say the same.
                let own = e.is_abort() || matches!(e.status, Some(401 | 408 | 429));
                own.then_some(Err(e))
            }
        }
    }

    /// Automatic mode's check through its kept process. `None` when there
    /// is none or it did not answer: the ordinary call then asks.
    pub(super) async fn review_kept(&self, user: &str) -> Option<String> {
        let reviewer = self.st(|s| s.reviewer.clone()).filter(|r| r.usable())?;
        let cancel = self.r.cancel.child_token();
        let limit = Duration::from_millis(auto::REVIEW_TIMEOUT_MS);
        let parts = [Part::Text(user.to_string())];
        let asked = tokio::time::timeout(limit, reviewer.turn(&parts, &cancel)).await;
        match asked {
            Ok(Ok(said)) => {
                self.st(|s| {
                    s.usage.calls += 1;
                    s.usage.prompt += said.prompt;
                    s.usage.completion += said.completion;
                });
                Some(said.text)
            }
            _ => {
                cancel.cancel();
                self.st(|s| s.reviewer = None);
                None
            }
        }
    }

    /// One call from the model: a single step, or several run in order.
    pub(super) async fn execute(&self, call: &Call) -> Outcome {
        let calls = match call.name.as_str() {
            "batch" => match batch_calls(&call.args, &call.id) {
                Ok(calls) => calls,
                Err(problem) => {
                    let row = json!({
                        "kind": "action",
                        "text": format!("Several steps: {problem}"),
                        "state": "failed",
                        "error": problem,
                    });
                    self.row(row);
                    return Outcome::failed(format!("Error: {problem}."));
                }
            },
            _ => vec![call.clone()],
        };
        let mut steps = Vec::new();
        for c in calls {
            match self.expand(&c).await {
                Some(list) => steps.extend(list),
                None => steps.push(c),
            }
        }
        match steps.as_slice() {
            [one] => self.execute_one(one, false).await,
            _ => self.run_steps(&steps).await,
        }
    }

    async fn in_browser(&self) -> bool {
        let app = self.app_name(&self.target()).await.to_lowercase();
        BROWSERS.contains(&app.as_str())
    }

    /// `navigate` and the tab tools as the keys and typing a person would
    /// use. Each of those is then an ordinary step: the gate reads it, the
    /// trail shows it, and it asks where a key or a link would.
    async fn expand(&self, call: &Call) -> Option<Vec<Call>> {
        let a = &call.args;
        let step = |n: usize, name: &str, mut args: Value| {
            args["consequential"] = json!(a["consequential"] == true);
            if truthy(&a["reason"]) {
                args["reason"] = a["reason"].clone();
            }
            Call {
                id: format!("{}_{n}", call.id),
                name: name.to_string(),
                args,
            }
        };
        let key = |n: usize, keys: &str| step(n, "key", json!({ "text": keys }));
        let url = js_string(&a["url"]).trim().to_string();
        match call.name.as_str() {
            "navigate" => {
                match url.to_lowercase().as_str() {
                    "back" => return Some(vec![key(1, "alt+left")]),
                    "forward" => return Some(vec![key(1, "alt+right")]),
                    // `dispatch` says what is missing.
                    "" => return None,
                    _ => {}
                }
                if !self.in_browser().await {
                    let schemed = url.contains("://") || url.starts_with("mailto:");
                    let target = match schemed {
                        true => url,
                        false => format!("https://{url}"),
                    };
                    return Some(vec![step(1, "open", json!({ "target": target }))]);
                }
                let typed = step(2, "type", json!({ "text": url }));
                Some(vec![key(1, "ctrl+l"), typed, key(3, "enter")])
            }
            "tabs_create" => {
                let mut steps = vec![key(1, "ctrl+t")];
                if !url.is_empty() {
                    steps.push(step(2, "type", json!({ "text": url })));
                    steps.push(key(3, "enter"));
                }
                Some(steps)
            }
            "tabs_close" => {
                let mut steps = Vec::new();
                if let Some(r) = arg_ref(a) {
                    steps.push(step(1, "left_click", json!({ "ref": r })));
                }
                steps.push(key(2, "ctrl+w"));
                Some(steps)
            }
            _ => None,
        }
    }

    /// Several steps with no model turn between them. Each goes through
    /// the gate as it would alone. Only the last is followed by a read of
    /// the window: the ones before it wait for the window to settle and go
    /// on. A failure, a takeover, or a window that opens on the way ends
    /// them there, and the result then carries a fresh read.
    async fn run_steps(&self, steps: &[Call]) -> Outcome {
        let mut lines: Vec<String> = Vec::new();
        let mut shorts: Vec<String> = Vec::new();
        let mut out = Outcome::default();
        let mut skip: Option<&str> = None;
        // The window changed since the model last saw it read.
        let mut stale = false;
        for (i, step) in steps.iter().enumerate() {
            if self.ended() {
                return Outcome::text("Stopped.");
            }
            let n = i + 1;
            if skip.is_none() && self.st(|s| s.paused) {
                self.wait_while_paused().await;
                if self.ended() {
                    return Outcome::text("Stopped.");
                }
                self.st(|s| s.taken_over = true);
            }
            if skip.is_none() && self.st(|s| s.taken_over) {
                skip = Some(TAKEN_OVER);
            }
            if let Some(why) = skip {
                lines.push(format!("{n}. {}: {why}", step.name));
                continue;
            }
            let last = n == steps.len();
            let res = self.execute_one(step, !last).await;
            if self.ended() {
                return Outcome::text("Stopped.");
            }
            lines.push(format!("{n}. {}: {}", step.name, res.text));
            let short = res.summary.clone().unwrap_or_else(|| cut(&res.text, 80));
            shorts.push(format!("{n}. {}: {short}", step.name));
            stale = res.stale || (stale && !res.observed);
            if res.image.is_some() {
                out.image = res.image;
            }
            if res.failed {
                out.failed = true;
                skip = Some(NOT_RUN);
            } else if res.halt {
                skip = Some(match res.text == SKIPPED {
                    true => AFTER_SKIP,
                    false => NEW_WINDOW,
                });
            }
        }
        if stale {
            let o = self.observe(&self.target(), false).await;
            lines.push(format!("\n{}", o.text));
            shorts.push(o.summary);
            out.image = o.image.or(out.image);
        }
        out.text = lines.join("\n");
        out.summary = Some(cut(&shorts.join(" "), 600));
        out.observed = true;
        out
    }

    /// A frame of the target window for the recording, when one is on.
    pub(super) async fn keep_frame(&self) {
        if !self.st(|s| s.recording && s.frames.len() < FRAMES_MAX) {
            return;
        }
        let args = json!({ "windowHandle": self.target(), "maxEdge": 800 });
        if let Ok(shot) = self.op("screenshot", args).await {
            if let Some(url) = shot["dataUrl"].as_str() {
                self.st(|s| s.frames.push(url.to_string()));
            }
        }
    }

    /// The window in front: its handle and title.
    pub(super) async fn front(&self) -> (Value, String) {
        let fg = self.op("foregroundWindow", json!({})).await.ok();
        match fg.filter(Value::is_object) {
            Some(w) => (w["handle"].clone(), js_string(&w["title"])),
            None => (Value::Null, String::new()),
        }
    }

    /// After `open`: waits until a window comes to the front or the one in
    /// front changes its title (a new tab), instead of a fixed second and
    /// a half. A window that came to the front becomes the target, so the
    /// read that follows is of what was opened: its app's name is
    /// returned.
    pub(super) async fn opened(&self, before: (Value, String)) -> Option<String> {
        let until = Instant::now() + Duration::from_millis(OPEN_WAIT_MS);
        loop {
            self.wait_or_stop(120).await;
            if self.ended() {
                return None;
            }
            let fg = self.op("foregroundWindow", json!({})).await.ok();
            if let Some(w) = fg.filter(Value::is_object) {
                let handle = w["handle"].clone();
                if truthy(&handle) && handle != before.0 {
                    // Aevaleron's own windows are never the target.
                    if self.a.host.own_focused().await.is_some() {
                        return None;
                    }
                    let name = app_label(&w);
                    let key = text_of(&handle);
                    self.st(|s| {
                        s.target = handle;
                        s.titles.insert(key, name.clone());
                    });
                    return Some(name);
                }
                if js_string(&w["title"]) != before.1 {
                    return None;
                }
            }
            if Instant::now() > until {
                return None;
            }
        }
    }

    /// The tools `dispatch` hands on.
    pub(super) async fn dispatch_more(
        &self,
        call: &Call,
        read_win: &Value,
    ) -> Result<Done, DeskError> {
        let a = &call.args;
        match call.name.as_str() {
            "tabs_context" => {
                let args = json!({ "windowHandle": read_win, "filter": "interactive" });
                let tree = self.op("readTree", args).await?;
                let tabs: Vec<String> = nodes_of(&tree)
                    .iter()
                    .filter(|n| n["role"] == "tabitem")
                    .map(|n| {
                        let mark = match has_state(n, "selected") {
                            true => " [selected]",
                            false => "",
                        };
                        let name = quote(&js_string(&n["name"]), 80);
                        format!("{} {name}{mark}", text_of(&n["ref"]))
                    })
                    .collect();
                if tabs.is_empty() {
                    return Ok(Done::text("No tabs in this window."));
                }
                Ok(Done::text(redact(&tabs.join("\n"))))
            }
            "resize_window" => {
                let handle = or_value(&a["handle"], &self.target());
                let args = json!({
                    "handle": handle,
                    "width": a["width"],
                    "height": a["height"],
                });
                let r = self.op("resizeWindow", args).await?;
                let (w, h) = (text_of(&r["width"]), text_of(&r["height"]));
                Ok(Done::changed(format!("Resized to {w} by {h}.")))
            }
            "file_upload" => self.file_upload(a).await,
            "gif_creator" => self.gif_creator(a).await,
            "navigate" => Err(bad_args("navigate needs url: an address, back or forward")),
            other => Err(bad_args(&format!("unknown tool {other}"))),
        }
    }

    /// Fills the open file picker's File name box with the paths and
    /// confirms it. The picker is a window of its own, so the agent sees
    /// it; the page's upload button opened it in an earlier step.
    async fn file_upload(&self, a: &Value) -> Result<Done, DeskError> {
        let paths = paths_of(a);
        if paths.is_empty() {
            return Err(bad_args("file_upload needs paths"));
        }
        for p in &paths {
            let path = std::path::Path::new(p);
            if !path.is_absolute() || !path.is_file() {
                return Err(DeskError::new("NOT_FOUND", format!("no file at {p}")));
            }
        }
        let fg = self.op("foregroundWindow", json!({})).await?;
        if fg["className"] != "#32770" {
            return Err(DeskError::new("NOT_FOUND", NO_PICKER));
        }
        let handle = fg["handle"].clone();
        // One path goes in as it is; several each in quotes.
        let text = match paths.as_slice() {
            [one] => one.clone(),
            many => {
                let quoted: Vec<String> = many.iter().map(|p| format!("\"{p}\"")).collect();
                quoted.join(" ")
            }
        };
        let find = json!({ "query": "File name", "windowHandle": handle, "limit": 5 });
        let found = self.op("find", find).await.ok();
        let field = found.as_ref().and_then(|f| {
            let boxes = nodes_of(f).iter();
            let mut boxes = boxes.filter(|n| n["role"] == "edit" || n["role"] == "combobox");
            boxes.next().map(|n| n["ref"].clone())
        });
        if self.ended() {
            return Err(stopped());
        }
        match field {
            Some(r) => {
                let args = json!({ "ref": r, "value": text });
                self.op("setValue", args).await?;
            }
            // The box has the keyboard when the picker opens.
            None => {
                let args = json!({ "text": text, "windowHandle": handle });
                self.op("type", args).await?;
            }
        }
        if self.ended() {
            return Err(stopped());
        }
        let enter = json!({ "keys": "enter", "repeat": 1, "windowHandle": handle });
        self.op("key", enter).await?;
        let n = paths.len();
        let files = if n == 1 { "file" } else { "files" };
        Ok(Done::changed(format!("Gave the picker {n} {files}.")))
    }

    async fn gif_creator(&self, a: &Value) -> Result<Done, DeskError> {
        match js_string(&a["action"]).as_str() {
            "start_recording" => {
                self.st(|s| s.recording = true);
                self.keep_frame().await;
                Ok(Done::text("Recording: a frame is kept after each action."))
            }
            "stop_recording" => {
                self.keep_frame().await;
                let n = self.st(|s| {
                    s.recording = false;
                    s.frames.len()
                });
                Ok(Done::text(format!(
                    "Stopped. {n} frames; export saves them."
                )))
            }
            "clear" => {
                self.st(|s| {
                    s.recording = false;
                    s.frames.clear();
                });
                Ok(Done::text("Recording cleared."))
            }
            "export" => {
                let frames = self.st(|s| s.frames.clone());
                if frames.is_empty() {
                    return Err(bad_args(NO_FRAMES));
                }
                let name = media::gif_name(&js_string(&a["filename"]));
                let path = media::pictures_dir().join(name);
                let to = path.clone();
                let write = move || media::write_gif(&frames, &to, FRAME_CS);
                let made = tokio::task::spawn_blocking(write).await;
                let made =
                    made.unwrap_or_else(|_| Err("the recording could not be written".into()));
                match made {
                    Ok(n) => {
                        let at = path.display();
                        Ok(Done::text(format!("Saved {n} frames to {at}.")))
                    }
                    Err(e) => Err(DeskError::new("FAILED", e)),
                }
            }
            _ => Err(bad_args(GIF_ACTIONS)),
        }
    }
}
