# Lane liquid-L4: watchers, the guide, and taking over from Aevalsistant

Second run of this lane. The first run wrote nearly all of it and was stopped mid-edit; this run kept that work, fixed what did not hold, and verified it.

## What changed

Owned files (src-tauri/src/agents):
- chats.rs: the 500 ms poll is gone. One thread ("agents-chats") exists only while the setting is on and sleeps in MsgWaitForMultipleObjects until an EVENT_SYSTEM_FOREGROUND WinEvent arrives. A chat window is read 500 ms after you leave it (once more 700 ms later if nothing was found), then every 2.5 s only while a reply is being watched. Claude desktop: each sidebar row "<title> Running" is its own session (chat:<hwnd>:<title>), plus the open chat; the window is skipped when the Code tab is selected. The private-apps gate is kept. A failure or panic switches watching off and says why once ("Chat watching stopped: ...", chats::problem()). UI Automation is called through hand-written COM tables; a test compares their slots with the windows crate's own.
- freebuff.rs (new): reads ~/.config/freebuff-desktop/projects/*/desktop-v2.db read-only through winsqlite3 by plain FFI (LoadLibraryExW + GetProcAddress, no new crate). Works only while the freebuff preference is on, the folder exists, and a Freebuff process exists; a db is read again only when it or its -wal changed (mtime and size). Waits 3 s with the app open, 10 s closed, 60 s with no folder. running -> UserPromptSubmit; leaving running -> Stop, StopFailure (outcome error) or Interrupt (outcome stopped); a deleted thread, a closed app or the switch going off -> SessionEnd. Session id freebuff:<id>, label the title cut to 60 chars.
- guide.rs (new): the section between <!-- aevaleron:start --> and <!-- aevaleron:end --> in ~/.claude/CLAUDE.md, wording by agentAwake, agentSleep, agentPower, agentDecides as in Aevalsistant's Core.cs. One backup (CLAUDE.md.aevaleron.bak), rewritten only when the wording changes, removed when agentGuide (or agents.enabled) is off, CRLF kept, no file made when ~/.claude does not exist.
- takeover.rs (new): status and the takeover. Steps in order: quit (asks Aevalsistant to close over its pipe, waits up to 5 s), hooks, guide, autostart, settings, time. Each step reports done, skipped or failed with a sentence; a failed step does not stop or undo the others. The pipe, the mutex check, the registry, and saving into this app's store sit behind the World trait; files take Roots {home, theirs}.
- uninstall.rs (new): pub fn run() -> i32 for --uninstall-agents. Removes our hooks from every agent config, removes our guide section, puts back a held lid setting and clears agents.lidSaved. 0 when all undone, 1 otherwise (errors.log says what).
- specs.rs: recognises Aevalsistant's entries (is_aevalsistants, holds_aevalsistants, their_file, aevalsistant_in) and replaces them with ours in the same write (set_in(a, home, command, theirs)); per-agent notes (AgentSpec.note, e.g. "Run /hooks once in Codex to trust the new hooks."); backup_once and write_file are shared with the guide.
- installer.nsi: the Uninstall section runs "<exe> --uninstall-agents" (20 s limit) before deleting files, not during an update.

Marked insertions in L3's files: the four mod lines and two guide::follow(&p) calls in agents/mod.rs (follow also starts or stops the Freebuff watcher); the two arms agents:takeover-status and agents:takeover in agents/ipc.rs. All preference keys were already in Prefs (L3 defined them); I added none.

This run's edits:
- guide.rs sync_in: a CLAUDE.md that held nothing but our section (or Aevalsistant's) is no longer backed up; the backup is only of text the person wrote. This fixed the one failing test.
- specs.rs: take_over is #[cfg(test)] (the app goes through set_in), which removed a dead-code warning.
- rustfmt on the six owned .rs files.

## Contract
- agents:takeover-status -> {installed, running, hooks: [agent ids], hookNames: [names], guide, autostart, takenOver, pending, offer, summary}. Show the offer when "offer" is true.
- agents:takeover -> {ok, summary, steps: [{id, title, state: "done"|"skipped"|"failed", detail}], status: <as above>}. Step ids: quit, hooks, guide, autostart, settings, time, or a single "nothing".
- agents:get carries each agent's "note" (mod.rs already sends a.note).
- agents::uninstall::run() -> i32; guide::follow(&Prefs) at start and after a settings change.
- Under a test profile or CI (agents::out_of_bounds) none of this touches the person's files.

## Verified (commands and results)
- cargo-env.ps1 <worktree> check --all-targets --color never --message-format short: exit 0; no warning in an L4 file.
- cargo-env.ps1 <worktree> clippy --all-targets --color never --message-format short: exit 0; no warning in an L4 file (three warnings in store/mod.rs and selftest/shots.rs, other lanes).
- cargo-env.ps1 <worktree> test --color never --lib agents:: : 143 passed, 0 failed.
- rustfmt --check --edition 2021 on chats, specs, freebuff, guide, takeover, uninstall: clean.
- Tests use temp folders with fixtures (settings.ini, time.ini, each agent's config with Aevalsistant's entries beside someone else's, CLAUDE.md with the old section with and without markers), a fake World, and pipe names unique per process. None touches the real home folder, registry or Aevalsistant's pipe.

## Not verified
- Nothing was run against the real apps: the chat watcher against live Claude and ChatGPT windows, the Freebuff reader against a real Freebuff install, the takeover against the running Aevalsistant, and the NSIS uninstall step (installer not built).
- clippy was run without "-- -D warnings": cargo-env.ps1 rejects a bare "--" argument. The warning list was read instead.
- cargo fmt --all --check for the whole crate was not run for the same reason.

## Requests
- L3 or the Settings lane: a "Replace Aevalsistant" control on Settings > Agents that calls agents:takeover-status and agents:takeover and lists the steps. No page calls them yet as far as this lane checked.
- cargo-env.ps1: accept "--" so clippy can run with -D warnings.
