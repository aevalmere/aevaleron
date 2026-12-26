# Lane L6: the answer window and History

Branch rust/liquid, worktree `.claude/worktrees/native`. Nothing committed (git is read-only for lanes).

## What changed

Files: `src-tauri/ui/output.slint` (rewritten), `src-tauri/src/ui/output.rs`, `src-tauri/src/ui/markdown.rs`,
`src-tauri/ui/history.slint`, `src-tauri/src/ui/history.rs`, `src-tauri/src/windows/outputs.rs`,
`src-tauri/src/host/menu.rs`, and the answer and History scenes in `src-tauri/src/selftest/shots.rs`.

Answer window
- Glass: one thick `GlassSurface` (slot 0, radius 0) is the whole client. Code blocks, the bubble, the error row
  and the follow-up field are ink washes (`fill-1/2`); the confirm card is `Theme.raised` at 62 percent. No
  outlines. `TipLayer` is the last child; every glyph-only button has a tip. Title bar is 48 px with 32 px buttons.
- Growth: while an answer streams the page asks for its height in steps (`stepped`: 96 px steps, never under
  320 px, both times the text scale) and `windows::outputs::follow_content` glides there with
  `motion::animate(.., T_OUT_GROW)`. The exact height is asked for once the answer is whole.
- Inline styles: prose rows (heading, paragraph, list item, quote) are Slint 1.19 `StyledText`. `markdown::Inline`
  now carries `runs` (bold, italic, strike, code, url) and `Inline::styled()` writes the escaped source. Links
  are clickable (`link` callback, http and https only, sent as `open-external`); bare addresses become links.
  Styles draw because build.rs (another lane) makes the UI font take the vector path.
- Reading: measure 560 px, gaps scale with the text, headings 22/17/15. StyledText has no line-height property,
  so prose uses the font's natural leading (about 1.35 for Segoe UI Variable); plain blocks use 1.13 on top.
- Follow-up: a one-line field at the foot sends `query:submit {question}` from this window's label, which
  host/ask.rs already routes into this window. Hidden while a task runs, disabled while an answer streams.
- Alive: a soft dot at the tail while words come (row kind `pulse`); the silence is counted from the last word,
  and after 6 s the "Waiting for <provider> · n s" line returns under the words.
- `markdown::hold_back` keeps an unclosed `**`, `~~`, code span, link, table row or lone marker off the page
  while streaming (never more than 240 bytes, never inside an open fence).
- Copy gives what is shown (`markdown::shown`). "Copy as Markdown" is in the More menu and in the row's
  right-click menu.
- Button rows wrap (`FlexboxLayout`). A done answer shows Copy, Do it, Retry and More; More holds Copy as
  Markdown, What was sent, and "Ask again with" the other models.
- Retry on an error row turns it into "Retrying" (no buttons). `query:start` removes it, a new `query:error`
  replaces it, and if the `query:retry` call ends with no attempt started the row comes back with its buttons.
- The first question is a bubble like every later one.
- Confirm card: after the 700 ms hold the ring is on Allow (or Show all), so Enter answers; Esc is Skip; a fill
  runs across the buttons while they are held (`OutButton.hold`).
- Short lines keep their breaks (a source line under 60 characters, two trailing spaces, or a backslash). Code and
  tables scroll sideways (`Sideways`, Shift+wheel too). A table is one row; `markdown::column_shape` weights
  columns by content and gives each a least width.
- Menus (More, Retry with, window menu, row right-click) are drawn in the window. The window grows to fit an open
  menu (`menu-need`), or the menu opens upwards when it fits over its button. The Win32 popup is no longer used
  by the answer window.
- Wheel scrolling eases (160 ms), the thumb fades 1.2 s after the last move, and "Jump to latest" shows when the
  person has scrolled up during a stream.

History
- One thick glass plate, `TipLayer`, 32 px targets, menu shadow from `Theme.shadow`, rows 78 px (headings 40).
- Delete shows only on the row under the pointer, the keyboard's row, or when the button has focus.
- The preview line is the store's `preview` when it sends one; otherwise it is made once per conversation from
  the first 600 bytes of the reply and kept, so a redraw parses nothing.

## Contract (what other code can rely on)

- `OutRow` gained `rich: styled-text`, `cols`, `weights`, `widths`, `wide`. A table is ONE row: `cells`
  row after row, header first, `cols` per row. `OutButton` gained `tip` and `hold`. New row kind `pulse`;
  `note` rows take state `retrying`.
- `OutputWindow`: new `busy`, `prose-font`, `follow-shown`, `follow-enabled`, `follow-hint`,
  `follow-focused`, `follow-text`; callbacks `row-context(key, x, y)`, `link(url)`, `follow(text)`;
  functions `focus-follow()`, `clear-follow()`.
- `markdown`: `Run`, `Inline::runs`, `Inline::styled()`, `column_shape`, `shown`, `hold_back`. A paragraph's
  text can now hold `\n`.
- `host::menu::pick(payload, label)` runs an item of a menu the page drew itself. An answer payload with a
  `markdown` field gets "Copy as Markdown"; without it the labels are still `["Copy", "Do it"]` (the smoke
  probe `contextMenus` is unchanged).
- Probe `inputs` on an answer window is 1 while the follow-up field is shown (was always 0).
- output.rs row heights are no longer needed by anyone; History's are `ROW_H` 78 and `HEAD_H` 40.

## Verified, and how

All through `scratchpad/l1-cargo.ps1` (target dir `C:\ct\native`):
- `check --all-targets`: finished, no warnings from Rust.
- `clippy --all-targets -- -D warnings -A clippy::neg_cmp_op_on_partial_ord`: clean.
- `test --lib`: 850 passed, 0 failed, 2 ignored. New tests cover the styled source and escaping, held-back
  tokens, kept line breaks, column shapes, copy-as-shown, stepped growth, the first bubble, the pulse row, the
  More menu, the one-row table, the Retrying row, the menu labels and the History preview.
- `rustfmt --check` on my six Rust files: clean.
- Screenshots, looked at one by one (`AEVAL_SHOT_ONLY=answer`, then `history`; 34 and 4 PNGs, 0 failed) in
  `C:\ct\native\shots\pages`: answer-waiting, -streaming, -quiet, -done, -menu, -follow-up, -error, -retrying,
  -task-confirm, -task-hold, -done-tip, history-rows, history-empty. Seen: bold, italic, inline code and an
  underlined link inside a paragraph; the bubble; the table inside the column; the More menu whole with the
  window grown for it; the ring on Allow; the tip on a title-bar button; Delete on one History row only.

## Not verified

- Nothing was run as an app, so nothing that moves was seen: the eased growth of the real window, the eased wheel
  scroll and fading thumb, the pulse, the hold fill in motion, the 6 s waiting line during a real stream.
- The follow-up field, link clicks, right-click menus, Enter/Esc on the confirm card and the Retry round trip are
  wired and compile but were not driven end to end (no live page test).
- The shot scenes build rows with a copy of `md_rows` in shots.rs (`sample_rows`), because `ui::output` is a
  private module; the real builder is covered by unit tests, not by the shots.
- StyledText line height is the font's own; the asked-for 1.5 is not reachable for prose in Slint 1.19.
- Selection inside a styled paragraph and the smoke probes that read answer rows were not run.
- The History row menu from the keyboard does not subtract the scroll offset (it did not before either).

## Requests

- Store lane: send a plain `preview` with each `history:list` row (the reply's opening without markdown);
  history.rs already prefers it.
- ui/mod.rs owner: make `ui::output` `pub(crate)` or re-export a test-only row builder, so shots.rs can use the
  real `md_rows` and drop its copy.
- Slint upgrade watch: a line-height property on `StyledText` would give prose the 1.5 leading.
- Selftest owner: a live page test that types in the follow-up field and presses Enter on a confirm card.
