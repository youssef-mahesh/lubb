# The tighter material: the numbers, what applies, and the work left

Written 29 Dec 2026, after the Apple edge measurement in
`apple-glass-edge.md`. Nothing here is built yet.

## The numbers, in the units the framebuffer actually has

The capture gives three lengths in points, at 3x. Our framebuffer is 1x, so one
point is one pixel, and two of the three are smaller than a pixel.

| Apple, from the capture | in points | in our pixels | can it be drawn at 1x |
| --- | --- | --- | --- |
| rim width | 1.0 pt | 1 px | yes, at the floor |
| unfrosted band inside the edge | 0.7 pt | 0.7 px | no: sub-pixel |
| frost sigma | 0.69 pt | 0.69 px | no: sub-pixel |
| displacement at the rim, bounded | under 18.7 pt | under 18.7 px | yes |

So the tight variant cannot be Apple's material at 1x, it can only be the
nearest thing that exists there: a one pixel rim, a one pixel unfrosted band, a
frost of sigma one pixel, and a displacement inside 18.7 px. That is the honest
translation and the report has to say so rather than quote 0.7 px as if it were
drawable.

Two of the three move a token: `BEVEL_RAMP` is 4 today and would be 1,
`BLUR_ORDER` is 16 at `DOWNSAMPLE` 4 (sigma 8 px) and sigma 1 px at the same
downsample is an order of 0.25, which the kernel cannot express because a
binomial of order n has sigma sqrt(n/4). A sigma of 1 px at a downsample of 4
therefore means `DOWNSAMPLE` 1 and `BLUR_ORDER` 4, which is a different code
path and a cost the glass does not pay today. That is the real shape of the
work and it is why this is a variant and not a token edit.

The displacement is the easy one: `push` from 60 to 18 px with `band` from 20 to
the 18.7 px the capture bounds, which changes nothing structural.

## What the capture does not license at panel size

The measurement is of a 48 pt control. Three reasons a 300 px panel may
legitimately differ, and each has to be stated rather than assumed:

1. **The rim scales with the element or it does not, and this capture cannot
   say.** Our own code takes the band as `min(h/4, 20)`, so it scales and then
   clamps; Apple's clamp is unknown. A 1 pt rim on a 700 px panel is one pixel
   of light on a very long edge, and that is a different object from a 1 pt rim
   on a pill.
2. **A panel's frost has a job a control's does not.** The guide's G19 says the
   panel is meant to destroy detail at 20 to 70 px, because a panel that
   preserves structure is a panel whose blur is not working. Sigma 0.69 pt keeps
   that structure. If the tight material is applied to a panel unchanged, G19
   is contradicted by construction, and the report has to say which rule wins
   rather than let both stand.
3. **The capture's frost was measured over a photo at 3x.** Our panels sit over
   a scene whose own detail is finer than a photo's, so the same sigma removes
   more of it, not less.

## The work, in order

1. **Fix the gallery.** It does not compile at HEAD and it did not before this
   session. The three deltas, from the compiler:
   - `kit::compositor` moved: `Compositor`, `Damage` and `Cursor` are in
     `desktop::compositor` now.
   - `GlassBuffers` has `wide_a` and `wide_b` where the gallery passes `scratch`,
     in two places, `desktop()` and `desktop_timing()`.
   - `Glass::rebuild` takes five arguments now: `screen`, `shape`, `tint`,
     `bevel`, `light`, where the gallery passes four.
   Then `cargo run -p lubb-gallery --bin gallery --target x86_64-unknown-linux-gnu`
   renders `gallery/desktop-<backdrop>.png` for each backdrop name.
2. **The material as a value**, the way the backdrop now is: a `Material` enum in
   the glass crate with the current numbers as one variant and the tight numbers
   as the other, chosen at runtime, current as the default. Not a token edit,
   because the frost's order and the downsample change with it.
3. **The frames.** The same desktop both ways at 1280x800, plus one 4x crop of
   the same corner in each, cropped to the same pixel rectangle so the rim and
   the frost are compared directly rather than by eye across two images.

## The trap this session already hit

`cargo test --workspace` builds examples, and an example in `crates/glass` that
compiles under `cargo build -p lubb-glass --example` fails under the workspace
build with "cannot find function" against the crate it imports. Whatever the
cause, it is reproducible, so keep host renderers out of `examples/` until it is
understood; `tools/measure/backdrop_render.rs` is there for that reason.
