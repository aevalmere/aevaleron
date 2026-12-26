# Lane liquid-L8: the agents card, the note card, the pointer card, the voice pill, the lens chip

## What changed

- `ui/card-agents.slint` (rewritten): the card is a thin GlassSurface (slot 0, radius 16) inside a see-through window with a 24 px margin on every side for its shadow. 14 px text, 32 px rows, an 8 px gap where the rule was, no icon, no tree lines (a started session is set in by 16 px). The mark tells the kinds apart by shape: a tick for done, a ringed dot for needs you, none for the app's own messages. Arrives over 360 ms dropping 8 px with ease-out, leaves over 220 ms; reduced motion only fades (150 ms).
- `src/ui/cards.rs`: draws the new payload fields (`power`, `fromAgent`, `queued`, `more`); sizes the window once, for the open card; takes the mouse only while the pointer is on the card itself; a 250 ms clock keeps a countdown's head on the time left.
- `ui/card-note.slint`, `src/region_text/note.rs`: the note is a glass card as wide as its words (380 x 88 at most) in a 428 x 136 window; `place_near` returns the window and whether it is over the rectangle; the payload carries `side` ("above" | "below") so the card keeps to the rectangle's side of its window. The card is 8 px from the rectangle.
- `src/ui/mod.rs` `kind_of`: agents.html and region-note.html are layered now.
- `src/agents/mod.rs` (window code only): `with_margin`, `page_size` reads `margin`, the builder asks for a transparent window, comments. `place_px` and its tests are unchanged: it still places the card.
- `ui/overlay-buddy.slint`: the pointer card is glass, radius 20, no outline, no drop shadow of its own; motion and type on the tokens; the action buttons use Button's own focus ring; the close button is 32 px.
- `ui/overlay-pill.slint`, `src/voice/pill.rs`: the window is 24 px larger than the capsule on every side so the plate has a shadow all round (capsule 280 x 44 at most, window 328 x 92, capsule bottom 24 px above the taskbar as before). An error hides the waveform so two lines of words fit.
- `ui/overlay-lens.slint`: the chip is a glass capsule, 32 px tall, 16 px side padding. The frame is unchanged.
- `src/buddy.rs`: `pass_mouse(raw, through)` (pub(crate)) flips only WS_EX_TRANSPARENT. `set_click_through` uses it now. `desktop::win::set_mouse_through(raw, false)` also clears WS_EX_LAYERED, which a window drawn with per-pixel alpha must keep.
- `src/selftest/shots.rs` (my scenes only): agents-needs-you, agents-done, agents-done-open, agents-countdown, agents-notify, agents-reminder, note-copied, note-error, voice-pill-listening, voice-pill-error; pointer-card and lens-chip as before.

## Contract

- AgentsWindow properties: `kind` ("done" | "needs-you" | "info"), `head-title`, `place`, `detail`, `alt-tab`, `rows` ([AgentRow {name, place, text, state, child}]), `foot`, `countdown`, `expand`, `hover`, `open`, `shown`. Out: `margin` (24 px), `content-height` (the tallest the card gets while up, without the margin), `card-height` (now), `can-open`. `leaving`, `stem` and AgentRow's `last`, `parent`, `more` are gone.
- `agents:size` payload is now {height, margin}: height is the card's, margin the room round it. The window is the card rect from `place_px` grown by the margin, so the card sits where it always did (420 wide, 16 under the top of the work area).
- Card words made in cards.rs: a countdown's head is "Going to sleep | Restarting | Shutting down in N seconds" (from `power.kind` and `power.due`, not the payload's title), its message is shown whole; `fromAgent` adds "from the agent" to the place ("Terminal, from the agent"); the foot is "N more need you" (queued) and "N more in the tray menu" (more), joined by a middle dot.
- New probe keys on the agents page: "foot", "countdown".
- `region:note` payload gained `side`. NoteWindow gained `above` and `margin`.
- Slots used: agents 0, note 0, buddy 0, lens 0, pill 0.

## Verified, and how

All through scratchpad/l1-cargo.ps1 (L1_WT, L1_ARGS).
- `check --all-targets --color never --message-format short`: exit 0, no warning in my files.
- `clippy --all-targets --color never --message-format short -- -D warnings`: exit 0.
- `test --color never --lib`: 849 passed, 1 failed, 2 ignored. The failure is `ui::output::tests::retry_turns_the_error_row_into_a_waiting_one` (src/ui/output.rs:4618, another lane's file, being edited at the time). Every test in my files passes, the new ones included (cards.rs: countdown words, foot, place words, card hit area; agents/mod.rs: with_margin; note.rs and pill.rs placement; buddy.rs pass_style).
- rustfmt --edition 2021 by stdin on cards.rs, buddy.rs, note.rs, pill.rs, agents/mod.rs, ui/mod.rs, shots.rs: no diff.
- Shots (`test --color never --lib selftest::shots::pages -- --ignored --exact --test-threads=1 --nocapture` with AEVAL_SHOT_ONLY = agents-, note-, voice-pill, pointer-card, lens-chip): all written, failed=0. I looked at the bright and dark PNGs in C:/ct/native/shots/pages: plates and shadows draw all round, nothing is cropped, text is 16 px from the card edges, rows are 32 px.

## Not verified

- Nothing ran in a shown window. The entrance and exit motion, the hover open (one height step with the words crossing over), the countdown ticking, and the mouse pass-through toggle were not seen live.
- Reduced motion was not shot.
- Scenes are shot at 100% only.
- The buddy's click-through change (TRANSPARENT only) is unit tested as a style computation, not on a desktop.

## Requests

- L1 (`src/ui/glass.rs` whole_path test, ignored by default): it builds VoicePillWindow at 200 x 52. The pill's window is 328 x 92 now (24 px margin), so that test needs the new size.
- `desktop/win.rs` owner: `set_mouse_through(raw, false)` clears WS_EX_LAYERED. Nothing in my files calls it with false any more; the pill, lens and note only call it with true.
- L3: `power_card`'s title ("Going to sleep in 15 seconds") is no longer drawn; the page writes the head from `power`. It is still what a screen reader hears once when the card arrives.
