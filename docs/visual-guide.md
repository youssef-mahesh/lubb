# The lubb visual guide

Binding for every surface. It describes the system in the tree and fixes what was still open, so two changes made a month apart still look like one product. Version 2, written against `lubb 0.1.0-preview`.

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

T5. Uppercase only at `MICRO`, and only for an eyebrow.

T6. One style per line, and in a column labels are left and numbers right.

## 2 Spacing

S1. The grid is 4. The only gaps: 4, 8, 12, 16, 24, 32, 48, 64. If a layout wants 20, it wants 16 or 24.

S2. Every margin, padding, gap, inset and offset is one of those. Centring is `(height - item) / 2` and may land half a pixel off; nothing else is.

S3. Layout is fixed, not chosen per screen: margin 24, gutter 16, panel padding 24, rail 72, right panel 300, bar 56, titlebar 44.

S4. Control heights, one each: button 36, field 40, row 44, toggle 44 x 26, slider 26, rail item 44 x 44. A control height is not a gap and need not be a multiple of 8. A new control adds its number to `tokens::layout`.

S5. Hit target at least 44 x 44. A 26 px slider or toggle gets there with `inset(-space::SM)`.

S6. Radius vocabulary: 6, 8, 12, 18, 26, `PILL`. 6 inner marks and the rail indicator; 8 a row inside a panel; 12 a button, field or rail item; 18 a card; 26 a panel and the window frame. A radius computed as half a height is `PILL` or it is a bug.

S7. An inner surface's radius is at least 6 less than its container's. A 26 inside a 26 pinches the gap at the corners.

S8. One edge per surface. A line inside a panel only separates two different things, and it is `HAIRLINE` at 1 px. `HAIRLINE_STRONG` is for the outer edge of a floating window.

S9. The grid overlay is a development tool and is never on in anything he is shown.

S10. Every corner is `Shape::squircle`. `Shape::rounded` is forbidden for a surface.

## 3 Glass

A panel is a sheet over the scene: shadow underneath, blurred backdrop, refracted bevel, face, rim, hairline. Nothing else. The face is derived from the backdrop per pixel, not from a fixed tint, and that is what makes a panel take the colour of what is behind it. The old fixed tint survives only as the `NoBackdrop` fallback (§5).

### 3.1 The bevel

| what | value | note |
|---|---|---|
| profile | `h = sqrt(t (2 - t))`, `t` = 1 at the rim, 0 at the band's inner edge | circular arc, not a parabola |
| depth `B` | `min(0.25 * short_side, 20)` px | size-adaptive |
| displacement `A` | `min(0.50 * short_side, 60)` px, **inward** along the normal | size-adaptive |
| thickness | `clamp(0.75 * short_side, 8, 60)` px | the extent the face and rim read from |
| outer rim | the outermost 1 px samples up to 16 px out, at 0.60 opacity | the only outward sampling |

G1. On our surfaces that gives: bar 56 high, `B` 14, `A` 28; rail 72 wide, `B` 18, `A` 36; main panel, `B` 20, `A` 60. A bevel that does not scale with the surface reads as a sticker on anything large.

G2. The sample point moves **inward**. Outward displacement shows the outside compressed into the band; inward shows the panel's own backdrop pulled toward the rim, which is what makes a sheet read as having thickness.

### 3.2 The face

Per pixel, on the refracted backdrop colour, with `L` its Rec.709 luminance:

```
mappedL = faceBlack + (faceWhite - faceBlack) * L
lifted  = mappedL + (backdropRGB - L) * faceChroma
targetL = faceBlack + (faceWhite - faceBlack) * L * mix(1, faceMaxLuma, L)
face    = clamp(lifted * targetL / max(mappedL, 0.001), 0, 1)
```

Every number in that block is **encoded sRGB**, the space the backdrop is stored in. None of it is linear.

| | faceBlack | faceWhite | faceChroma | fill | faceMaxLuma |
|---|---|---|---|---|---|
| dark (our default) | 0.107 | 0.170 | 1.30 | 0.0 | 0.60 at short_side <= 64, 0.35 at >= 104, un-fitted (G3a) |
| light | 0.59 | 0.92 | 1.20 | +0.20 toward white | 1.0, the measured row is a straight line |

The dark row is a measured straight line in encoded sRGB: `out = 0.107 + 0.063 * L`. Citation: Apple's own over-dark reference, `materials-ios-liquid-glass-over-dark.png` from the HIG materials page. Disc interior p5/p50/p95 = 27.3 / 28.7 / 30.3, rgb median (26, 28, 43); the backdrop ring around it 1.0 to 48.5; 6 percent of the backdrop range transmitted. Slope = 3.0 / 47.5 = 0.063, floor = 27.2 / 255 = 0.107. The light row is measured the same way from `materials-ios-liquid-glass-over-light.png`: disc interior p5/p50/p95 = 191.0 / 212.1 / 228.5, backdrop ring 75.1 / 192.7 / 219.3, which as composited is `out = 0.673 + 0.260 L`; inverting the 0.20 white fill gives `out = 0.591 + 0.325 L`, so black 0.59 and white 0.92. The library's fitted row reads sRGB 170 and 237 at the same two backdrops where Apple reads 191 and 228.

G3. Both rows are now **measured**, from Apple's own reference images rather than from a fit. Neither is Apple's published algorithm. Treat both as version-pinned and re-measure before assuming they still hold.

G3a. `faceMaxLuma` 0.60 and 0.35 are **un-fitted for our case**. They were fitted against a bright backdrop, which is the one measurement we do not have, and at a slope of 0.063 they do almost nothing. Leave them at the table values until a dark-glass-over-light-backdrop measurement exists, and do not tune them by eye. The case that would settle it is a light theme over light content, and the system does not have one, so this is a recorded deferral and not a loose end: the day a light theme exists there will be something to screenshot and the measurement takes five minutes.

G3b. The face is a tone curve and lives in encoded sRGB end to end. Only the blur converts to linear. There is exactly one conversion boundary in the pipeline and it is at the blur (G12).

G3c. `faceWhite` above 1.0 is an offset into extended range that the clamp then cuts, not a range to normalise into. Reading the pair as "map 0.125 to 1.125 onto 0 to 1" is the specific misreading that turns a backdrop of sRGB 20 into sRGB 100. Run it that way and every panel lifts from 25 to 100 and the text vanishes.

G3d. The chroma gain of 1.30 survives the correction because it is measured, not fitted: the disc's blue channel reads 1.5 times its luma, and the gain reproduces that. The luminance half was wrong. The chroma half was right.

G4. The face is per pixel and never a widget-wide average. A panel half over a dark cover and half over white must show both. Averaging collapses it to grey, which is exactly the failure we are fixing.

G4a. The face is chosen by **backdrop luminance with hysteresis, not by theme**. A dark panel over a light page is not the dark face: with a slope of 0.063 the dark row over white gives sRGB 44. The theme alone does not tell you which row applies.

G5. Saturation follows the backdrop per pixel: `sat = base * mix(1.2, 0.8, L)`. Dark backdrop, more vivid; bright backdrop, more muted. It pivots on the **mapped** luminance, not on the backdrop's, so a neutral backdrop passes G3's line through unchanged. Pivoting on the backdrop's own luma is a curve that goes backwards at the bottom: black out at sRGB 32 while sRGB 20 comes out at 29.

G6. Large surfaces bleed at the edge: strength ramps 0 to 0.8 as short_side goes 64 to 160, and the bleed is mixed over `(1 - smoothstep(0, thickness * 1.4, rimDist))²` at 0.35 weight. Dark bleed target is `faceBlack + 0.375 * min(L, faceMaxLuma)` plus the backdrop's chroma.

G7. A surface with nothing behind it to sample uses the fixed tints and skips the face: `PANEL_TINT #14141452`, `RAIL_TINT #1010105e`, `BAR_TINT #14141458`. That is the only place those three survive.

### 3.3 The rim and the hairline

```
ease  = (1 - bodyLuma)^0.3
lobe  = lit³ + 0.85 * opp³                   // lit/opp: the normal against the light axis
core  = exp(-inset / 1.5),  tail = exp(-inset / 8.0)
rim  += 0.21 * ease * lobe * (0.175 * core + 0.035 * tail)
ambient += (1 - normalZ) * 0.12              // Fresnel floor, all the way round
```

G8. On a black body that is **+53/255 on the lit lobe and +45/255 opposite**, with a 1.5 px core and an 8 px tail. Both lobes exist. A rim that only lights the side facing the light leaves every other edge invisible, which is the single loudest reason our panels read as rectangles.

G9. The rim amplitude rises as the body darkens. Do not use a fixed alpha: on our dark panels a fixed alpha gives +7 on the unlit edge where Apple gives +45.

G10. The hairline is dark and is **subtracted**, not blended: 0.31 across the light axis, falling off as `cos²` around it. It is the counterweight to the rim, and without it the edge has light but no definition.

G8a. **Measured, 28 Dec.** The bevel is currently a one-pixel stroke, not a ramp: across the main panel's right edge at y=365 the values are 42.9, 42.9, 142.1, 31.9, and the bottom edge at x=527 is 43.8, 65.8, 29.0. A line three times the brightness of the surface it sits on, one pixel wide, running around every panel, is an outline - and an outline is what makes a panel read as a card. It should be a ramp over three or four pixels with the specular at the outermost one.

G8b. The rim and the bevel live on different pixels and the rule between them is an **inequality**, not a level: on the lit side the rim is brighter than the bevel pixel inside it, on the unlit side dimmer. The rim derives its value from that pixel rather than from a constant, so the relationship holds by construction at every point of the outline. `Shape::rim` implements it.

G8c. Two instruments, and they answer different questions. A magenta count over the whole frame says whether a thing is painted and where - it needs no coordinates and cannot be fooled by a surface moving. An edge walk says what its value is: for each outline pixel print the coordinate, the value on the outline, and the value one step inside along the normal, which gives rim, bevel and fill as three columns. Fixed probe coordinates lie the moment the geometry changes, and cost a run every time they do.

G11. The rim's light is the scene's light: light at (470, 560), rim axis (-0.7071, 0.7071). If one moves, the other moves in the same commit.

### 3.4 The blur and the shadow

G12. **Downsample and blur in linear light.** Convert to linear before the blur, back after. A Gaussian on gamma-encoded values darkens the result and shifts its hue, and the error grows with the radius. Every implementation that blurs in gamma space ends up adding per-mode weights to hide it; we do not add weights, we blur in linear light.

G13. Frost is a Gaussian of sigma 8.0 px at every size, with the frost's weight against the sharp refracted backdrop ramping 0.50 at short_side <= 64 to 1.0 at >= 160. Our current binomial row 20 at quarter scale is sigma 8.9, which is within 10 percent of that and stays; only its colour space changes.

G14. Shadow: opacity 1.0 at short_side <= 64 easing to 0.55 at >= 160, offset 14 px down, sigma 7.5 px. One shadow per panel, black, nothing inside the panel.

### 3.5 What a panel is, and what it is not

G15. Glass on glass is forbidden. An inner surface is a `RAISED` fill: white 0x0a, 0x12 hovered, 0x1c pressed.

G16. Glass belongs to the navigation layer, not the content layer. Rail and command bar are glass. A panel that holds a list, a table or a document is a content surface and should be a standard fill, not glass. This is Apple's rule and it is also why four equal glass sheets read as four grey rectangles.

G17. At most four glass surfaces on screen, and only on the navigation layer (G16): a fifth is a fill inside one of them.

G18. A panel is at least 96 x 96 and at least 64 px on its short side, so the bevel has room.

G19. Two numbers, and they belong to two different surfaces. The **backdrop** carries detail at 20 to 70 px and spans at least 40 levels of luminance; that is the scene's job and it is measured where a person can see it, in the margins and the gaps between panels. The **panel** is expected to destroy that detail: Apple's glass measures 0.22 to 0.45 of block detail against 32.6 in the content behind it, a factor of about a hundred. A panel that preserves structure is a panel whose blur is not working, and a scene target applied to the panel's output is the error this note exists to prevent - it was written that way once and produced a hunt for detail the face is designed to remove.

G20. Glass is cached. `rebuild` runs on invalidate; invalidate on a scene change or a move. An idle frame rebuilds nothing.

G21. Text is drawn after the glass, never into it.

G22. A painter never assembles a face, a blur and a rim itself. It asks the resolver (§5).

## 4 Motion

One primitive: the closed-form spring. A duration with a curve is forbidden, for M3.

It is described the way Apple describes it, because that is the vocabulary everyone reading this already has: a **duration and a bounce**. The duration is the undamped period. The bounce is how much overshoot it is allowed.

```
ω₀ = 2π / duration
bounce ≥ 0:  ζ = 1 - bounce
bounce < 0:  ζ = 1 / (1 + bounce)
ζ  = c / (2 sqrt(km)),  mass always 1
```

Solved for the elapsed time, never integrated:

```
ζ < 1:  wd = ω₀√(1-ζ²), a = ζω₀, b = (v₀ + a x₀)/wd
        x = e^(-at)(x₀ cos wd t + b sin wd t),  v = e^(-at)(v₀ cos wd t - (x₀ wd + a b) sin wd t)
ζ = 1:  b = v₀ + ω₀x₀,  x = e^(-ω₀t)(x₀ + b t),  v = e^(-ω₀t)(v₀ - ω₀ b t)
ζ > 1:  the two-real-root solution, c₁e^(r₁t) + c₂e^(r₂t)
```

Four speeds, and nothing else. Every animation uses one of these.

| name | duration | bounce | ζ | settles | overshoot | use |
|---|---|---|---|---|---|---|
| `SNAP` | 114 ms | 0.00 | 1.00 | 120 ms | 0 | hover, press, focus, any colour or alpha |
| `SETTLE` | 190 ms | 0.005 | 0.995 | 200 ms | 0 | content arriving, a value changing |
| `TRAVEL` | 393 ms | 0.09 | 0.91 | 320 ms | 0.1% | the rail indicator, anything crossing the screen |
| `EMERGE` | 456 ms | -0.015 | 1.016 | 480 ms | 0 | a surface opening or closing, with a launch |

The same springs as stiffness and damping, which is what `crates/motion` holds: `SNAP` 3060/111, `SETTLE` 1100/66, `TRAVEL` 256/29, `EMERGE` 190/28, mass 1. A row's duration is `2π/√k`, and its bounce follows from `ζ = c/(2√k)` by the mapping above. Change one and you have changed the other.

"settles" is time to within 1% of the distance, measured against the closed form at a 1/480 s step.

M1. A fifth speed is a new row with a measured settle time, not a spring invented in a painter.

M2. Retargeting keeps position and velocity. Change `target`, keep both, and the curve continues from where it is. Never restart from the old value, never wait for the current move to finish.

M3. Duration curves are forbidden. A curve knows where it is but not how fast, so it cannot be interrupted without a jump, and it looks different at 60 and 90 Hz the moment a frame drops.

M4. A surface opens with a launch: `velocity = (target - position) * ω₀`. Launched `EMERGE` covers 38% in the first 50 ms; from rest it covers 15%, which reads as lag.

M5. Step by real elapsed time, clamped to 1 to 50 ms. One monotonic millisecond clock, owned by the shell.

M6. At rest is `|x| < 0.25 px` and `|v| < 4 px/s`. At rest the spring stops stepping and its surface stops being damaged.

M7. An animating surface damages its own rect plus `space::XS`, and nothing else.

M8. Nothing animates that he did not cause. One exception: the entry fade, once per session, 300 ms, and it is a spring.

M9. No animation over 500 ms, and none is decorative. One exception, and it is not decorative: the jelly's landing spring at 660 ms (M14 to M18), which deforms a shape rather than moving anything and never delays an input response.

### 4.1 Interaction

A press has two independent effects, and every interactive surface names which it uses. Never both by accident.

| axis | what it is | driven by |
|---|---|---|
| glow | a directional highlight that appears under the pointer and spreads a short way across the surface | pointer position, radius 44 px, screen-blended so it only fills headroom |
| scale | the body itself squishes and springs back | `SETTLE` on the press, `TRAVEL` on release |

Four named combinations, and a surface picks one:

| behaviour | glow | scale | surfaces |
|---|---|---|---|
| `none` | no | no | decorative glass, a panel that is only a backdrop |
| `glowOnly` | yes | no | navigation chrome that must stay spatially still: the rail, the command bar |
| `scaleOnly` | no | yes | buttons, chips, list rows |
| `full` | yes | yes | the tab selection and the slider thumb, where the surface is the thing being moved |

M10. Glow never moves the surface, and scale never moves the light. They are separate axes because they answer different questions: glow says "I see you", scale says "I am pressable".

M11. A press with `scale` uses 0.97 of the resting size at full press, on `SETTLE`, and returns on `TRAVEL`. No surface scales more than 3 percent: it is a cue, not a bounce.

M12. A press with `glow` peaks at 0.22 added light and falls to zero over 44 px from the pointer. It is additive only into headroom, so it never clips a light surface to white.

M13. Hover, press and focus arrive as amounts from 0 to 1, never as booleans, so a shell can ease between them. The component is a pure painter and never owns the state.

### 4.2 The jelly: shape, not position

A lens that travels (the tab selection, the slider thumb, the rail indicator) deforms on the way. Position is one spring. The shape is four more, each with its own duration and bounce, each expressed as a ratio of the surface's own width so it is the same effect on any surface.

| channel | amount | timing |
|---|---|---|
| stretch | 0.19 of the width, released after a 120 ms hold | 410 ms, bounce 0.15; peaks near 0.12 at about 150 ms whatever the distance |
| thinning | 0.55 per unit of stretch | rides the stretch spring |
| flatten | 0.04 | 350 ms, 280 ms hold, 200 ms relax |
| landing squish | bulge 1.15, capped at 0.40, scaled 0.95 / 0.90 / 0.80 for one, two and four steps of travel | the trailing edge alone, 660 ms at bounce 0.31, anchored 0.95 to the trailing side |

M14. The leading edge leads and the trailing edge lags. The squish on landing is the trailing edge arriving late, not the whole shape scaling down. The 0.95 anchor is what keeps the leading edge pinned at the destination, which is the part the eye follows.

M15. It never moves the surface's rect. The rect is the position spring's output. The jelly deforms only the painted shape inside it, so layout, focus ring, shadow and reported bounds are the undeformed rect on every frame.

M16. It never changes what is under the pointer. Hit testing uses the undeformed rect, never the deformed shape, so a stretching lens cannot steal or lose a click mid-flight.

M17. It stops when the surface is at rest. Every jelly ratio is within 0.001 of its resting value, which snaps the shape exactly to the rect. No residual deformation survives a frame where nothing moves.

M18. Deform the outline, not a field. The squircle's control points move and the shape is re-tessellated, a few hundred vertices. That is the only version of this that is affordable without a GPU.

The four numbers are measured from a live tab bar, so they are a fit rather than a derivation, and they carry a version with them. If a later system disagrees, re-measure. Do not average the two.

## 5 Components and materials

Every surface asks for a material and is told what it got and why. Nothing degrades silently.

Request: `Glass` (a panel over the scene), `GlassQuiet` (the rail, same stack, its own tint), `Raised` (a fill inside a panel), `RaisedInteractive`, `Hairline`, `Solid`, `None`.

Realisation: `GlassPanel { face, bevel, rim, hairline, shadow }`, `GlassPanelFlat { tint, rim }`, `RaisedFill { colour }`, `SurfaceAbove { colour }`, `HairlineStroke { colour }`, `SolidFill { colour }`, `Nothing`.

| reason | when | becomes |
|---|---|---|
| `AsRequested` | nothing else fired | the request |
| `ReduceTransparency` | the setting is on | `SolidFill`, rim kept at 60% |
| `NoBackdrop` | nothing behind it to sample, or frame zero | `GlassPanelFlat` with the fixed tint (G7) |
| `GlassOnGlass` | the rect overlaps another panel | `RaisedFill`, or `SurfaceAbove` for a window (C10) |
| `TooSmall` | short side under 64 px | `RaisedFill`, or `SurfaceAbove` for a window (C10) |
| `OverCount` | a fifth glass surface | `RaisedFill`, or `SurfaceAbove` for a window (C10) |
| `FrameBudget` | the last two frames exceeded 16 ms | `GlassPanelFlat` |
| `RepetitiveContent` | three or more identical surfaces in a column | `RaisedFill`, or `SurfaceAbove` for a window (C10) |
| `NotASurface` | the request is text or an icon | `Nothing` |

C1. A surface asks the resolver: `resolve(request, role, rect, state, budget) -> (realisation, reason)`. No painter calls the glass crate directly.

C2. Never degrade silently. Any reason other than `AsRequested` is a value the right panel can print, and a new reason adds its diagnostics row in the same commit.

C3. The resolver is a pure function of its arguments, so it is testable without a screen. One host test per reason.

C4. A degraded realisation keeps the geometry: same rect, radius, padding and rim position. A panel that loses its glass must not move a glyph.

C5. The checks run in table order and the first true one decides. Accessibility before geometry, geometry before count, count before budget.

C10. **A window is above the stack, never inside it.** Every reason above that would make a panel a `RaisedFill` makes a window a `SurfaceAbove`: the reason is the same, the role is the only thing that differs, and the resolver takes the role as an argument for exactly this. A `RaisedFill` is a translucent white over the face it sits on, which is the right answer for a menu opening inside a panel, because that menu is *in* the panel. A window has its own canvas and nothing behind it composites through, so the same fill lands under the panel it is meant to be in front of, and a window over a panel reads as a hole in it. `SurfaceAbove` is instead an opaque face from the panel band (`WINDOW_FACE`, sRGB 29, the value §3.2 puts a panel at over this backdrop) with a small lift above it (`SURFACE_ABOVE`), and the shadow and the hairline do the separation. Elevation is not brightness: a window that separates itself by being brighter than its surroundings is a card, not a window.

### 5.1 The components worth building

Five states everywhere: default, hover, pressed, focused, disabled. Rows add selected; the switch adds on and off; the slider adds dragging. Hover, press and focus are amounts (§4 M13).

| class | components | cost | behaviour |
|---|---|---|---|
| 1, a fill on an existing panel | row, card, grouped section, divider, badge, form field, progress, stepper, disclosure, section header | 0.02 ms | rows `scaleOnly` |
| 2, its own small glass | button, icon button, switch, segmented control, then search bar, chip, page control | 0.03 to 0.06 ms | buttons `scaleOnly`, the segmented control `full` on the selected segment |
| 3, a moving lens | slider thumb, tab selection | 0.01 to 0.03 ms per frame, one at a time | `full`, and the lens lifts 2 px while held |
| 4, a bar | command bar, app bar | 0.15 to 0.25 ms while scrolling, zero when still | `glowOnly` |
| 4b, the scroll edge effect | the graduated blur under an app bar or a rail, over scrolling content | 0.7 ms as a quarter-res band, zero when still | none of its own; it follows the bar's scroll offset |
| 5, never glass | menu, popover, sheet, toast, dialog, tooltip | 0.15 ms as a fill, 0.5 ms if it samples the panel beneath | a `RaisedFill` on the panel it opens over |

Class 5 is Apple's rule as much as ours: glass on glass is forbidden (G15), and a second backdrop capture is the most expensive thing on this list.

C6. Build in class order: fills, then button, switch, segmented, field and search, then the slider lens, then the bar with its scroll edge effect, then the overlays as fills. Anything out of order is a change nobody asked for.

C7. A component paints and never owns its state; the shell owns it. Every component paints in all five states in the gallery before it ships.

C8. A merge is a normal-weighted smooth-min, not a metaball. Two shapes join with `w = ½(1 - n₁·n₂)`, gated by `smoothstep(-k, 0, max(d₁,d₂))`, at a gate width `k` of 0 to 28 pt. The neck is exactly `k` wide and does not bulge. Build it as an outline of the two nearest shapes, never as a field.

C9. The scroll edge effect is a separable gaussian whose sigma follows the gradient: `σ = maxSigma (1 - g)^1.2`, `maxSigma` 18, and a passthrough below `σ = 0.5`. Run it at quarter resolution and hide the loss by subtracting the resample's own variance: `σ' = √(σ² - σ_loss)`. It works because sigma goes to zero at the sharp edge, so the region that could show the resolution loss is the region with no blur to lose.

## 6 Forbidden, and what to do instead

His taste, as rules. Each line is something that has made an earlier version of his work look cheap.

| forbidden | instead |
|---|---|
| a box, capsule or card around a text label that is not a control. He had the capsule taken off his own tabs and off his name | plain text at the right style; separate with space, never a border |
| a large decorative word or letterform behind content | the greeting is `HEADING` and it is the largest thing on screen |
| a hard-edged dark band beside or under text | a soft falloff from the silhouette, or nothing |
| visible grain, noise or dither on a surface | a flat face over the blur |
| a border thicker than 1 px, or two borders on one surface | one `HAIRLINE` at 1 px per surface |
| several items sharing one container. Said repeatedly | one row, one card, one container |
| colour used to decorate or to mean something | emphasis by lightness; the face takes its colour from the backdrop (§3.2) |
| a gradient on a surface | a flat face |
| an icon, line, dot or logo with no job | delete it; state markers are a 2 px `ICON` stroke with a role |
| two primary actions in one panel | one `Primary`; the rest `Secondary` or `Ghost` |
| a duration, a curve, or a fade that only changes opacity | §4 |
| a radius outside the vocabulary, or a pill around a short label | §2 S6 |
| a size outside §1, or a fake bold | §1 |
| a mockup, a screenshot or a description instead of the running build | run it at 1280x800 and look at it |
| a frame that redraws what did not change, or an animation that drops frames | damage only what moved; remove work, never lengthen the animation |
| an approximation of Apple's glass | §3 |
| a per-mode weight that hides a colour-space error | fix the colour space (§3 G12) |

## 7 Pre-flight

Twelve checks. A "no" is a fix, not a discussion.

1. No colour, alpha, radius, gap, blur or duration literal outside `crates/tokens`.
2. Every gap is 4, 8, 12, 16, 24, 32, 48 or 64. Every radius is 6, 8, 12, 18, 26 or `PILL`.
3. Every piece of text is one of the six styles, and every value that changes is `NUMERIC`.
4. No panel overlaps another, and no more than four glass surfaces, and only on the navigation layer (G16).
5. Every material request resolves with a reason, and every non-`AsRequested` reason shows in the diagnostics.
6. The diff contains no `Curve`, no `Animated` and no `duration_` constant.
7. An idle frame damages nothing.
8. A full repaint holds 16 ms, and a drag or a hover holds it too. Read the right panel's own frame time.
9. The new component paints in all five states in the gallery, and the focused state is visible against its surface.
10. Every interactive element has a 44 x 44 hit target and a 2 px `FOCUS_RING`.
11. The rim is visible on **all four** edges: on a dark panel the unlit edge must read at least +40 levels over the interior, not +7.
12. It was looked at on the running build at 1280x800, and whatever the change made unnecessary was deleted.

G11a. **Paint order.** Anything that samples the scene is painted after the scene. The window's derived face sampled an empty backplate for a whole run because the window was painted before the background was built, and came out a uniform 41 - which is what the face gives a black sample. The same will be true of the blur under the second window.


G11b. **The blur test.** A surface that blurs what is behind it must show the same gradient through it that the surface beside it shows: at least thirty pixels of falloff, one level per pixel, and softer rather than harder than the panel it sits on. Measured on the second window at x=600 on 28 Dec, after the backdrop was taken from the composited frame: red 79,36,28 at y=524 falling to 59,38,41 at y=556, one level a pixel over thirty-six, against the panel's own thirty at x=200. Before it, the same ridge inside the window fell from 68,39,32 to 50,40,45 in **two** pixels. A step is a missing blur, and the number that proves it is the span.

A window's backdrop is its own buffer, taken from the composited frame at the moment the window is painted - so it holds the panels, their shadows and their rims, and the window is not in its own backdrop. The downsample and the blur radius are the panel's own, and the radius is stated in **output** pixels: the same number applied on the quarter-scale grid is four times the radius, and a window four times blurrier than the panel beside it reads as fog.

G11c. **The rim is a distance ramp, not an outline.** For each pixel inside the surface, take the signed distance to the edge; the rim is a ramp over the first three pixels of it, so its strength is a function of depth and nothing else. Colour it from the distance field's own gradient - the outward normal - against the light: the lit side is the surface's own colour brightened, the unlit side is the surface's own colour. The straight runs and the arcs are then one expression, a corner cannot break, and no stub can exist.

Walking the outline produced all three failures at once: a one-pixel stroke of (151,144,143) on a fill of (71,38,35), neutral grey on a warm surface; a dimmer arc with a tick sticking out where it met the straight edge; and the wrong edges lit, because the walk had no normal. Measured after: the left edge 140,75,69 at the edge falling to 71,38,35 over three pixels, the bottom 76,48,50 falling to 59,39,40 - a light below and to the left.

**The unlit side is a floor, not nothing.** A pane in a lit room has an edge on its shadow side too: darker than the fill, and a touch more saturated, because the light that passes through glass and bends leaves the shadow edge carrying the colour. Without it the boundary dissolves into whatever the surface sits on and the surface stops reading as an object, however good its gradient is. Measured: the top edge 61,34,31 against a fill of 66,38,35, ramping back to the fill over three pixels; the right edge 45,36,38 against 50,41,45. Both are the same ramp as the lit side, one more term in the same expression.

**The gain is a function of the size.** A small surface has less rim to carry its edge, so it gains more per pixel; a large one gains less. The constant is anchored per 280 pixels of short side and clamped, the way the face's falloff is a function of the rectangle, so a future window does not arrive looking wrong because nobody retuned a number.


G11d. **The corner composite.** A rounded surface is not a rectangle, and its layer buffer is. Outside the corner the destination must keep what it had - the scene - and the edge pixels must be the layer mixed with the destination by the shape's own coverage: source times coverage plus destination times one-minus-coverage. A straight copy of the rectangle paints the layer's untouched buffer, which is zero, which is a black wedge through every corner on the screen. It was there on all four panels and invisible at 1:1 for a whole night.

The test is the one this guide keeps returning to: at a corner, the pixel just outside the rounded edge must equal the scene's own value there, to the level. Measured after the fix on the overview panel's top-left: 12,10,20 at (112,24) and 9,7,17 at (113,25), against the scene's 15,13,24 just outside. Before: 0,0,0.


G11e. **Elevation carries the separation, not the rim.** A window whose face is derived from the panel under it through the same function, then lifted by three percent, comes out the same value as that panel - measured 72,38,34 on the panel against 71,38,35 on the window at y=450. Two planes at different heights cannot be the same colour, and when they are, the only thing telling the eye there are two objects is the rim, which is why the rim had to shout and why the result reads as a frame inside a frame.

`SURFACE_ABOVE` is a real lift, sized to the shadow it casts. At white 0x13 over the face the window reads 98,81,79 against the panel's 71,41,34 - a delta of 27, 40 and 45 levels, visible with the rim off. The rim then goes quiet on both surfaces: the same ramp, the same coverage, the same light, one rule for every surface in the system, differing only in elevation and size.

Known weakness: a white lift costs chroma in proportion to how far it lifts, so the window's warm face goes grey as it rises. A multiplicative lift holds the hue; it is the next thing to try if the grey reads wrong.


G11f. **Elevation multiplies.** Lifting a colour means more light on it, not white paint over it. An additive white lift can only move every channel toward white, so the further it lifts the more of the hue it spends: measured, white at 0x13 took a warm face of 71,41,34 to 98,81,79, a warm surface turned mauve. A multiplicative lift of 1.38 puts the red channel the same 27 levels up and leaves the hue where it was - 88,30,20 against the panel's 56,31,26.

G11g. **Text is a function of the face.** A secondary colour chosen against a dark face measures 2.19 to 1 against a lifted one - unreadable - because the face rises and the constant does not. The mix toward white is the smallest that reaches 4.5 to 1 on the face the text actually lands on. On a strongly saturated face that mix is nearly white, so the title and the subtitle converge in value. Hierarchy then has to come from the type: the scale gained one step, `DISPLAY` at Sans28, and a window's title uses it. Measured, the title's cap height is 21 pixels against the caption's 10 - a factor of 2.1, distinguishable with the colour difference removed, which is the test.

G11h. **A bevel is a suggestion.** The ramp reached 88 at the edge against a face of 49 and was the loudest thing on the screen; quieting the rim could not quiet it, because the edge was never only the rim. At four tenths it reads 84,73,71 - still above the face, no longer a line.


G11i. **Elevation is one curve.** A surface's height, the light it gains and the shadow it casts are one thing, not three numbers that happen to agree. The three points measured on 28 Dec, at 1280x800:

  the panel itself        the reference; its face is what a window derives from
  the window              1.19x its own face, mixed 18 percent toward its white point: 76,35,27 against the panel's 56,31,26
  the shadow beneath it   0x00 at full opacity, blur order 10: 5,2,2 against the panel's 47,24,26 below it, about forty levels down

A new surface is placed on that curve - pick its height, read the lift and the shadow off the same line - rather than given a lift and a shadow that were tuned separately. The ratio is what says a surface floats; either number alone can be made to look right on one screen and wrong on the next.

The whiten is not decoration. Light landing on a translucent surface carries the white of the scene, so a bright lift is slightly desaturated, and a face that keeps its full saturation at every height reads as painted rather than as lit - a saturated slab of the colour behind it.


G11j. **A lens bends what is beyond its edge.** The bevel's refraction displaces the backdrop sample outward, along the distance field's normal: 20 pixels at the boundary, falling to zero over the 16-pixel band, so the band carries a compressed image of what lies past the edge. Sampling inward can only show the pane's own tint, which is nearly uniform across the band, and the first version of this was invisible for exactly that reason - the numbers were right and there was nothing to bend.

The backdrop is kept 22 pixels outside each panel, so the sample has room: the margin must reach as far as the shift plus one pixel for the bilinear pair. The band still carries the tint and the blurred backdrop, which is what keeps it reading as glass rather than as a hole.

G11k. **A shadow may not flatten what it falls on.** Full opacity cost the backplate its detail under the panels - the block detail went 2.07 to 0.85 - and a shadow that flattens the scene is not a shadow. The detail wins: the shadow reads about 15 levels rather than 42, and the window still floats because its face stands 20 above the panel. If both are ever needed, the shadow has to darken without covering.


G11l. **A raised element is the material, not white over it.** `RAISED` was white at eight percent, which lifts every channel toward white: the command field inside the bar measured saturation 3.9 against 22 to 24 everywhere else - the last neutral on the screen, in the element a person types in. It is the material's own colour at the same alphas now (0xffc49e at 0x0a), and the field reads 66,50,39 at hue 24, saturation 26, against the bar's 31,23,19 at hue 20, saturation 24. Any future "step above a surface" is a lighter version of the surface, never white on top of it.

**Known trap, not fixed:** the bleed rects that make a surface flush with the screen edge live in two places - `Layout::for_screen` and the `*_RECT` constants in `os/src/main.rs` that size the panel buffers. They disagreed once and the buffers overran, which is a panic at boot rather than a visual defect. They are in step now; making the constants derive from the layout is the next thing that will bite.


G11m. **The bevel band belongs to every surface.** A window refracts through the same band a panel does: the same `refraction::paint`, the same width, the same tint, the same outward displacement and the same falloff, from a full-resolution copy of the frame taken with the backdrop margin around the window. Measured on the window's left edge at y=450: the band's edge pixel reads 108,85,71, the band falls to 76,58,48 two pixels in and climbs smoothly to the face's 92,73,63 by fourteen pixels in, against the panel's own band which runs the same shape. That was the last structural difference between a window and a panel; what is left is elevation.

Two traps, both hit once: the band's buffer must be copied while its origin is its own top-left, because the destination rectangle is checked against the surface's bounds and with the origin already moved the copy writes nothing and the band refracts black; and the origin afterwards is minus the margin, not minus the window's screen position, because the window paints in canvas coordinates.


G12. **A surface may not contain another surface with its own rim.** This is the thing that keeps coming back one level down: a panel inside the desktop, a card inside the panel, a selected row inside the card. Every level looked reasonable on its own and the whole screen read as boxes inside a box.

What groups things is space and alignment, not a second rectangle. A card at rest draws nothing; a selected row is a lightness step across the row with no rounded box, no rim and no accent. The only drawing inside a surface is type, and the state that type is in.

G12a. **Shadows are softness, not darkness.** A shadow reads as elevation through how slowly it falls off. Measured on the window's bottom edge after the change: the largest single-pixel step anywhere in the profile is 4 levels, and its darkest point sits about 8 levels below the surface it falls on. Before: a 26-level step in one pixel, darker than the surface, which reads as a stain. One function and one set of constants for every surface.

G12b. **Air is a ratio, not a number.** The window's title sits 25 px from its own edge on a 420 px window - 0.060 of the short side. The Overview panel's title sits 24 px from a 876 px panel - 0.027. The same material at the same inset is twice as cramped at twice the size; a panel's padding has to be a fraction of the surface, not a constant.


G12c. **Rhythm comes from a scale, not from a ratio.** Padding is absolute - the window's title and the Overview panel's title both sit about 24 px from their own edge - and scaling it to the surface would make a big panel look like it is hiding in a box. What differs between a generous surface and a cramped one is the *contrast* between the gaps: the space between sections is the larger end of the scale and the space inside a section is the smaller end, so the eye gets a repeating beat.

The scale is 4, 8, 12, 16, 24, 32. As applied: heading to subtitle 4; subtitle to the first section 24; section to section 24; inside a section 16 and 8; the panel's own inset 16; the gutter between two surfaces 16. Every gap on the screen is one of those six numbers.

G12d. **The rim is a fixed number of levels, and it takes them from the face.** A percentage of the surface's own value is a different edge on every surface: the window's face is bright, so a percentage of it was a rim you could follow with your eye, and a panel's face is dark, so the same percentage was nothing at all. That is why every panel's left edge was a dark line while the window's was a light one, and why the fix looked like a colour problem when it was an arithmetic one. The rim adds the same number of levels to every face - seventeen over the face it sits on - and scales the surface's own colour so the hue survives.

It reads that colour from where the face has settled, a little inside the bevel band, and not from the pixel it is painting. That pixel is the bevel's: the backdrop refracted, dark, and different on every surface. Lifting it is lifting the wrong number, and it is why the window's rim moved whenever its bevel did.

One light for the room. The direction is the scene's light taken from the middle of the screen, not from each surface's own centre: a per-surface direction made the rail's left edge the shadow side - the rail sits to the left of the light - and the right panel's edge several times the rail's, because each surface was lit by its own distance to the light. Every surface is lit from the same direction, and the left edge of all five is lit by the same amount.

Measured 28 Dec, edge against the face at the same height: window +17/+13/+11, rail +17/+13/+10, Overview +17/+13/+10, Performance +17/+13/+10, command bar +23/+16/+5 (its face is the sixteen-pixel band between its own edge and the field inside it, so the same absolute lift is a larger step on a darker face). The shadow side is the top edge, at -4 to -8 everywhere.

G13. **Focus is a step in the rim's own language, not a different treatment.** The focused window carries the full rim lift - the same seventeen levels every panel's left edge carries - and an unfocused one a smaller amount of the same expression, same light, same ramp. Measured 28 Dec on the two windows at rest: the focused window's left edge is +17/+13/+11 over its own face, the unfocused one +6/+3/+5, and both numbers follow the window when the focus moves rather than belonging to the surface. A focused window is also the top of the stack, which is the same statement in geometry.

A window is dragged by its body, and its glass settles when the pointer lets go rather than during the move: rebuilding a refraction every frame of a drag is a window that drags at the speed of the blur. The backdrop a window's glass samples is the desktop's own canvas, never the screen, because the screen at a window's own rectangle is the window.

## 8 Current deviations

Where the tree does not yet follow this guide. Each is a decision for him, not a licence. Items marked superseded have been replaced by a rule above; do not keep both.

1. `motion::Spring` integrates with semi-implicit Euler (`motion/src/lib.rs:69-80`), so a dropped 50 ms frame bends the trajectory. The solver becomes the closed form in §4; the API stays.
2. `motion::Animated`, `tokens::curve` and the `duration_*` tokens are duration curves, forbidden by §4. They drive hover, press, focus and arrival (`desktop/src/lib.rs:889-918`).
3. The bevel is a parabola, fixed at 16 px deep with a 20 px outward shift (`glass/src/refraction.rs:128-135`). Superseded by §3.1: arc profile, `B` and `A` size-adaptive, displacement inward. One change, and `MARGIN` can then fall from 24 to 8.
4. The face does not exist. Every panel is a fixed `PANEL_TINT` at 32 percent, which is why the panels stay grey over any backdrop (`tokens/src/tokens.rs:30`). Superseded by §3.2; the tint survives only for `NoBackdrop`. Corrected 28 Dec: the first version of §3.2 carried the library's dark constants (0.125 / 1.125, slope 1.0). Measured against Apple's over-dark reference they transmit 100 percent of the backdrop range where Apple transmits 6, and they put a dark panel at sRGB 51 where Apple reads 29. Replaced by the measured line `0.107 + 0.063 L` in encoded sRGB. The 0.125 / 1.125 pair survives nowhere.
5. There is no rim base and no dark hairline: the rim is Fresnel times a sheen with a 0.25 floor, 1 px wide, measured at +52 on the lit edge and +7 on the unlit one. Superseded by §3.3.
6. The blur runs on sRGB bytes (`glass/src/glass.rs:362-425`), so it is a gamma-space Gaussian. §3 G12 requires linear light. This is the same error other implementations compensate for with a per-mode weight; we fix it instead.
7. Saturation is not modulated by the backdrop, and there is no edge bleed on large surfaces. §3 G5 and G6.
8. `Shape::squircle` uses exponent 4 at radius `r` (`gfx/src/shape.rs:76-81`). Apple's corner is 2.79 at extent 1.30r, so ours is tighter and boxier. `Shape::rounded` still exists for two tests; S10 keeps it out of surfaces.
9. `Glass::rebuild` captures the backdrop from the screen buffer, correct only while panels do not overlap. G15 makes that a rule; nothing enforces it yet.
10. `tokens::glass::IOR` is not an index of refraction: the shift is `max_shift * (IOR - 100) / 50`, so 150 is a gain of 1.0. It is replaced by `A` and `B` above; do not compute Snell with it.
