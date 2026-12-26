# Lane L1: glass

Liquid glass is back, drawn natively: a glass surface is a picture (a "plate") made in Rust from what is
behind the window, and Slint draws it under the surface's content. The bar's capsule, the orb and the voice
pill use it now. Every other surface is unchanged and can be converted with the recipe below.

## What changed

- `src-tauri/glass/` (new crate `aeval-glass`, std only, `#![forbid(unsafe_code)]`): shrinks a grab 4x,
  blurs it, and renders one surface's plate (premultiplied RGBA8). `Spec` = size, radius, `Kind::Thin|Thick`,
  `opaque`, `bleed`, `room`, `k`, `scale`. `render(spec, Some(Behind))` is the live tier, `render(spec, None)`
  the solid tier. `reach(spec)` says how far past a plate the grab must go. Builds at opt-level 3 in dev and
  release (`Cargo.toml`, lane block "glass").
- `src/backdrop.rs`: the tier and the `aeval-glass` thread. Tier is "live" or "solid"; reasons are
  `capture-visible`, `high-contrast`, `capture-failed`, `private-app`. k = 0 and Settings' solid surface
  choice are solid with no reason. The public names are unchanged: `tier`, `reasons`, `tier_payload` (now
  pub), `broadcast_tier`, `intensity`, `set_intensity`, `hello`, `forget`. New: `refresh`, `set_surfaces`,
  `nudge`, `render`, `Surface`, `Rendered`.
- `src/ui/glass.rs` (new): the controller, and the shot hooks `ShotDesktop`, `shot_desktop`, `shot_origin`,
  `shot_flush`.
- `ui/glass.slint` (new): `Glass` global, `GlassPlate` struct, `GlassSurface` component.
- `src/shell/platform.rs`: tells the controller about show, hide, move, size, scale and destroy; answers
  HTTRANSPARENT over shadow-only pixels of a layered window; `Bgra::blend` has fast paths for alpha 255 and 0
  and no divisions; new `scale_of`, `client_px`, `is_visible`, `client_origin`. Partial repaint and partial
  present are as they were.
- `src/shell/sys.rs`: `frame_border()` is DWMWA_COLOR_NONE (no DWM outline on opaque windows); new
  `high_contrast()`, `virtual_screen()`; WM_SETTINGCHANGE calls `backdrop::refresh()`.
- `src/ui/mod.rs`: `pub mod glass`; `simple_page!` attaches glass.
- One marked line after `super::create(..)` in the constructors of bar.rs, output.rs, history.rs, cards.rs
  (two), overlays.rs (four): `super::glass::attach(&ui, hwnd);`.
- `ui/bar.slint`: the capsule (slot 1) and the orb (slot 0) are GlassSurfaces; their fills and 1 px borders
  are gone. The orb's hover is a wash of white, and its working ring stays.
- `ui/overlay-pill.slint`: the capsule is a GlassSurface (slot 0).
- `ui/app.slint`: one line, `export { Glass, GlassPlate } from "glass.slint";`. This file is outside my list.
  Rust cannot reach the global without it, so I added it and marked it.

## Recipe: make a surface glass

1. In the page's .slint file:

       import { GlassSurface } from "glass.slint";

       GlassSurface {
           slot: 2;                  // 0..7, unique inside one window
           radius: Theme.r-card;     // logical px; height / 2 for a capsule
           thick: false;             // see "Thin and thick"
           on: root.menu-open;       // false whenever it is not on screen
           // content goes here, straight on the glass
       }

   It inherits Rectangle, so x, y, width, height, layout properties, opacity and visible work as before.
   Replace the old `Rectangle { background: ...; border-radius: ...; border-width: ... }` with it and delete
   those three properties.
2. In the page's Rust constructor, right after `super::create(..)`:
   `super::glass::attach(&ui, hwnd);`. It is already there for every page except Settings
   (src/ui/settings/mod.rs:185 is outside my list): Settings needs that one line before it can use glass.
3. Nothing else. The controller measures the surface, renders, and re-renders on move, resize, scale, k and
   tier changes. Plates are freed when the window hides.

Slots in use: bar window 0 (orb) and 1 (capsule); voice pill window 0. Free: bar 2..7, pill 1..7, and 0..7 in
every other window. Slots are per window, so two windows can both use slot 0.

What a page must not do:
- No opaque fill under the content (no `background` on the surface or on a full-size child). The plate is the
  fill. A hover or pressed state is a translucent wash (the orb uses `#ffffff59`).
- No border. The rim light and the shadow are in the plate.
- Do not put a GlassSurface inside an element with `clip: true` unless the clip is at least 24 px larger on
  every side: the shadow is drawn outside the surface's box.
- Keep text 12 px or more from the edge. The engine's clear band stops at 10 logical px (12 before the fix pass)
  (`aeval_glass::text_inset`), and the 4.5:1 guarantee holds inside it.
- Bind `on` to the same condition that shows the surface, parents included (the bar's capsule uses
  `root.mode == "panel"` because its parent hides it). A surface left `on` while hidden keeps a plate alive.
- Give a layered window room round the surface if it should cast a shadow. The shadow gets
  min(24 px, distance to the window edge) per side. The bar's capsule and the orb fill their window, so they
  have a shadow only below (capsule) or none (orb) until the window lane adds a margin.

Thin and thick:
- Thin (`thick: false`): bar, trays, pills, cards, menus, tooltips. Blur 30 - 8k px (was 24 - 16k before the fix pass), stronger lens, lighter
  scrim, so more of the desktop's colour comes through.
- Thick (`thick: true`): answers, Settings, History. Blur 36 - 14k px, a higher scrim for long reading, liquid
  only at the rim.
- In an opaque (DWM) window the plate fills the surface with alpha 255, no mask and no shadow, whatever the
  radius: use one GlassSurface covering the whole window. In a layered window the plate is masked to the
  rounded shape and carries its own shadow.

## Contract other lanes can rely on

- `crate::ui::glass::{ShotDesktop, shot_desktop, shot_origin, shot_flush}` have exactly the signatures in the
  brief. While a shot desktop is set, nothing is captured, the thread gets no work, plates show with no
  crossfade, and `shot_flush` renders every attached window, shown or not. The tier under a shot is live
  unless k is 0.
- `crate::ui::glass::attach(&ui, hwnd)` is public and generic over any exported window component.
- `settings:set-glass` changes the look live: `backdrop::set_intensity` re-renders every plate.
  `settings:set-surface` does too, through `broadcast_tier`.
- `glass:tier` now says "live" when plates come from the desktop. It was always "solid" before.
- Idle: the thread waits on a condition variable while no window with glass is visible. Live, it looks 10
  times a second for the first second after a show, move or change, easing to twice a second by the third.
  It re-renders only when the grab's fingerprint, the window's position or a surface changed.

## Verified, and how

All through `scratchpad/l1-cargo.ps1`, the lane wrapper with the arguments passed in an environment variable
(the stock wrapper cannot pass `--`).

- `test -p aeval-glass --color never -- --nocapture --test-threads=1`: 15 passed. Timing in that run:
  thin 900x100 live 1.51 ms (budget 2), thick 650x900 opaque live 5.15 ms (budget 6), shrink of a
  1200x1200 grab 1.23 ms. A 900x100 plate with a 30 px shadow margin on all sides took 2.36 ms, over the
  2 ms budget; the bar today has a margin on one side only.
  Later readings (release, Core 5 120U, two fast cores and eight slow): the bar plate takes under 2 ms on an
  idle fast core (1.28 ms, 1.52 ms with a 30 px bleed), about 3 ms on a slow core, and 5 to 6 ms under load.
  The glass thread asks Windows for the fast cores (`backdrop::prefer_fast_cores`), and the `timing` test
  holds each plate to a multiple of the shrink step, since milliseconds swing with the load.
- `clippy -p aeval-glass --all-targets --color never -- -D warnings`: clean.
- `check --all-targets --color never`: finished, no warning in my files.
- `test --color never --lib`: 807 passed, 0 failed, 2 ignored.
- `test --color never --lib ui::glass::whole_path::pages_draw_their_plates -- --ignored --exact
  --test-threads=1 --nocapture`: passed. It builds the real BarWindow (bar and orb) and VoicePillWindow
  hidden, at 100, 125, 150 and 175 percent, over a pretend desktop through the shot hooks, snapshots each and
  compares rim pixels of the snapshot with the engine's plate: equal in all 12 cases, so the plate is drawn
  1:1 and in place at every scale.
- I looked at the engine's pictures (`C:/ct/native/shots/glass/*.png`) and the page pictures
  (`C:/ct/native/shots/glass/page-{bar,orb,pill}-x{100,125,150,175}.png`).
- `clippy --all-targets --color never -- -D warnings` fails on `src/store/mod.rs` and
  `src/selftest/shots.rs:100` (other lanes). It reports nothing in my files.
- `rustfmt --check` on backdrop.rs, ui/glass.rs, shell/platform.rs, shell/sys.rs and the glass crate: clean.

## Not verified

- Nothing ran in a shown window: the live grab (`capture::gdi::grab` on the thread), the adaptive rate, the
  hide and show path and the DWM border change are covered by unit tests of their decisions only. The app
  was never started.
- HTTRANSPARENT over the shadow. The decision is unit tested, the effect is not. Win32 documents
  HTTRANSPARENT as passing the click to a window underneath in the same thread, so a click on a shadow over
  another app may be dropped instead of reaching that app. If a test on a real desktop shows that, the fix
  belongs in the platform (for example toggling WS_EX_TRANSPARENT while the pointer is over shadow).
- Engine look: the earlier run of this lane tuned the pictures; I reviewed four of them and the page
  pictures and changed no recipe number.
- Windows 10 (no DWM attribute 34) and high contrast were not exercised.

## Requests

- L2 (`src/selftest/shots.rs`): connect the harness. Replace the body of `glass()` with the snippet already in
  its doc comment, and in `Stage::open` call `crate::ui::glass::attach(&ui, hwnd)` on the component it
  returns (add `where for<'a> crate::ui::Glass<'a>: slint::Global<'a, T>` to `open`). Without the attach the
  page shots keep showing the paper fallback. A hidden window's entrance animation only advances when the UI
  loop wakes, so flush once more after the settle if a surface is still moving.
- Settings lane: add `super::super::glass::attach(&ui, hwnd);` after `super::create` in
  src/ui/settings/mod.rs before wrapping Settings in a GlassSurface.
- Window lane: give the bar and orb windows a margin (24 px sides, more below) so their plates can carry a
  full shadow.
- Whoever owns `ui/app.slint`: keep the `Glass, GlassPlate` export line.
