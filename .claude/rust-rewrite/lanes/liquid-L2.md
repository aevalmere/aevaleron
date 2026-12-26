# Lane liquid-L2: theme tokens, shared widgets, tooltip, page shots

## What changed
- `src-tauri/ui/theme.slint`: tokens, the shared widgets, the tooltip (kept in this file; there is no tooltip.slint).
- `src-tauri/src/selftest/shots.rs` (new) and `mod shots;` in `src-tauri/src/selftest/mod.rs`.
- No page .slint file was touched.

## Contract other lanes can rely on (theme.slint)
- Palette unchanged. New: `Theme.ink`, `Theme.shadow` + `shadow-blur` 24 + `shadow-y` 8 (menus, tips, cards), `Theme.shadow-soft` + `shadow-soft-blur` 10 + `shadow-soft-y` 2 (chips over a wallpaper). Use these instead of `#5A3A3A` (still hard-coded in output.slint, history.slint, overlay-buddy.slint: page lanes).
- Type steps: `t-caption` 12, `t-small` 14, `t-body` 15, `t-title` 17, `t-display` 22. Old names still work and map onto a step: meta=12, caption/row/code=14 (caption and code were 13), body-size=15, title=17, bar-size=17 (was 18), page=22.
- Radii: `r-sheet` 28, `r-tray` 20 (new), `r-card` 16, `r-plate` 12, `r-row` 8, `r-key` 6. Spacing `sp-1..sp-6` = 4, 8, 12, 16, 24, 32. `Theme.target` = 32.
- Motion: `Theme.fast` 120, `reveal` 180 (150 under reduced motion), `morph` 240 (0 under reduced motion), `arrive` 360 (150), `exit` 120, `rise` 8 px (0), `tip-delay` 400.
- Easings: Slint 1.19 does let a global hold an easing, but warns on one in a global exported to Rust, so they live in a second global: `Motion.ease-out` (0.23, 1, 0.32, 1) for arrivals, hovers and presses, `Motion.glide` (0.32, 0.72, 0, 1) for moves. Write `animate x { duration: Theme.morph; easing: Motion.glide; }`. Import `Motion` from theme.slint.
- Focus: `Theme.focus-ring`, `focus-width` 2, `focus-gap` 2, drawn by `FocusRing { on: ...; radius: ...; }` as a child of the control.
- Widgets (interfaces are backward compatible; every old property still exists):
  - `IconButton`: new `enabled`, `focusable`, `has-focus`; press area is at least 32 px even when `size` is smaller; `tip` is drawn after 400 ms of hover or at once on keyboard focus and is the accessible label.
  - `Chip`: 32 px tall, no outline; new `solid` (raised paper + soft shadow, for a chip with no surface under it), `trailing-tip`, `enabled`, `focusable`.
  - `Button`: 32 px tall capsule; new `enabled`, `focusable`, `focused`, `danger`.
  - `MenuRow`: 36 px; new `enabled`; role list-item.
  - `Plate`: no outline; `lifted: true` = raised paper with the ink shadow. New `Keycap`, `Divider`, `FocusRing`.
  - Tab reaches Button, IconButton and Chip; Space or Enter presses; a click never takes focus from the text field.
- Tooltips: add `TipLayer { }` as the LAST child of a Window (import from theme.slint). It draws the tip above all content and keeps it inside the window: under the control, else over it, else beside it (a one-row window), clamped sideways. Without a TipLayer an IconButton still draws its own tip (over it, or beside it when there is no room above), which later siblings can cover.

## The page shots
Exact command (PowerShell eats a bare `--` and `-D` with `-File`, so use `-Command` and quote them):

    powershell -NoProfile -Command "& 'C:/Users/light_095j4re/AppData/Local/Temp/claude/s/319302679432/scratchpad/cargo-env.ps1' 'C:/Users/light_095j4re/Development/aevalbuddy/.claude/worktrees/native' test --color never --lib selftest::shots::pages '--' --ignored --exact --test-threads=1 --nocapture"

- About 60 s after the build. PNGs: `C:/ct/native/shots/pages/<scene>-<bright|dark>[@150].png` (or `AEVAL_PAGE_SHOTS`). Set `AEVAL_SHOT_ONLY=answer` (part of a scene name) to shoot a few in 5 to 15 s.
- 34 scenes, 84 PNGs: bar-first-run, bar-typed-task, bar-model-list, orb, answer-waiting, answer-streaming, answer-done, answer-error, answer-task-confirm, answer-done-tip, history-rows, history-empty, settings-{providers,models,answers,tasks,voice,agents,privacy,shortcuts,general}, agents-needs-you, agents-done, note-copied, voice-pill-listening, pointer-card, lens-chip, and kit-{rest,hover-tip,corner-tip,pressed,focus,tip-no-layer,strip-tip} (every shared widget in one window). Bar and answer scenes also at 150%.
- No window is shown, and no tray, hotkey, pipe or store is started. A scene is the Slint component plus properties set in shots.rs, so a renamed page property is a compile error in that scene only.
- Glass is connected: `Stage::page` calls `ui::glass::attach`, and before each snapshot the one function `glass()` calls `shot_desktop`, `shot_origin`, `shot_flush`. Plates show in the bar, orb and pill shots.
- Opaque windows get an approximation of DWM's 8 px rounding and shadow in the composite; it is not exact.
- Self-sizing pages (bar, answer, agents) are drawn once and thrown away before `content-height` is read, because Slint only builds `if`/`for` rows when it first draws them.

## Verified, and how
- `check --tests`: exit 0. `clippy --all-targets '--' '-D' warnings -A clippy::neg_cmp_op_on_partial_ord`: exit 0. shots.rs is rustfmt clean.
- Shots run in the worktree: written=84 failed=0. Unit tests `selftest::shots::tests`: 3 passed.
- Looked at the PNGs: rest, hover, pressed, focus ring, disabled, tip under, tip over in a corner, tip beside in a one-row window, tip with no layer all draw as designed (kit-* shots).

## Not verified
- Accessible roles and labels are set but were not read with a screen reader or UI Automation.
- Tooltip timing and focus behaviour in the running app (never started, per the brief); only via synthetic pointer and key events in the harness.
- Reduced motion values were not shot.
- `clippy -D warnings` without the allow fails on `src/store/mod.rs:585` (neg_cmp_op_on_partial_ord), a file no lane here owns and unchanged in git.

## Page-level defects seen in the shots (for the page lanes)
- ALL pages at 150% (`*@150.png`): text is drawn smaller than its layout box, and 17 px text (bar input, placeholder, titles) is not scaled at all and sits top-left of its line. Cause: build.rs uses `EmbedForSoftwareRenderer`, which embeds bitmap glyph sets at the 100% sizes, and Slint picks the largest embedded set at or under the wanted size before it tries the system font (i-slint-renderer-software fonts.rs match_font, pixelfont.rs). A local build on this PC shows it; whether CI's build embeds the font depends on the runner having Segoe UI Variable. See Requests.
- bar-first-run, bar-model-list: the capsule's glass shadow is cut off at the window's left, right and bottom edges (the window has no bleed room); the notice plate and model list still have a 1 px hairline outline and are flat paper next to a glass capsule.
- bar-typed-task: the typed line wraps to two lines after five words because the target chip takes the room; at 150% the chip is wider still.
- bar: the three icon buttons pass no `tip`, so they have no tooltip or accessible label; the bar window needs a `TipLayer`.
- answer-done-tip: no TipLayer in the answer window, so the fallback tip sits beside the button and covers its neighbour. Add `TipLayer { }`.
- answer-error: the button row is wider than the card at 420 px; "Copy details" runs past the card's right edge.
- answer-streaming, answer-done: a table cell breaks a path in the middle of a word ("C:\Users\you\AppD / ata\Local"); title-bar buttons are 28 px, 4 px apart; the hairline under the title bar remains.
- answer-done: the retry and "more" buttons are icon-only text buttons with no label or tip.
- history-rows: a delete button on every row beside the row's own press; the selected row is the only tone step.
- agents-needs-you: the hairline rule under the head; rows are 23 to 27 px, off the 4 grid; card text is now 14 px through the token, the row heights were not adjusted.
- settings-*: the fade at the bottom of the scroll area sits over the footer rule; the provider plates are one flat tone with no gap between rows; "Check again" is plain text with no button shape.
- pointer-card: radius 28 on a 300 px card (brief says 16 to 20), 1 px outline.
- lens-chip, voice-pill-listening: pill has its glass plate, the lens chip is flat raised paper with no shadow.
- Inline motion still untokenised in page files (bar.slint 160 ms with a literal curve, card-agents 220 ms linear, overlay-buddy 180/220/360).

## Requests
- build.rs owner: make text scale on displays above 100%. Either `.with_sdf_fonts(true)` on the `CompilerConfiguration`, or embed the scaled sizes (`SLINT_FONT_SIZES`), or stop embedding the UI font so the system font path is used.
- Page lanes: add `TipLayer { }` as the last child of BarWindow, OutputWindow, HistoryWindow, SettingsWindow; give every IconButton a `tip`; replace `#5A3A3A` with `Theme.shadow`; replace inline durations and curves with `Theme.*` and `Motion.*`.
