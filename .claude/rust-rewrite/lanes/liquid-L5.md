# Lane liquid-L5: the bar

Branch rust/liquid, crate src-tauri. One run. The app was never started; everything below was checked by
build, lint, unit tests and the page shots.

## What changed

- `ui/bar.slint` (rewritten): the bar's window is a fixed see-through stage. The capsule (glass slot 1) and
  one tray under it (slot 2, radius 20) sit inside a clear margin (`stage-margin`, 24 px) that holds their
  shadow on every side; the orb (slot 0) and the layout editor's card (slot 3, new) do the same. No outline
  anywhere; the orb's working ring is the one line left. The tray holds either a menu (what Enter does, or
  the @ model list) or the quiet rows, set apart by 12 px of space: status, notice, area, model, conversation,
  examples, hint. `TipLayer` is the last child.
- `src/ui/bar.rs`: the behaviour below, plus the models behind the lists kept between renders.
- `src/ui/bridge.rs`: `send` is one task instead of a task waiting on a task.
- `src/windows/layout.rs`: `BAR_MARGIN` 24, `BAR_REST` 56, `BAR_COLUMN` 480, `BarStage`, `bar_stage`,
  `bar_covered`. `input_bounds` and `INPUT_MAX_HEIGHT` are kept and tested but the app no longer calls them.
- `src/windows/mod.rs`: the overlay's `Meta.margin` is `BAR_MARGIN` in every mode; the open bar's glass rect
  is the whole stage column; `overlay_state` is split (`overlay_base` read once, `overlay_own` per answer
  window); `expand_panel` shows the bar before the answer windows get their state; `overlay_resize` only
  records the height; `bar:focused` on the overlay's focus event; `restage_bar`.
- `src/windows/screen.rs`: `all()` remembers the displays for 1 s; `invalidate()`.
- `src/windows/text_scale.rs`: `os_factor()` remembers Windows' text size (30 s at most); `invalidate()`.
- `src/selftest/shots.rs`: only the bar scenes and the orb. New: bar-menu, bar-starting, bar-area-ring,
  bar-long, bar-flipped, bar-hud.
- `src/ui/intent.rs` and `src/hotkeys.rs`: not changed.

## What the person gets

- Placeholder "Ask about your screen, or say what to do" and a quiet line under the bar that says what Enter
  does: empty, "Enter reads your screen, then answers or does it for you. Alt+Enter picks the other."; a
  guessed task, "Enter does it as a task. Alt+Enter answers instead."; a close call, "Enter answers. Alt+Enter
  does it as a task instead."; a choice, "... Backspace at the start lets it decide again." A plain question
  shows no line.
- The token always shows its word. Ask and Do share one 80 px slot and crossfade, so typed text never moves;
  a guess that changes sides waits 150 ms before the token follows. Reply, Start, Continue and Starting make
  the token wide (a state change, not something typing causes).
- Enter on a task clears the field at once and the token says "Starting" (placeholder "Starting your task").
  A second Enter is ignored until `agent:start` answers. Only "started" and "offline" keep the field empty;
  every other answer, a failure, or no answer in 20 s puts the words and the lock back.
- A leading ? or > is a choice only when that one character was typed at the very start. Pasted text that
  begins with one stays text. Lines recalled from history, the wake word's line and early keys still honour it.
- Tips through L2's tooltip: token ("? or Ctrl+1 asks, > or Ctrl+2 does. Click to choose"), mic (its state),
  area ("Ask about one area (Ctrl+R)"), settings ("Settings (Ctrl+,)").
- Tab and Shift+Tab walk a ring: token, field, notice button, whole-screen chip, usual-model chip,
  new-conversation chip, each example. The field keeps the caret; Enter or Space presses the ringed one; Esc
  or typing goes back to the field. After an Enter that needed an AI service, the next Tab goes straight to
  the notice's button.
- One notice for a missing AI service whatever the guess: "Connect an AI service to start." with "Connect".
- Early keys: in orb mode the key hook takes nothing, so the WM_CHAR character reaches the page's
  `early-key` and a shifted symbol or an accent is itself.
- Focus: `bar:ready` goes when the overlay's focus event arrives. The 4 ms poll is gone. If the window still
  has no foreground 120 ms after an open, it asks once more while attached to the foreground thread's input.
- The capsule holds the token, the field, mic, area and settings, 8 px apart. The minimise button is gone
  (Ctrl+M and the shortcut still do it); the model chip and the "Continues" chip moved to the tray.
- What closes what is unchanged: the shortcut hides the bar with its answers, Esc closes the bar alone,
  clicking elsewhere leaves it open.

## Contract other lanes can rely on

- `overlay:state` gained `stageMargin` (24) and `barFlip` (the tray opens over the capsule because there is no
  room under it). Every other field is as before.
- The stored bar position is the capsule's: with one line in it the capsule sits exactly where the anchor
  says. `windows::bar_rect(app)` is still what the bar visibly covers (capsule plus tray), so answer windows
  dock as before; open, it is cut from the stage by the height the page reports with `overlay:resize`.
- `motion::glass(overlay)` is the glass rect in every mode (orb, layout card, or the whole stage column while
  open); the window is that plus 24 px on every side.
- New event to the overlay page: `bar:focused {}`. New page properties: `stage-margin`, `flip`, `ring`,
  `hint-text`, `token-wide`, `token-pending`; callback `early-key(string)`. Removed: `token-rest`,
  `close-clicked`, `clicked-elsewhere`. Probe keys added: `hint`, `ring`; `text` now always starts with the
  token's word.
- `windows::screen::invalidate()` and `windows::text_scale::invalidate()` are public. Both are called from
  `on_display_change` (display change and DPI change).

## Speed

- Entrance: opacity only, 80 ms, no slide.
- Per open: `overlay_base` runs once (was once for the bar and once per answer window); the bar is shown and
  focused before the answer windows are sent anything; displays are enumerated once (about twenty times
  before); Windows' text size is read from memory; no SetWindowPos after the open, whatever rows appear.
- Lists: example chips are rebuilt only when they are different ones; moving the mark in the model list
  touches two rows; the model list is left alone when a key did not change the result.

## Verified, and how

All through scratchpad/l1-cargo.ps1 (L1_WT, L1_ARGS).
- `clippy --all-targets --color never --message-format short -- -D warnings -A clippy::neg_cmp_op_on_partial_ord`: exit 0.
- `test --color never --lib`: 850 passed, 0 failed, 2 ignored. New tests: the stage maths
  (layout), the display cache rule (screen), typed prefix, early characters, the Tab ring, the hint (bar).
  `overlay_state_lock_scope` and `overlay_state_field_set` read the source, so they now read `overlay_base`
  and `overlay_own`.
- `rustfmt --edition 2021 --check` on bar.rs, bridge.rs, intent.rs, windows/mod.rs, layout.rs, screen.rs,
  text_scale.rs, hotkeys.rs: clean. My scenes in shots.rs are clean; the file has diffs in other lanes' parts.
- Shots: `test --color never --lib selftest::shots::pages -- --ignored --exact --test-threads=1 --nocapture`
  with AEVAL_SHOT_ONLY=bar- : written=24 failed=0. I looked at bar-first-run, bar-typed-task, bar-model-list,
  bar-menu, bar-starting, bar-area-ring, bar-long, bar-flipped, bar-hud and orb (bright and dark, three at
  150%): shadow on all sides, nothing cropped, text 12 px or more from every edge, no outline, rings visible.

## Not verified

- Nothing ran in a shown window. Untested on a real desktop: the focus event path and the foreground retry,
  early keys reaching `early-key`, dragging the capsule's left or right edge to resize now that the window has
  a margin, the tray flipping on a bottom-anchored bar, the bar on a second display.
- The overlay now has `Meta.margin` > 0, so `windows/flags.rs` answers HTCLIENT for the rest of the window.
  L1's HTTRANSPARENT answer over shadow-only pixels may therefore not be reached for the bar: a click within
  the faint shadow round the bar could be taken by the bar's window instead of the app under it. Fully clear
  pixels still pass through.
- The smoke probes that run the installed app (src/selftest/probes) were not run. Any that assumes the open
  bar's window is as tall as its content will need the stage size (content column 480 x text scale, plus 48).
- Screen readers: roles and labels are set on the orb, token, mic and chips; they were not read with one.
  `a11y:say` still has no arm in the bar page, so announcements are still dropped (map/bar.md problem 7).
- The display cache trusts WM_DISPLAYCHANGE and DPI events; a work area change with neither (the taskbar
  moving) is picked up after 1 s.

## Not done

- The hotkey still hops from the UI thread to a tokio worker (hotkeys.rs untouched).
- Example chips are not cached per app kind; they still wait for the context read.
- PARITY.md and ARCHITECTURE.md were not updated (not in my list).

## Requests

- `windows/flags.rs` owner: in WM_NCHITTEST, for a layered window with a margin, let the platform's
  shadow-only test answer before returning HTCLIENT, so the bar's shadow never takes a click.
- Docs owner: record in PARITY.md that the bar's minimise button is replaced by Ctrl+M and the shortcut, that
  the model and conversation chips live in the tray, and that the bar's window is a fixed stage.
- Probe owners: see the note on window height above.
