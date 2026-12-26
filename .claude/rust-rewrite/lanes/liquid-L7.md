# Lane L7: Settings (liquid)

Branch rust/liquid, worktree `.claude/worktrees/native`. Nothing committed (git is read-only for lanes).

## What changed

Files I own, changed:
- `src-tauri/ui/settings.slint`: the window is one thick `GlassSurface` (slot 0), no fade or hairline over the
  footer, a focusable rail, `near` (the pages near the viewport) with `near-changed`, `reveal(y, h)` so a control
  that takes the keyboard scrolls into view, `TipLayer`. Rail: AI services, Models, Answers, Automation,
  Coding agents, Voice, Privacy, Shortcuts, General. Quit asks in the footer ("Keep running" / "Quit anyway").
- `src-tauri/ui/settings-widgets.slint`: rewritten on Theme tokens. Every control takes Tab focus, shows
  `FocusRing` and answers keys: Switch (Space, Enter), ChoiceList and Segments (arrows move the choice),
  Slider and StopSlider (arrows, Home, End), Disclosure (Space, Enter, Right opens, Left closes), TextButton,
  Combo (Space, Enter, Down open it; optional filter field). Disclosure exposes `alive`: pages build the body
  only while it is open or folding (`if row.alive: ...`), height eases over `Theme.fast` (120 ms, ease-out).
  New: FaceRow, StackRow, ActionRow, RowNote, Segments, StopSlider, ListOption. `Key` cap renamed `KeyCap`.
- `src-tauri/ui/settings-state.slint`: the Coding agents block, `glass`/`glass-name`/`glass-note`, `quit-ask`,
  `prov-advanced`, `advanced-summary`, `prov-one-list`, `SetProvRow.main`, callbacks `text-edited` and `reveal`.
  Removed: `role-open`, `role-pick`, `card-time` (now `card-times` segments).
- `src-tauri/ui/settings-pages.slint`: Answers, Automation (was Tasks), Privacy, Shortcuts (rows on the face),
  General (Appearance: glass slider with five stops and the reason line, text size, bar position; Start and
  stay; About).
- `src-tauri/ui/settings-providers.slint`: "AI services" with one Connect list (installed command-line tools,
  then OpenRouter and services with a key) and Advanced (other services, tools not installed, service for
  each job with the shared Combo instead of RolePick, fallback switches). Model pickers have a filter field.
- `src-tauri/ui/settings-voice.slint`: WatchPage moved out; rows carry their switch on the face; lazy bodies.
- `src-tauri/src/ui/settings/mod.rs`: lazy page loading (`pages_near`, `page_seen`, `seen`), glass slider
  (`slide_glass`, `render_glass`, `glass_name`, `glass_note`), quit question, picker filter, role picks through
  the Combo, type-ahead case fix (`type_ahead`), Ctrl+Home and Ctrl+End, app picker keys, Esc ladder, 3 tests.
- `src-tauri/src/ui/settings/providers.rs`: `in_connect`, `render_advanced`, `role_rows`, `role_checked`,
  filtering in `sync_pickers`/`model_rows`; copy says "service", not "provider".
- `src-tauri/src/ui/settings/voice.rs`: the agents code moved out; engine names "Parakeet small/large";
  "under AI services".
- `src-tauri/src/ui/settings/prefs.rs`: shortcut rows show "Win", not "Super".

Files I created:
- `src-tauri/ui/settings-agents.slint`: `WatchPage` ("Coding agents") and `AppPicker`.
- `src-tauri/src/ui/settings/agents.rs`: everything behind that page, 5 tests.

Shared file, my part only:
- `src-tauri/src/selftest/shots.rs`: `settings_state` updated, `settings_agents_state`, `settings_with`, and 14
  new scenes (settings-advanced, -model-filter, -agents-replace, -agents-replaced, -agents-off, -agents-apps,
  -agents-awake, -agents-may, -agents-notify, -agents-sound, -agents-time, -quit-ask, -narrow, -focus).
  I ran rustfmt on the whole file once, which may have reflowed lines in other lanes' scenes.

## The Coding agents page

Master switch on the face with a live line; the Replace Aevalsistant block (status, button, each step as
Done / Skipped / Failed with its detail); connected agents with notes; Claude and ChatGPT desktop apps;
Freebuff; watched apps with a picker (search, windowed apps first, background programs once you type, Up,
Down, Enter, Esc); keep awake, screen on, lid; "Keep awake now" with a length and a list of holds that can
be released; what agents may do (keep awake, sleep, restart or shut down, decide about notifications, the
CLAUDE.md guide); notifications (Always / If needed / Agent decides / Never, minimum turn length, only when
away, reminders, background variants, how long a card stays as labelled segments, hover, Alt+Tab, helpers);
chime style and volume with two previews; time worked today and all time, by agent and app, with Reset that
asks first. No copy treats Aevalsistant as a peer any more.

## Contract

- Reads `agents:get`, writes `agents:set` over the normal call path; listens to `agents:state`, `agents:live`
  and `glass:tier` in `on_event`.
- Calls `crate::agents::ipc::route(&app, channel, &payload)` directly for `agents:apps`, `agents:watch`,
  `agents:time`, `agents:time-reset`, `agents:release`, `agents:cancel`, `agents:chime`,
  `agents:takeover-status` and `agents:takeover`, because `INVOKE_CHANNELS` in `src/ipc.rs` does not list them.
- "Keep awake now" sends `{"cmd":"agent","action":"awake","minutes":N,"reason":"asked in Settings","pwd":"You"}`
  to the app's own command pipe (`agents::hook::pipe_name() + ".cmd"`). It is refused while "Keep this PC awake
  when they ask" is off; the page says so.
- Glass: `settings:set-glass {glassIntensity}` on every new slider value; `settings:set-surface {surface:"auto"}`
  on release when an older "solid" choice is stored; the note comes from `backdrop::tier_payload()` reasons.
- Page ids are unchanged (`pg-agent` is Automation, `pg-watch` is Coding agents). Column order is now providers,
  models, answers, agent, watch, voice, privacy, shortcuts, general.
- `go_to`: `sec-watch-agents`, `sec-shortcuts`, `sec-text-size`, `sec-startup`, `sec-button` scroll to their page
  and open nothing (those rows are on the face now). New: `sec-watch-sound`, `sec-watch-time`.
- Only `settings:get` and the providers page are read when the window opens; voice, coding agents, privacy and
  the model lists are read when their page first comes near the viewport, and re-read on focus only if seen.

## Verified, and how

All through `scratchpad/l1-cargo.ps1` (target dir C:\ct\native):
- `cargo check --all-targets`: finished, no warnings from my .slint or .rs files.
- `cargo clippy --all-targets -- -D warnings`: first run failed on two lints in `src/ui/bar.rs` (not mine);
  second run, after that lane fixed them, finished clean.
- `cargo test --lib`: 841 passed, 2 failed, 2 ignored. The two failures are `windows::tests::overlay_state_field_set`
  and `windows::tests::overlay_state_lock_scope` in `src/windows/mod.rs` (not mine; they read that file's source).
  Every settings test passed, including the 8 new ones.
- `AEVAL_SHOT_ONLY=settings cargo test --lib selftest::shots::pages -- --ignored --exact --test-threads=1 --nocapture`:
  twice, 46 PNGs written, 0 failed each time. I looked at 28 of them (both themes, 660 and 400 wide) and fixed
  what I saw: rows inside an open row sat 12 px right of their neighbours (`SwitchRow.inset`), the last segment
  ran to within 5 px of the edge at 400 px (segments now give up padding first), deprecated `viewport-height`,
  a layout binding loop on the window, four "x in a layout" warnings.
- `rustfmt --edition 2021 --check` on `src/ui/settings/mod.rs` (and its modules) and `src/selftest/shots.rs`: clean.

## Not verified

- The app was never started (lane rule), so nothing was clicked or typed for real. The agents page was only
  seen with made-up data in shots; `agents.rs` against the live backend (the direct `route` calls, the takeover
  run, the pipe-made hold, the app picker's two lists) has not run end to end.
- Keyboard: one shot (settings-focus) shows the ring after 12 Tabs. Space, Enter and arrow handling on each
  control is by reading the code, not by pressing keys. In that shot the ring on the first row is cut by the
  top of the scroll area by a few pixels after a jump followed by Tab; `reveal` should leave 24 px and does not
  there. Not found why.
- The 120 ms fold is not visible in shots (they run with reduced motion so open rows are fully open).
- Lazy loading: no test drives `near-changed`; the hidden-window case is covered only by re-reading `near` on focus.
- The glass slider live effect: the channel call and the note are tested as pure functions only.
- Contrast was judged by eye from the PNGs, not measured.
- Drag to reorder services works only while every service with a key is in the Connect list; otherwise use
  Move up, Move down, Use first, or Alt+Up and Alt+Down.
- The Codex note in the shot data says "Run /hooks once in Codex"; that text comes from L3's agent notes and
  names a real command, so I left it.

## Requests

1. `src/ipc.rs` `INVOKE_CHANNELS`: add `agents:apps`, `agents:watch`, `agents:time`, `agents:time-reset`,
   `agents:release`, `agents:cancel`, `agents:chime`, `agents:takeover-status`, `agents:takeover`. Then
   `agents_call` in `src/ui/settings/agents.rs` can use the normal call path instead of `agents::ipc::route`.
2. `src/agents`: an `awake` verb in `act` (minutes, reason) for a hold started by the person in Settings, which
   should not depend on the `agentAwake` setting. Then `pipe_ask` in `agents.rs` can go.
3. `src/windows/mod.rs`: the two failing `overlay_state_*` tests need their owner.
4. PARITY.md: note that Tasks is now called Automation, Agents is Coding agents, Providers is AI services, and
   that RolePick is replaced by the shared picker.
