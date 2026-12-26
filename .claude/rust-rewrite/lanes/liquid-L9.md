# liquid-L9: startup, idle cost, text at high scale, glass tuning

Branch rust/liquid, crate src-tauri. Nothing here was run as an app: every claim
below says how it was checked.

## What changed

### 1. Text at 125/150/175%
- `build.rs` `ui_font()`: sets `SLINT_DEFAULT_FONT` to `%SystemRoot%\Fonts\segoeui.ttf`
  unless it is already set.
- Cause: `EmbedForSoftwareRenderer` always pre-renders one font to bitmaps. On
  this PC that font was "Segoe UI Variable Text", the same family `Theme.font`
  asks for, at sizes 12/13/16 only. The renderer prefers an embedded font whose
  family matches, so every text was drawn from those three bitmap sizes: too
  small at any scale above 100%, and characters the compiler never saw were blank.
- Now the embedded font is "Segoe UI", which no page asks for, so all text takes
  the vector path (system fonts) at the real pixel size.
- Rule for page authors: never write `font-family: "Segoe UI"` in a .slint
  file. That would bring the bitmap path back for that text.

### 2. Glass tuning (glass/src/plate.rs)
- Rim lens is stronger (`1.0 + spc`, was `1.0 + 0.6*spc`) and the rim now adds
  back fine detail (sharp minus soft luma, carried in the edge cell's spare
  lane, scaled by `Look.detail`, clamped by `Look.detail_max`), so content
  visibly bends at the rim and a plain desktop gets no ring.
- Interior is a little clearer: lower scrim base and slope, lighter tint. The
  floor that keeps text at 4.5:1 is untouched.
- Shadow bleed is faster: coverage from a table, fades from per-axis tables,
  layers past their reach skipped, pure-shadow pixels mirrored left/right.

### 3. Shadow clicks (src/shell/platform.rs)
- HTTRANSPARENT only hands a click to a window of the same thread, so it does
  nothing for another app's window. The cross-process way is `WS_EX_TRANSPARENT`
  on the layered window, which passes the mouse for the whole window.
- So the bit is switched on only while the pointer is over pixels that are
  shadow and nothing else (`Win::under` -> `Under::{Outside, Clear, Shadow, Solid}`,
  `passes()`, `Win::pass()`), and off again when it reaches the surface. It is
  set from WM_NCHITTEST and after a first full frame (`settle_pointer`). While
  it is on the window gets no mouse messages, so a 30 ms timer (`watch_pointer`)
  runs only in that state to see the pointer come back.
- A held button never passes through (a drag that leaves the surface keeps the
  window). A window that `windows::flags` made click-through keeps its bit.

### 4. Startup order (src/lib.rs)
- `setup`: queue `finish_setup`, then `windows::boot`, `tray::init`,
  `hotkeys::apply`. `finish_setup` (desktop, host, voice, agents, presence,
  autostart, a second `hotkeys::apply`, updater, tour, catalogue warm, keep on
  top, selftest and shots threads) is the loop's first task. It is posted before
  boot so nothing a page posts can run ahead of it.
- The second-launch doorbell now always posts its task (it used to run on the
  spot when already on the UI thread), because it needs the services.
- Store: `store::open` saves only when the migration changed something or the
  file was unreadable. `updater::persist` writes updater.json only when the body
  differs from what is on disk.
- One HTTP client: `shell::http::client()` (new, lazy, shared). Used by the
  updater and voice (model download, Gemini).

### 5. Boot burst (src/voice)
- The tuned thread count is kept in the store under `voiceThreads`, keyed by
  `<model file>@<logical cores>`. `engine::recall` applies it before the model
  loads; `tune_soon` skips the benchmark when one is stored and saves the result
  when it measures.
- `voice::setup` no longer loads the model at once: `engine::warm_later` loads
  it 4 s later on a thread at THREAD_PRIORITY_LOWEST. A dictation that starts
  sooner still loads it at once through `warm`. Under the smoke run it loads at
  once as before.

### 6. Standing loops
- Keep on top: `shell::platform::while_shown(every, f)` runs `f` on a UI timer
  only while at least one window is shown. lib.rs uses it with
  `windows::keep_on_top`; the tokio loop `windows::start_keep_on_top` is no
  longer called.
- Whisper evictor: was a thread waking every 30 s for the life of the app. Now
  `watch_idle` starts one thread only while a model is loaded and not pinned;
  it sleeps exactly until the model's time is up and ends.
- Keyboard hook: `voice::ptt::need(Why, on)`. The WH_KEYBOARD_LL hook and its
  thread exist only while a dictation chord is set or the agents card is shown
  (`shell::platform::on_shown` -> `voice::card_shown`).

### 7. Raster speed
- New crate `src-tauri/raster` (`aeval-raster`): `Bgra`, its `TargetPixel`
  impl and `render()`. The renderer's generic pixel loops are compiled where
  the pixel type is named, and this crate builds at opt-level 3 in dev and
  release. `shell::platform` re-exports `Bgra`.

### 8. Gates
- New smoke labels in `selftest/probes/harness.rs::footprint`, listed in
  `tools/smoke-labels/harness.txt`: `trayMs`, `hotkeyReadyMs` (from
  `shell::marks`), `peakPrivateMB`, `threadCount`, `frameP95Ms` (from
  `shell::platform::frames`). They print values; there are no limits yet,
  because no run on a real machine has given a baseline.

## Contract
- `crate::shell::http::client() -> reqwest::Client`: the one shared client.
  Put a per-request `.timeout(..)` on each call; the client has none.
- `crate::shell::marks::{begin, set(name), get(name) -> Option<u64>}`: ms since
  process start.
- `crate::shell::platform::on_shown(fn(&str, bool))`: one listener, called on
  the UI thread when a page window is shown or hidden.
- `crate::shell::platform::while_shown(Duration, impl Fn() + 'static)`: one job.
- `crate::shell::platform::frames::stats() -> (count, p95 ms, slowest ms)`.
- `crate::voice::card_shown(bool)`, `crate::voice::ptt::need(Why, bool)`.
- `aeval_raster::{Bgra, render}`.

## Verified, and how
- Text: generated app.rs embeds "Segoe UI" (was "Segoe UI Variable Text").
  `cargo test --lib selftest::shots::pages -- --ignored --exact`: 146 written,
  0 failed. Looked at bar and answer shots at @150 in C:/ct/native/shots/pages:
  text is at the right size.
- Glass: `cargo test -p aeval-glass`: all pass, the contrast test included.
  Bar-sized plate with 30 px bleed: 2.14 ms before, 1.82 to 1.85 ms after (three
  runs, same machine state). Looked at C:/ct/native/shots/glass before and after.
- `cargo check --all-targets`: clean.
- Unit tests added and passing: shadow pass-through decision, frame percentile,
  store saves only on change, idle step, hook reasons, thread count key.
- `cargo clippy -p aeval-glass -p aeval-raster --all-targets -- -D warnings`: clean.
- rustfmt --check on my files: clean.

- `cargo build --release`: built in 23m 34s. aevaleron.exe is 34940416 bytes; the
  release exe from before this wave (7 Dec) was 29595136. The difference is every
  lane's work since then, not the raster crate alone.

## Not verified
- Shadow clicks reaching another process, and a pointer that rests on the shadow
  while the window appears: read from the Win32 rules only. Needs a real desktop.
- Startup order on a running app: tray and hotkey timing, a second launch during
  boot, the tour. Nothing was launched. The smoke run will print the new labels.
- The hook coming and going with the card, the delayed model load, the stored
  thread count across two launches: logic is unit tested, the live path is not.
- Glass timing late in the session read 5 to 8 ms for the same binary and the
  same code, with the untouched `shrink` step also 3 to 4 times slower than
  earlier. I take that as the machine (other lanes building, or the CPU held
  down), not the code, but the 2 ms claim rests on the earlier three runs only.
- `cargo test --lib`: 841 passed, 2 failed. Both failures are
  `windows::tests::overlay_state_*`, source checks on src/windows/mod.rs, which
  is another lane's file and was being edited.
- `cargo clippy --all-targets -- -D warnings` for the whole crate stops on two
  lints in src/ui/bar.rs (not mine). None are left in my files.

## Requests to other lanes
- llm: `ReqwestTransport::new` builds its own client at setup. Take
  `crate::shell::http::client()`, and lazily.
- windows (L5): move `outputs::create_spare` out of `windows::boot` to after
  the first loop turn (the smoke waits for "output-1"). `start_keep_on_top` is
  now unused and can go. The text-scale watcher parks a thread
  (windows/text_scale.rs). `flags::start_poll` looks dead.
- buddy.rs: the tour's forwarding thread should end with the tour.
- agents: start the tick loop only when agents are enabled.
- host: `host::setup` loads skills and builds the Llm eagerly; both can wait for
  first use.
