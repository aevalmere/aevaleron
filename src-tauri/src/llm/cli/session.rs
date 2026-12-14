//! One Claude Code process kept for a whole task, instead of one per turn.
//!
//! A turn through a fresh `claude -p` costs about 1.7 s to start the
//! program and, after the model has answered, another 1.6 s while the CLI
//! does its own end-of-turn work before it prints `result` (measured on
//! 2.1.337, a 30-token answer: 4.5 to 5 s a turn, of which the model is
//! about 1.2 s). A kept process starts once, holds the conversation itself
//! (so each turn sends only what is new, and the provider's prompt cache
//! covers the rest), and a turn ends the moment the model's message stops:
//! the next message goes in without waiting for `result`, which the CLI
//! then prints at once.
//!
//! Locked down exactly as a single run is ([`super::args::claude_args`]):
//! no tools, no MCP servers, nothing saved, a scratch folder. The process
//! sits in a kill-on-close job, so dropping the session ends it.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio_util::sync::CancellationToken;

use super::args;
use super::find;
use super::input::Part;
use super::run::{classify, command, spawn_error, work_dir, Job};
use crate::llm::errors::ApiError;
use crate::llm::provider::Provider;
use crate::llm::settings::Active;

/// The most stderr kept for an error's text.
const STDERR_CAP: usize = 16 * 1024;

/// One answer from the session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Said {
    pub text: String,
    /// Tokens in (cached ones included) and out, as the CLI reported them.
    pub prompt: u64,
    pub completion: u64,
}

struct Live {
    child: Child,
    stdin: ChildStdin,
    out: BufReader<ChildStdout>,
    /// A system prompt too long for the command line: it leads the first
    /// message.
    lead: Option<String>,
    /// Turns that ended when the model stopped, whose `result` line has
    /// not been read yet.
    owed: u32,
    notes: Vec<String>,
    // Last: the job ends the process after the pipes above are closed.
    _job: Job,
}

/// A kept Claude Code process.
pub struct Session {
    live: tokio::sync::Mutex<Live>,
    stderr: Arc<parking_lot::Mutex<Vec<u8>>>,
    /// A turn failed or was cut short: the process is mid-answer or gone,
    /// so nothing more is sent to it.
    broken: AtomicBool,
}

fn count(v: &Value) -> u64 {
    v.as_u64().unwrap_or(0)
}

impl Session {
    /// Starts the process now, so it boots while the caller gets its first
    /// message ready. Must run inside the runtime. `active.key` is the
    /// program's path, as for a single run.
    pub fn start(
        active: &Active,
        model: &str,
        system: &str,
        fast: bool,
    ) -> Result<Session, ApiError> {
        let provider = Provider::ClaudeCli;
        let launch = find::launch(Path::new(active.key.trim()))?;
        let (argv, lead) = args::claude_args(model, fast, system);
        let dir = work_dir(provider).map_err(|e| spawn_error(provider, &e))?;
        let mut cmd = command(&launch, &argv);
        cmd.current_dir(&dir);
        for (k, v) in args::claude_env() {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().map_err(|e| spawn_error(provider, &e))?;
        let job = Job::new();
        job.assign(&child);
        let gone = || ApiError::other("Claude Code started without its pipes");
        let stdin = child.stdin.take().ok_or_else(gone)?;
        let out = child.stdout.take().ok_or_else(gone)?;
        let stderr = Arc::new(parking_lot::Mutex::new(Vec::new()));
        if let Some(mut e) = child.stderr.take() {
            let kept = stderr.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                while let Ok(n) = e.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let mut said = kept.lock();
                    said.extend_from_slice(&buf[..n]);
                    if said.len() > STDERR_CAP {
                        let cut = said.len() - STDERR_CAP;
                        said.drain(..cut);
                    }
                }
            });
        }
        let live = Live {
            child,
            stdin,
            out: BufReader::new(out),
            lead,
            owed: 0,
            notes: Vec::new(),
            _job: job,
        };
        Ok(Session {
            live: tokio::sync::Mutex::new(live),
            stderr,
            broken: AtomicBool::new(false),
        })
    }

    /// Whether another turn can be sent.
    pub fn usable(&self) -> bool {
        !self.broken.load(Ordering::SeqCst)
    }

    fn failure(&self, live: &Live, exit: Option<i32>, said: &str) -> ApiError {
        let notes = live.notes.join("\n");
        let err = String::from_utf8_lossy(&self.stderr.lock()).into_owned();
        classify(Provider::ClaudeCli, exit, &[said, &notes, &err])
    }

    /// Sends `parts` as the next message and returns the answer as soon as
    /// the model has finished it. A cancel, a failure or the process ending
    /// leaves the session unusable.
    pub async fn turn(&self, parts: &[Part], cancel: &CancellationToken) -> Result<Said, ApiError> {
        let mut live = self.live.lock().await;
        // Unusable until this turn ends cleanly.
        if self.broken.swap(true, Ordering::SeqCst) {
            return Err(ApiError::http(500, "the Claude Code session has ended"));
        }
        let lead = live.lead.take();
        let line = args::claude_line(lead.as_deref(), parts);
        let wrote = async {
            live.stdin.write_all(&line).await?;
            live.stdin.flush().await
        };
        if wrote.await.is_err() {
            return Err(self.ended(&mut live).await);
        }
        let mut said = Said::default();
        let mut started = false;
        let mut buf: Vec<u8> = Vec::new();
        loop {
            buf.clear();
            let read = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(ApiError::abort()),
                r = live.out.read_until(b'\n', &mut buf) => r,
            };
            if !matches!(read, Ok(n) if n > 0) {
                return Err(self.ended(&mut live).await);
            }
            let text = String::from_utf8_lossy(&buf);
            let text = text.trim();
            if !text.starts_with('{') {
                continue;
            }
            let Ok(obj) = serde_json::from_str::<Value>(text) else {
                continue;
            };
            match obj["type"].as_str().unwrap_or_default() {
                "stream_event" => {
                    let e = &obj["event"];
                    match e["type"].as_str().unwrap_or_default() {
                        "message_start" => {
                            started = true;
                            let u = &e["message"]["usage"];
                            said.prompt = count(&u["input_tokens"])
                                + count(&u["cache_creation_input_tokens"])
                                + count(&u["cache_read_input_tokens"]);
                        }
                        "content_block_delta" if e["delta"]["type"] == "text_delta" => {
                            said.text
                                .push_str(e["delta"]["text"].as_str().unwrap_or_default());
                        }
                        "message_delta" => {
                            said.completion = count(&e["usage"]["output_tokens"]);
                        }
                        "message_stop" if started => {
                            live.owed += 1;
                            self.broken.store(false, Ordering::SeqCst);
                            return Ok(said);
                        }
                        _ => {}
                    }
                }
                "assistant" => {
                    let error = obj["error"].as_str();
                    if let Some(e) = error.or_else(|| obj["message"]["error"].as_str()) {
                        live.notes.push(e.to_string());
                    }
                }
                "result" => {
                    let failed = obj["is_error"] == true
                        || obj["subtype"].as_str().is_some_and(|s| s != "success");
                    if failed {
                        let why = obj["result"].as_str().unwrap_or_default();
                        return Err(self.failure(&live, None, why));
                    }
                    // An earlier turn's, printed once this one was sent.
                    if live.owed > 0 {
                        live.owed -= 1;
                        continue;
                    }
                    // This turn's own, from a CLI that streamed nothing.
                    if said.text.is_empty() {
                        said.text = obj["result"].as_str().unwrap_or_default().to_string();
                    }
                    self.broken.store(false, Ordering::SeqCst);
                    return Ok(said);
                }
                _ => {}
            }
        }
    }

    /// The process closed its output: why, as the app's error.
    async fn ended(&self, live: &mut Live) -> ApiError {
        let wait = tokio::time::timeout(Duration::from_secs(2), live.child.wait());
        let exit = match wait.await {
            Ok(Ok(status)) => status.code(),
            _ => None,
        };
        self.failure(live, exit, "")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAKE: &str = include_str!("fake_cli.js");

    /// The fake CLI as the program to run, or `None` (the test is skipped)
    /// where node is not installed. CI has it.
    fn fake(name: &str) -> Option<Active> {
        let dir = std::env::temp_dir()
            .join("aevaleron-cli-tests")
            .join(format!("kept-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake-cli.js");
        std::fs::write(&script, FAKE).unwrap();
        if find::launch(&script).is_err() {
            eprintln!("node.exe not found: skipping the kept CLI tests");
            return None;
        }
        Some(Active {
            provider: Provider::ClaudeCli,
            key: script.to_string_lossy().into_owned(),
        })
    }

    fn text(t: &str) -> Vec<Part> {
        vec![Part::Text(t.to_string())]
    }

    /// One process, three turns: each answer comes back when the model's
    /// message stops, and an earlier turn's late `result` line is never
    /// taken for the next turn's answer.
    #[tokio::test]
    async fn a_kept_process_answers_turn_after_turn() {
        let Some(active) = fake("turns") else { return };
        let s = Session::start(&active, "kept", "Be brief.", true).unwrap();
        let cancel = CancellationToken::new();
        let one = s.turn(&text("first"), &cancel).await.unwrap();
        assert_eq!(one.text, "turn 1: first");
        assert_eq!((one.prompt, one.completion), (13, 4));
        let two = s.turn(&text("second"), &cancel).await.unwrap();
        assert_eq!(two.text, "turn 2: second");
        assert_eq!(two.prompt, 23);
        let three = s.turn(&text("third"), &cancel).await.unwrap();
        assert_eq!(three.text, "turn 3: third");
        assert!(s.usable());
    }

    /// A system prompt too long for the command line leads the first
    /// message, and only the first.
    #[tokio::test]
    async fn a_long_system_prompt_leads_the_first_message() {
        let Some(active) = fake("lead") else { return };
        let system = "s".repeat(20_000);
        let s = Session::start(&active, "kept", &system, false).unwrap();
        let cancel = CancellationToken::new();
        let one = s.turn(&text("first"), &cancel).await.unwrap();
        assert!(one.text.starts_with("turn 1: sss"));
        assert!(one.text.ends_with("s|first"));
        let two = s.turn(&text("second"), &cancel).await.unwrap();
        assert_eq!(two.text, "turn 2: second");
    }

    #[tokio::test]
    async fn not_signed_in_ends_the_session() {
        let Some(active) = fake("login") else { return };
        let s = Session::start(&active, "kept-login", "", true).unwrap();
        let cancel = CancellationToken::new();
        let err = s.turn(&text("hi"), &cancel).await.unwrap_err();
        assert_eq!(err.status, Some(401));
        assert!(!s.usable());
        assert!(s.turn(&text("again"), &cancel).await.is_err());
    }

    #[tokio::test]
    async fn a_process_that_dies_ends_the_session() {
        let Some(active) = fake("dies") else { return };
        let s = Session::start(&active, "kept-dies", "", true).unwrap();
        let cancel = CancellationToken::new();
        assert!(s.turn(&text("one"), &cancel).await.is_ok());
        let err = s.turn(&text("two"), &cancel).await.unwrap_err();
        assert!(!err.is_abort());
        assert!(!s.usable());
    }

    #[tokio::test]
    async fn a_cancelled_turn_leaves_it_unusable() {
        let Some(active) = fake("cancel") else { return };
        let s = Session::start(&active, "kept", "", true).unwrap();
        let cancel = CancellationToken::new();
        cancel.cancel();
        let err = s.turn(&text("one"), &cancel).await.unwrap_err();
        assert!(err.is_abort());
        assert!(!s.usable());
    }

    /// Something that is not a program fails at the start, so the caller
    /// goes the ordinary way.
    #[test]
    fn a_missing_program_does_not_start() {
        let active = Active {
            provider: Provider::ClaudeCli,
            key: r"C:\no\such\claude.exe".into(),
        };
        assert!(Session::start(&active, "sonnet", "", true).is_err());
    }
}
