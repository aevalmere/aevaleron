# glass-visible: glass that looks like glass (rust/liquid)

Uncommitted, on top of 0e673bfc. The look and its reasons are in DESIGN.md, "Glass you can see". The app was
never started: everything was checked by build, lint, tests and page pictures.

## Where things are

- `glass/src/plate.rs`: `Tone` (thresholds, `next`, `colours`), `Spec.tone`, `Look` (every number of the look,
  by kind and slider), the floor and ceiling, the lens, the light. `Plate.scrim` is now how milky the plate is.
  The outer pixels are `edge` (`rim()`), the inside `inner` (`pane()`); `lift` is the local contrast of thick dark
  glass, taken against the picture blurred 2.5 times wider and levelled off so a white window gets no black hem.
- `src/backdrop.rs`: `tone_behind` measures a window's surfaces, `Toned::turn` holds a tone for 700 ms.
- `src/ui/glass.rs`: `turn_tone` sets `Theme.dark` with the plates. `apply_theme` no longer touches it.
  `work_out` turns a window that is too large for a plate to light paper. A surface with a corner radius in an opaque
  window is a pane of its own (the menus, slot 1): cut to shape, with its shadow.
- `src/ui/markdown.rs`, `drawn`: inline code without Slint's box. Slint 1.19 boxes a run that lies inside one code
  span, so the span goes in as one span a character. A Slint update may change that:
  `inline_code_is_drawn_without_a_box` checks the spans, only a picture (`answer-done`) shows the box.
- `tools/make-native-icon.py`, `small()`: the drawn icon for 16 to 24 px and the favicon.
- `ui/theme.slint`: new values for the slates, accents, danger and the dark surfaces; new token `glow`.
  `label`, `label-3` and `fill-2` are repeated in `plate.rs`: `the_engine_and_the_theme_have_the_same_colours`.
- `ui/glass.slint`: `GlassFade`, used by `ui/output.slint`.

## Seeing it

`selftest::shots::pages` writes C:/ct/native/shots/pages, with the slider's stop in the file name: `-g75` is Liquid,
the default, and `AEVAL_SHOT_GLASS=1.0` shoots Very liquid as `-g100`. Judge the look at `-g75`. Tone is decided by the app's own rule there, never forced. `-p aeval-glass --test pictures` writes
the engine's own pictures to C:/ct/native/shots/glass.

## Traps

- The lens and the colour split read outside the shape: anything that samples further must go through `Look::pull`,
  or the rim gets a line of wrong colour.
- The lens levels off at the rim (`smooth(t)`). A steeper push there squeezes the picture and bars vanish again.
- Light added along a whole side is a border to the eye: `a_straight_edge_has_no_pale_border`.
- A token that words use cannot be softened without the glass turning milkier: the limits follow `label-3`.
- `GlassFade` needs an opaque window: a see-through plate drawn twice would double its edge.

## How often it looks

Measured in looks (screen grabs) by `pace`, `card_pace` and `asleep` in `src/backdrop.rs`. The bar and reading windows:
10 a second after our own event, then 2, or 4 while something moves behind thin glass. An agent card alone: the same for
10 s, then one every 2 s, or every 1 s while something moves; 2 a second for 5 s after another app comes to the front
(`glance`, from `platform::keeper_pass`). After 2 minutes without input, any window: one every 30 s, with the return
noticed within a second. Not covered: with the floating button on, or the bar open, a card keeps the bar's pace; and
where Windows gives no foreground hook, an app switch reaches a settled card only at its next look.

## Not checked

A shown window on a real desktop: the turn of tone while something moves behind, and how the 700 ms hold feels.
