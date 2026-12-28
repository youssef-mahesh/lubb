# The lubb visual guide

Binding for every surface. It describes the system in the tree and fixes what was still open, so two changes made a month apart still look like one product. Written against `lubb 0.1.0-preview`, the tree with the crate split, and it is checked against that tree rather than against a design.

If a value you need is not here or in `crates/tokens`, the answer is a new token with a reason, never a number typed into a painter.

Read §6 before you design, §7 before you show him.

## 1 Type

Six styles. They are the only sizes that exist.

| token | face | px | where | never |
|---|---|---|---|---|
| `MICRO` | Mono | 11 | eyebrows (`PERFORMANCE`), units (`ms`, `px`), key hints | body, buttons, runs over 24 characters |
| `CAPTION` | Sans | 12 | one line of small print under a value or row | two lines, or a paragraph |
| `BODY` | Sans | 15 | body, labels, buttons, rows, the command field | a number that changes |
| `TITLE` | Sans | 17 | row titles, section headers | a panel heading |
| `HEADING` | Sans | 22 | the greeting, one panel heading | twice in one panel |
| `NUMERIC` | Mono | 13 | any number that changes in place, any value in a column | prose |

T1. No other size. 10, 14, 16, 18, 20, 24 and everything not in the table are forbidden, including "one pixel bigger because it looked small".

T2. A number that can change on screen is `NUMERIC`, never `BODY`. Proportional digits change width, so a value column that reflows every tick reads as broken even when the value is right.

T3. Hierarchy is size and colour, never weight. The atlas bakes one weight per face, so a bold does not exist; faking one by drawing twice thickens the stem and blurs the counter.

T4. Line height from `style.line_height()`, baseline from `text::baseline_in` or `style.ascent()`. A literal offset is a bug.

T5. Uppercase only at `MICRO`, and only for an eyebrow. Mono caps at 11 is what makes `PERFORMANCE` read as a label rather than as shouting.

T6. One style per line. A line that mixes sizes is two lines.

T7. In a column, labels left, numbers right. A left-aligned value column cannot be scanned.

## 2 Spacing

S1. The grid is 4. The only gaps: 4, 8, 12, 16, 24, 32, 48, 64. If a layout wants 20, it wants 16 or 24.

S2. Every margin, padding, gap, inset and offset is one of those. Centring is `(height - item) / 2` and may land half a pixel off; nothing else is.

S3. Layout is fixed, not chosen per screen: margin 24, gutter 16, panel padding 24, rail 72, right panel 300, bar 56, titlebar 44.

S4. Control heights, one each: button 36, field 40, row 44, toggle 44 x 26, slider 26, rail item 44 x 44. A control height is not a gap and need not be a multiple of 8. A new control adds its number to `tokens::layout`.

S5. Hit target at least 44 x 44. A 26 px slider or toggle gets there with `inset(-space::SM)`, as the desktop already does.

S6. Radius vocabulary: 6, 8, 12, 18, 26, `PILL`. 6 inner marks and the rail indicator; 8 a row inside a panel; 12 a button, field or rail item; 18 a card; 26 a panel and the window frame. A radius computed as half a height is `PILL` or it is a bug.

S7. An inner surface's radius is at least 6 less than its container's. A 26 inside a 26 pinches the gap at the corners and reads as a drawing error.

S8. One edge per surface. A line inside a panel only separates two different things, and it is `HAIRLINE` at 1 px. `HAIRLINE_STRONG` is for the outer edge of a floating window.

S9. The grid overlay is a development tool and is never on in anything he is shown.

S10. Every corner is `Shape::squircle`. `Shape::rounded` is forbidden for a surface: a circle stuck onto a rectangle is the most common reason a panel reads as a web card instead of as an object.

## 3 Glass

A panel is a sheet over the scene: shadow underneath, blurred backdrop, tint, bevel and rim. Nothing else.

The recipe, with the numbers in `tokens::glass` and `tokens::shadow` today:

| what | value |
|---|---|
| downsample | 4 x 4 block average (`DOWNSAMPLE`) |
| blur | binomial row 20, separable (`BLUR_ORDER`) |
| frost sigma on screen | 8.9 px, that is 2.24 at quarter scale (`sqrt(20/4) * 4`) |
| margin around the panel | 24 px (`MARGIN`) |
| bevel band | 16 px (`BEVEL_WIDTH`) |
| bevel displacement at the rim | 20 px (`BEVEL_SHIFT`) |
| index gain | `(IOR - 100) / 50`, IOR 150 gives 1.0 |
| rim | Fresnel 4% at normal incidence, power 5, peak alpha 0x52 |
| panel tint | `#14141452`, 32% (`PANEL_TINT`) |
| rail tint | `#1010105e`, 37% (`RAIL_TINT`) |
| bar tint | `#14141458`, 34% (`BAR_TINT`) |
| shadow | 14 px down, sigma 7.5 px, spread 28, alpha 0x8c |

G1. Four layers, nothing else. No inner shadow, no inner glow, no second hairline inside a panel: a line just inside the bevel reads as a window inside a window, which is what it is.

G2. Tint alpha stays between 0x40 and 0x60, 25% to 38%. Above 0x60 the panel becomes a slab and the bevel has nothing to bend; below 0x40 text over the bright part of the scene loses contrast. If a panel needs to be darker, darken the scene.

G3. The scene behind a panel spans at least 40 levels of luminance inside that panel's rect. Measured now: 19 at the top of the main panel, 68 where the light sits behind it, 43 at the bottom. That range is the glass working. A flat panel means the scene is wrong, not the tint.

G4. Resting glass is blur, tint, bevel and rim. The interior is never refracted: refraction lives in the 16 px band and stops there. The resting form is the cheapest one, a single displacement and a single sample with no dispersion, and it is the form a shipping implementation uses by default, not a compromise. The active form, a lens under a finger, adds dispersion and costs three samples; G5 is the only place it is allowed.

G5. Refraction is allowed on two things only: a panel's bevel, and an interactive lens if one is ever built. The lens is the only surface allowed per-channel dispersion, it is at most 96 x 96, and it exists only while held.

G6. Glass on glass is forbidden. A panel never overlaps another panel. An inner surface is a `RAISED` fill inside its panel: white 0x0a, 0x12 hovered, 0x1c pressed. Two layers of glass muddle both and cost a second capture.

G7. At most four glass surfaces on screen: rail, main, right, bar. A fifth is a fill inside one of them. Four is also as many planes as an eye separates at once.

G8. A panel is at least 96 x 96 and at least 64 px on its short side, so the 16 px bevel has room. Below that it is a control, and a control is a fill.

G9. The rim's light is the scene's light: light at (470, 560), rim vector (-0.7071, 0.7071). If one moves, the other moves in the same commit. A rim lit from one side over a scene lit from another is wrong in a way nobody can name.

G10. One shadow per panel, black, from the silhouette, nothing inside the panel. No coloured shadow: every colour here is within two steps across R, G and B, so a shadow carrying the transmitted colour would be grey.

G11. Glass is cached. `rebuild` runs on invalidate; invalidate on a scene change or a move. An idle frame rebuilds nothing and blits the cache. A change that rebuilds every frame is a bug even when it looks the same.

G12. Text is drawn after the glass, never into it. A glyph inside the glass layer forces a rebuild on every keystroke and gets blurred by the next one.

G13. A painter never assembles a tint, a blur and a rim itself. It asks the resolver (§5).

## 4 Motion

One primitive: the closed-form spring. A duration with a curve is forbidden, for M3.

`x'' + 2ζω₀x' + ω₀²x = 0`, `x` measured from the target, `ω₀ = sqrt(k/m)`, `ζ = c / (2 sqrt(km))`, mass always 1. Solved for the elapsed time, never integrated:

```
ζ < 1:  wd = ω₀√(1-ζ²),  a = ζω₀,  b = (v₀ + a x₀)/wd
        x = e^(-at) (x₀ cos(wd t) + b sin(wd t))
        v = e^(-at) (v₀ cos(wd t) - (x₀ wd + a b) sin(wd t))
ζ = 1:  b = v₀ + ω₀x₀
        x = e^(-ω₀t) (x₀ + b t),   v = e^(-ω₀t) (v₀ - ω₀ b t)
ζ > 1:  the two-real-root solution, c₁e^(r₁t) + c₂e^(r₂t)
```

Four speeds, and nothing else. Every animation uses one of these.

| name | k | c | ζ | settles | overshoot | use |
|---|---|---|---|---|---|---|
| `SNAP` | 3060 | 111 | 1.00 | 120 ms | 0 | hover, press, focus, any colour or alpha |
| `SETTLE` | 1100 | 66 | 1.00 | 200 ms | 0 | content arriving, a value changing |
| `TRAVEL` | 256 | 29 | 0.91 | 320 ms | 0.1% | the rail indicator, anything crossing the screen |
| `EMERGE` | 190 | 28 | 1.02 | 480 ms | 0 | a surface opening or closing, with a launch |

"settles" is time to within 1% of the distance, measured against the closed form at a 1/480 s step. They are not round numbers picked by feel.

M1. A fifth speed is a new row with a measured settle time, not a spring invented in a painter.

M2. Retargeting keeps position and velocity. Change `target`, keep both, and the curve continues from where it is. Never restart from the old value, never re-solve from the target, never wait for the current move to finish.

M3. Duration curves are forbidden. A curve knows where it is but not how fast, so it cannot be interrupted without a jump; it looks different at 60 and 90 Hz the moment a frame drops; and it cannot overshoot and settle. `tokens::curve`, `motion::Animated` and the `duration_*` tokens go when their last caller does.

M4. A surface opens with a launch: `velocity = (target - position) * ω₀`. It leaves at full speed on the first frame and lands softly. Launched `EMERGE` covers 38% in the first 50 ms; from rest it covers 15%, which reads as lag.

M5. Step by real elapsed time, clamped to 1 to 50 ms. One monotonic millisecond clock, owned by the shell. The frame rate changes the smoothness, never the timing.

M6. At rest is `|x| < 0.25 px` and `|v| < 4 px/s`. At rest the spring stops stepping and its surface stops being damaged.

M7. An animating surface damages its own rect plus `space::XS`, and nothing else.

M8. Nothing animates that he did not cause. One exception: the entry fade, once per session, 300 ms, and it is a spring.

M9. No animation over 500 ms, and none is decorative.

## 5 Material vocabulary

Every surface asks for a material and is told what it got and why. Nothing degrades silently.

Request: `Glass` (a panel over the scene), `GlassQuiet` (the rail, same stack, its own tint), `Raised` (a fill inside a panel), `RaisedInteractive` (with hover and press), `Hairline`, `Solid`, `None`.

Realisation: `GlassPanel { tint, bevel, rim, shadow }`, `GlassPanelFlat { tint, rim }`, `RaisedFill { colour }`, `HairlineStroke { colour }`, `SolidFill { colour }`, `Nothing`.

Reason, one of these and only these:

| reason | when | becomes |
|---|---|---|
| `AsRequested` | nothing else fired | the request |
| `ReduceTransparency` | the setting is on | `SolidFill`, rim kept at 60% |
| `NoBackdrop` | nothing behind it to sample, or frame zero | `SolidFill` |
| `GlassOnGlass` | the rect overlaps another panel | `RaisedFill` |
| `TooSmall` | short side under 64 px | `RaisedFill` |
| `OverCount` | a fifth glass surface | `RaisedFill` |
| `FrameBudget` | the last two frames exceeded 16 ms | `GlassPanelFlat` |
| `RepetitiveContent` | three or more identical surfaces in a column | `RaisedFill` |
| `NotASurface` | the request is text or an icon | `Nothing` |

V1. A surface asks the resolver: `resolve(request, role, rect, state, budget) -> (realisation, reason)`. No painter calls the glass crate directly.

V2. Never degrade silently. Any reason other than `AsRequested` is a value the right panel can print, and a new reason adds its diagnostics row in the same commit.

V3. The resolver is a pure function of its arguments, so it is testable without a screen. One host test per reason.

V4. A degraded realisation keeps the geometry: same rect, radius, padding and rim position. A panel that loses its glass must not move a glyph, or the fallback reads as a layout bug.

V5. The checks run in table order and the first true one decides. Accessibility before geometry, geometry before count, count before budget. The order is part of the contract.

V6. `FrameBudget` is a last resort and it is visible. If it fires, the same commit fixes the cost or writes down why it cannot.

## 6 Forbidden, and what to do instead

His taste, as rules. Each line is something that has made an earlier version of his work look cheap.

| forbidden | instead |
|---|---|
| a box, capsule or card around a text label that is not a control. He had the capsule taken off his own tabs and off his name, and called it old | plain text at the right style; separate with space, never a border |
| a large decorative word or letterform behind content. He removed the one behind his hero | the greeting is `HEADING` and it is the largest thing on screen |
| a hard-edged dark band beside or under text. He disliked his name ending in a sharp black edge | a soft falloff from the silhouette, or nothing |
| visible grain, noise or dither on a surface. He rejected grain he could see | a flat tint over the blur |
| a border thicker than 1 px, or two borders on one surface. He thinned his card hairline three times | one `HAIRLINE` at 1 px per surface |
| several items sharing one container. Said repeatedly, on his prayer list and again on settings | one row, one card, one container |
| colour used to decorate or to mean something. The system is neutral and the accent is white | emphasis by lightness: `TEXT_PRIMARY` over `TEXT_SECONDARY`, an `ACCENT` fill |
| a gradient on a surface. Only the scene has one; a gradient panel reads as a web header | a flat tint |
| an icon, line, dot or logo with no job. He removed the floating icons, the slanted line and the logo from his own site | delete it; state markers are a 2 px `ICON` stroke with a role |
| two primary actions in one panel | one `Primary`; the rest `Secondary` or `Ghost` |
| a duration, a curve, or a fade that only changes opacity | §4 |
| a radius outside the vocabulary, or a pill around a short label | §2 S6 |
| a size outside §1, or a fake bold | §1 |
| a mockup, a screenshot or a description instead of the running build. He has said it twice: build it, look at it, then change it | run it at 1280x800 and look at it |
| a frame that redraws what did not change, or an animation that drops frames. He hates stutter and asks for 90 fps | damage only what moved; if it cannot hold 60 fps, remove work, never lengthen the animation |
| an approximation of Apple's glass. He asked for it to look exactly like Apple's | §3 |

## 7 Pre-flight

Twelve checks. A "no" is a fix, not a discussion.

1. No colour, alpha, radius, gap, blur or duration literal outside `crates/tokens`.
2. Every gap is 4, 8, 12, 16, 24, 32, 48 or 64. Every radius is 6, 8, 12, 18, 26 or `PILL`.
3. Every piece of text is one of the six styles, and every value that changes is `NUMERIC`.
4. No panel overlaps another, and no more than four glass surfaces.
5. Every material request resolves with a reason, and every non-`AsRequested` reason shows in the diagnostics.
6. The diff contains no `Curve`, no `Animated` and no `duration_` constant.
7. An idle frame damages nothing.
8. A full repaint holds 16 ms, and a drag or a hover holds it too. Read the right panel's own frame time, not a feeling.
9. The new component paints in all five states in the gallery, and the focused state is visible against its surface.
10. Every interactive element has a 44 x 44 hit target and a 2 px `FOCUS_RING`.
11. The rim is visible: one rim pixel at least 10 levels above the panel interior next to it. Today the top edge of the main panel measures 26 against 19.
12. It was looked at on the running build at 1280x800, and whatever the change made unnecessary was deleted.

## 8 Current deviations

Where the tree does not yet follow this guide. Each is a decision for him, not a licence.

1. `motion::Spring` integrates with semi-implicit Euler (`motion/src/lib.rs:69-80`), so a dropped 50 ms frame bends the trajectory. The API is right; the solver becomes the closed form in §4.
2. `motion::Animated`, `tokens::curve` and the `duration_*` tokens are duration curves, forbidden by §4. They drive hover, press, focus and content arrival (`desktop/src/lib.rs:889-918`) and go when their last caller moves to a spring.
3. The bevel falloff is `(1 - t)²` (`glass/src/refraction.rs:128`), a parabola, where the research uses a quarter circle or Snell on a shaped profile. The difference sits in the outer 2 px and the look is acceptable; it becomes a table if it ever reads wrong.
4. `Shape::squircle` uses exponent 4 at radius `r` (`gfx/src/shape.rs:76-81`). Apple's corner is 2.79 at extent 1.30r, so ours is tighter and boxier. `Shape::rounded` still exists for two tests; S10 keeps it out of surfaces.
5. The bevel displaces the sample point outward (`refraction.rs:130-135`), compressing what lies outside the edge into the band. All three implementations I read displace inward, pulling the interior toward the rim, which is what makes a sheet read as having thickness. The change is one sign, and `MARGIN` can then fall from 24 to 8.
6. No dispersion anywhere, which is right for now: G5 allows it only on an interactive lens, and there is none.
7. `Glass::rebuild` captures the backdrop from the screen buffer, correct only while panels do not overlap. G6 makes that a rule; nothing enforces it yet.
8. `tokens::glass::IOR` is not an index of refraction: the shift is `max_shift * (IOR - 100) / 50`, so 150 is a gain of exactly 1.0 and 100 switches the bevel off. Treat it as a gain or rename it, but do not compute Snell with it.
9. `RIM` is the peak colour at grazing incidence; the effective alpha over most of the band is far lower, which is why the measured rim is +7 levels rather than +82. Check 11 keeps it visible.

10. The resolver exists - `kit/src/material.rs`, seven requests, six realisations, nine reasons, one host test per reason - but no painter calls it yet, so G13 is still violated everywhere. The window surface is its first caller, in the commit after this one.
