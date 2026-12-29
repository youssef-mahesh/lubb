# The material: four values, and the one the desktop ships

Written 29 Dec 2026, after the Apple edge measurement in `apple-glass-edge.md`.
This file started as a plan and is now the record of what was built.

## The capture's numbers, and what of them exists at 1x

The capture gives three lengths in points, at 3x. Our framebuffer is 1x, so one
point is one pixel, and two of the three are smaller than a pixel.

| Apple, from the capture | in points | in our pixels | can it be drawn at 1x |
| --- | --- | --- | --- |
| rim width | 1.0 pt | 1 px | yes, at the floor |
| unfrosted band inside the edge | 0.7 pt | 0.7 px | no: sub-pixel |
| frost sigma | 0.69 pt | 0.69 px | no: sub-pixel |
| displacement at the rim, bounded | under 18.7 pt | under 18.7 px | yes |

The tight material is the nearest representable version of those: the frost
drops both Gaussian passes so only the 4x4 downsample's own box is left, a
Gaussian of sigma 1.12 px, and the displacement clamps at 18 px.

**The tight material is not Apple's material and must never be described as it.**
Apple's material at our resolution would be one pixel of rim, one pixel of band
and one pixel of blur, which is a tint rather than a sheet of glass.

## The four materials

| name | base Gaussian | frost cloud | sigma on screen | displacement |
| --- | --- | --- | --- | --- |
| `Current` | order 16 | yes | about 8 px, then the cloud over it | 60 px |
| `Mid3` | order 2 | no | 3.04 px | 60 px |
| `Mid4` | order 4 | no | 4.15 px | 60 px |
| `Tight` | none | no | 1.12 px, the downsample's own box | 18 px |

Measured on the same frame, with nine lines of Mono13 drawn into the backplate
behind the main panel, through the face: a nine-pixel high-pass, and one line's
p95 minus p5.

| material | detail through the face | line swing | reads as |
| --- | --- | --- | --- |
| `Current` | 0.54 | 18.0 | nothing: text behind a panel is erased |
| `Mid4` | 4.12 | 45.9 | bands |
| `Mid3` | 7.58 | 63.7 | bands, with more of the word shape left |
| `Tight` | 21.27 | 126.4 | words |
| sharp text outside the glass | 28.53 | 128.5 | - |

Every margin and gutter is byte identical across all four, which is what makes
the difference attributable to the glass.

## The material the desktop ships

**`Mid4`, and it is our choice rather than a copy of Apple's number.** It is the
value where text behind a panel reads as horizontal bands rather than as words,
picked by eye on the full frame at 1:1 with the measurement recorded above. The
other three stay behind `--material=` in the gallery for comparison.

## The rim

`Shape::rim` takes its width as an argument rather than reading `RIM_WIDTH`, and
the glass keeps it in a static with a setter, so one frame can be rendered with a
3 px rim and a 1 px one. One call site covers every surface: a panel and a window
both come through `Glass::rebuild`.

Mid4 both times, rim the only variable, across the main panel's left edge at row
400 and the top edge at column 600:

| | x=112 | x=113 | x=114 | x=115 (face) |
| --- | --- | --- | --- | --- |
| 3 px | 50.23 | 44.95 | 40.39 | 22.26 |
| 1 px | 44.95 | 20.19 | 21.12 | 22.05 |

| | y=24 | y=25 | y=26 |
| --- | --- | --- | --- |
| 3 px | 14.07 | 14.99 | 15.28 |
| 1 px | 14.99 | 10.64 | 11.64 |

31,429 pixels of 1,024,000 change, by up to 113 levels a channel.

**The rim ships at one pixel.** He looked at the 1 px frame and said the look
pleases him, so that is the value. Two and three are reachable through the
gallery's `--rim=` and are kept for comparison; two was offered and was never
rendered, so nothing here describes what it looks like.

The two readings that were on record before he chose: 3 px, because the ramp is
the only one that reads as a lit edge rather than as a drawn line, and 1 px,
because it is the capture's width and the edge keeps its boundary at it. He took
the second.

At 1 px the rim stops being a rim and becomes a single pixel, but the panel does
not lose its boundary: that pixel sits 21 levels above the scene on the lit edge,
and the face itself differs from the scene behind it. The top edge is weak at
both widths, 14.99 against a scene of 11.43, because the light is behind that
edge rather than on it; that is the light's geometry and not the width.

## The trap this session hit

`cargo test --workspace` builds examples, and an example in `crates/glass` that
compiles under `cargo build -p lubb-glass --example` fails under the workspace
build with "cannot find function" against the crate it imports. It is
reproducible, so keep host renderers out of `examples/` until it is understood;
`tools/measure/backdrop_render.rs` is there for that reason.

## Still open

The unfrosted band has no counterpart: a panel's bevel samples the frosted copy,
so the band is frosted by construction, and making it unfrosted is a second
sample path rather than a number. Nothing in the material sets it, and it is not
built. It waits until the material and the rim are settled, and they now are.

This file is closed. The material is mid4 and the rim is 1 px; both are recorded
above with the numbers they were chosen on.
