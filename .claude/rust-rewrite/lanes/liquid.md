# liquid: the whole branch (rust/liquid)

One place to start. Nine build lanes (`liquid-L1.md` to `liquid-L9.md`, beside this file), a review, four fix
lanes and an integration pass, then five repair lanes (glass, a11y, bar-answers, settings-cards, agents) and a
second integration pass. Nothing is committed: `git diff HEAD` in the worktree shows it, new files are
untracked. The app was never started by any lane. Everything below was checked by build, lint, unit tests
and the page pictures only.

## What was built

1. **Liquid glass, drawn natively.** A glass surface is a picture (a plate) rendered in Rust from what is
   behind the window and drawn by Slint under the surface's content. Crate `src-tauri/glass` (`aeval-glass`),
   thread and tier in `src/backdrop.rs`, controller `src/ui/glass.rs`, `ui/glass.slint`. Thin glass: bar,
   tray, orb, voice pill, agents card, note card, pointer card, lens chip. Thick: answer window, History,
   Settings (opaque: no desktop shows through, and the outer pixels melt into the shadow so there is no
   frame). No outlines; separation is space, tone and shadow.
   Solid paper when the window cannot be hidden from capture, under a contrast theme, after three failed grabs, over
   a private app, with the slider at None, or for a surface over 2.5 million pixels. Settings, General has
   the five-stop slider (None, Frosted, Soft, Liquid, Very liquid).
2. **Theme and widgets** (`ui/theme.slint`): tokens for type, radii, spacing, motion and shadow, focus rings,
   Tab reach for every control, tooltips through `TipLayer`. `build.rs` compiles the pages with
   `EmbedFiles`: no font is embedded, so text is always drawn from the system's vector fonts (125 to 175
   percent grows), and the accessible properties stay in the pages.
   **Accessibility** (`src/a11y`): a UI Automation tree for every page window (walk, tree, COM providers,
   `WM_GETOBJECT`), announcements through it (`ui::a11y::say`, then the old notification), and Windows
   contrast themes: every Theme token takes the person's colours, shadows go, and washes get a 1 px edge
   (`Theme.edge-width`, `Theme.edge`).
3. **The bar**: a fixed see-through stage with the capsule and one tray; the token says Ask or Do and what
   Enter will do; first run asks for an AI service in one line; Tab ring over the field and the capsule
   buttons; the minimise button was removed by L5 and put back by the fix pass.
4. **The answer window and History**: styled prose with links, a follow-up field, stepped growth while
   streaming, drawn menus, the reworded confirm card, edge fades, keyboard reach for the title bar.
5. **Settings**: "Providers" is "AI services", "Agents" is "Coding agents", "Tasks" keeps its name. Lazy
   pages, a focusable rail, one Connect list plus Advanced, the glass slider, Quit asks first.
6. **Aevalsistant's work inside Aevaleron** (`src/agents`): keep awake while agents and watched apps work,
   holds, time worked, cards, reminders, chimes, Alt+Tab to the agent, the command line
   (`Aevaleron.exe --awake <30m|2h|on|off> [reason]`, `--sleep`, `--restart`, `--shutdown`,
   `--notify <title> [detail] [--needs-you]`, `--status`, `--agent <id>`), the CLAUDE.md guide, the takeover
   from Aevalsistant with fresh backups, atomic writes and undo, and `--uninstall-agents` for the uninstaller.
7. **Startup and idle cost**: tray and shortcuts before services, one HTTP client, lazy skills, a late
   low-priority voice warm-up, no polls while nothing is shown, the glass thread paced by who caused the change.

## What the integration pass changed

- Settings "Keep awake for a set time" sent `{duration}` while `agents:awake` reads `{minutes}`: every pick
  would have meant "until released". It sends `minutes` now, and the pipe fallback (`pipe_ask`) is gone.
- "Also when I am away" switch for `agentPowerAway`. Without it a sleep asked for with nobody at the
  keyboard was always refused and nothing in Settings could allow it.
- "Undo replace" button when the takeover status says `canUndo` (calls `agents:takeover-undo`).
- The bar's layout card is no longer inside `if` (its glass slot was never released).
- Lens, note and pill record their click-through (`platform::note_through`); lens and note record whether
  they could be hidden from capture (`flags::note_hidden`).
- Esc calls off a countdown (`voice/ptt.rs` calls `agents::escape()`; the key is not swallowed).
- `history:list` rows carry `preview`.
- Taking a sheet's edge always stops a running glide and makes the height the person's (`flags::fit_to_sheet`).
- `WM_SETTINGCHANGE` forgets the remembered displays (`screen::invalidate`).
- Settings' shortcut rows use the words of `hotkeys::action_label`.
- The pill scenes use the 384 x 136 window (552 x 180 for `voice-pill-error-text150`).

## What the second integration pass changed

- The smoke probe `trayOrder` (`src/selftest/probes/platform.rs`) expected the old tray words; it now expects
  "Open the bar…", "Open the bar for a task…" and "Hide Aevaleron", as `tray.rs` builds them.
- The needs-you card fixture is titled "aevalbuddy needs you" (the app says "{project} needs you").
- Contrast-theme edges on the controls that were still only a wash: `Switch` and `TextField`
  (`ui/settings-widgets.slint`), the selected rail item (`ui/settings.slint`), `RowButton`
  (`ui/output.slint`), History's search capsule (`ui/history.slint`) and the "Answers now" chip
  (`ui/settings-providers.slint`). All are 0 px outside a contrast theme.
- Not taken: removing the `agent:begin` emit in `src/ipc.rs`. `windows::emit` mirrors the task window's
  `agent:begin` to the bar, so the bar usually hears it twice; the bar's handling is idempotent, and the
  `ipc.rs` emit is the only one when no task window could be opened (its `begun` has tests).

## How to verify

All through `scratchpad/l1-cargo.ps1` (env `L1_WT` = the worktree, `L1_ARGS` = the cargo arguments,
`L1_LOG` = a log file). Results of the last run are in the integration report.

    check --all-targets --color never
    fmt --all -- --check
    clippy --all-targets --color never -- -D warnings
    clippy -p aeval-glass -p aeval-raster --all-targets --color never -- -D warnings
    test --color never -- --test-threads=4                                   (964 passed, 3 ignored)
    test -p aeval-glass -p aeval-raster --color never -- --test-threads=1    (9 + 1 + 16 passed)
    test --color never --lib ui::glass::whole_path::pages_draw_their_plates -- --ignored --exact --test-threads=1 --nocapture
    test --color never --lib ui::a11y::window_tests::a_reader_walks_and_drives_a_hidden_window -- --ignored --exact --test-threads=1
    test --color never --lib selftest::shots::pages -- --ignored --exact --test-threads=1 --nocapture   (152 PNGs)
    build --release --color never

Pictures land in `C:/ct/native/shots/pages` (`<scene>-<bright|dark>[@150].png`); the engine's own pictures
are in `C:/ct/native/shots/glass`. `AEVAL_SHOT_ONLY=<part of a scene name>` shoots a few.
`AEVAL_SHOT_CONTRAST=night` or `desert` shoots every scene once under that contrast theme
(`<scene>-night.png`, 76 PNGs). Beside the PNGs, `a11y/<scene>.txt` is what a screen reader is told; a
scene with an empty tree fails the run. The smoke run (`selftest` probes, `trayOrder` among them) starts
the app and was not run by any lane.

## Never exercised in a shown window: check these on a real desktop

Glass and windows
- Glass over a real desktop at all: the grab, the tier, the look over video, a moving window, HDR and a
  second monitor at another scale. The pictures use a pretend desktop.
- The pace: 10 Hz after the app's own events, 4 Hz or 2 Hz while the desktop changes, nothing while hidden.
  CPU at idle with the bar open over a still desktop and over a playing video.
- A stale plate while a window is resized or glides (it is clipped, not hidden): look for a flash or a seam.
- A window maximised at 1440p or 4K turns to paper (2.5 million pixel cap); at 1080p it stays glass.
- Clicks on the shadow margin go to the app underneath, for the bar, the cards and the pill; the pointer
  coming back onto the surface gets the window again; a drag that leaves the surface keeps the window.
- Click-through of the lens, the note, the pill and the pointer overlay survives the shadow watch.
- A window Windows cannot hide from capture gets paper, not glass made from a grab of itself.
- A Windows contrast theme switched on, off and to another theme while pages are up (`WM_SETTINGCHANGE`,
  `WM_SYSCOLORCHANGE`, `WM_THEMECHANGED` all reach `sys::colours_changed`; no unit test covers that path).
  "Show animations" on and off, and a taskbar move, each while pages are up.
- Whether the glass thread lands on a fast core after `prefer_fast_cores()`; only the call is tested.
- The backdrop thread restarting after a panic; the 30 s retry after failed grabs not flapping the tier.
- Resizing the answer window from its edge while it is still growing.

Bar, answer window, History
- The stage: open, collapse, flip, the tray growing, the layout editor (drag, arrows, Enter, the card's
  glass slot going away afterwards), the minimise button and Ctrl+M.
- The two bar shortcuts running on the UI thread (they call `updater::connected()`, cached for 3 s).
- Task start: the second Enter being ignored, the 20 s give-back, a late "started", a start refused as busy
  after the window opened (the words come back with "A task is already running. Esc stops it.").
- The spare answer window created after the tray and shortcuts.
- The accessibility tree with a real screen reader (Narrator, NVDA): walking each page, pressing, switching,
  typing, the focus following Tab, and announcements being heard. Only a hidden test window was walked,
  through UI Automation, by `a_reader_walks_and_drives_a_hidden_window`.
- Left and Right on a wide code block with the ring on it, and the same keys staying with the caret while
  the follow-up field has focus.
- Tab rings in the bar, the answer window, History and Settings; Ctrl+Shift+M for the mic.
- Streaming growth, the top and right fades, drawn menus opening up or growing the window, links.

Settings
- Lazy pages and `reveal` on real scrolling; the model filter; the glass slider moving live glass.
- "Keep awake for a set time" through `agents:awake`, each length, and release.
- "Also when I am away", and "Undo replace" (no picture shows that button; the fixture has no `canUndo`).

Coding agents
- Everything that touches the real PC: hooks written into real agent config, the CLAUDE.md guide, keep
  awake, display on, the lid setting, sleep, restart and shutdown, the countdown card, Esc and click to
  cancel (also an Esc that lands while the agents state is busy: the threaded path has no test), the refusal
  with nobody at the keyboard, the lock screen check.
- The two pipes with their DACL: an agent's hook reaching the app, the command line from a real shell, a
  second account, an elevated shell. Only the same-user case is unit tested.
- The takeover from a real Aevalsistant, with it running and not running, and the undo. Aevalsistant is
  installed and running on the owner's PC; no lane touched it.
- Chat app watching (Claude, ChatGPT desktop) through UI Automation, Freebuff's database, watched apps.
- Cards: arrival, hover, the pointer poll, Alt+Tab jump, reminders, chimes at each volume, do-not-disturb.
- The tray's agents lines and actions.
- The `--uninstall-agents` run from the uninstaller, and the installer itself: `installer.nsi` was edited
  and never compiled (no makensis on this PC). The CI job `installer-script` (`.github/workflows/rust.yml`)
  compiles it and runs the uninstall check four ways, but has never run: nothing is pushed. Watch the new
  `System::Call` lines and the PowerShell `$$_` escaping.
- The smoke run, which now expects the tray's new words (`trayOrder`).

Voice and startup
- The pill at its 336 px width: a short error is one line, the microphone error wraps (up to three lines),
  and the room grows with the Windows text size. The keyboard hook starting without a wait.
- Startup order and time to first bar; the tour's forwarding thread ending and restarting.
- Glass timing. Bar plate: under 2 ms on an idle fast core, about 3 ms on a slow core, 5 to 6 ms under
  load; the glass thread asks for fast cores; the test holds a ratio to the shrink step. No release reading
  was taken after the last edits.

## Still open

Everything else on the earlier lists is done: the accessibility tree, the contrast palette, slate on the
quiet washes (tested by `ui::theme_tests::slate_reads_on_the_quiet_washes`), stick-to-bottom, sideways keys
for wide code, the streaming dot's label, Esc on the layout card, the tray words, "Copy error details",
"your plan", the `agent` field on `agents:card`, the countdown and takeover wording, the 60 s quiet sweep,
`guide::follow`, "Press Esc or click this card to cancel", the pointer poll in `cards.rs`, `agent:begin` to
the bar, the uninstall run's crash log (`crash::log_only`), the note card's veil, the reusable DIB, the
render workspace, `physical_mods` per key, and the Replace text naming its files.

Declined, with the reason
- The orb has no focus ring: its window never takes focus, and the shortcut and F6 from an answer already
  open the bar. The ring that was drawn could not be reached and was removed.
- Opaque windows' edge melt is `0.17 + 0.06 * spc`, not halved as the review asked: half fails
  `glass_over_a_dark_desktop_is_still_glass` (the edge must sit 25 levels under the interior).
- Reduced motion does not stop plate updates (a11y 11): a plate at 2 to 4 Hz is content, not animation.
- No painter speed-up for slow cores: it would change the pictures.
- Settings: one control model for every service row (ease 6) is a redesign; the "agent decides" switch
  (ease 23) is reworded, not removed, since removing it removes a setting; the engine names Whisper and
  Parakeet stay, as they are what the person picks.
- The reminder card is titled "{project} still needs you", matching the first card's "{project} needs you".
- serde_json `arbitrary_precision` is not enabled: agent config round-trips byte for byte from its raw text.
- The 4 s keep-on-top timer stays (LIFE-19); it stops when no window is shown.
- List bullets and numbers in answers are read as written ("1.", a bullet).

Not done
- A wide table in an answer sits on bare glass, so its sideways fade ends in a guessed tone (as the page's
  top and bottom fades do). A true fix needs the text itself to fade, which the software renderer cannot
  do. No scene shows a scrolled wide table.
- Over a dark desktop the surfaces are light paper-toned glass. The thin ones let a little colour through
  (the taskbar icons under the pill); the bar, the cards and the thick windows read as frosted light
  plates with a soft rim, not as see-through glass. The app has no dark tone of its own for a dark desktop.
- A switch that is off (track `fill-3`) is faint on a Settings group in the usual theme
  (`settings-agents-may-dark.png`).
- Under a contrast theme the open model picker's face is still a wash with no edge
  (`settings-model-filter-night.png`), and a scrolled Group shows its side edges as two full-height lines.
- The bar hears `agent:begin` twice when the task window opens (see the second integration pass).
- No picture shows "Undo replace" (the fixture has no `canUndo`).
- `PARITY.md` section 28 and `ARCHITECTURE.md` ("Liquid") record what the branch changed.
