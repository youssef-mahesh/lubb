# Apple's glass edge, measured out of the iOS 26 Photos segmented control

A measurement of the edge of one piece of Apple's glass, taken from a capture,
and a comparison of the numbers we ship against it. Written 29 Dec 2026.

The capture: <https://cdn.macstories.net/img_1489-1757681656466.jpeg>, the iOS 26
Photos library with the Years / Months / All segmented control floating over the
photo grid. 1320x605, sha256
`14bf9c4877097f5246193dd44dd34ec5ba9c73f5cbde6c3b2836294bebd4af27`. Reproduce
every number here with `tools/measure/apple_edge.py <the jpeg>`.

## The scale is inferred, not pinned

1320 px wide is 440 pt at 3x, the width of an iPhone 16 Pro Max. That is the
whole basis for 3x. It is not a device model.

If the page resized a 402 pt capture (1206 px at 3x) up to 1320, the effective
scale is 3.28 px/pt; a 393 pt capture (1179 px) upscaled gives 3.36. So every
length in points below carries a one-sided error of up to 12 percent, and it is
one-sided: the pixel numbers are exact, and only the conversion to points moves.
The null result in the last section does not depend on the scale at all.

## What the capture holds

The pill, from the row and column means and the rim's own edge:

| | px | pt at 3x | pt at 3.36 |
| --- | --- | --- | --- |
| height | 145.0 | 48.3 | 43.2 |
| width | 825.0 | 275.0 | 245.5 |

Above the pill, photo row 2 runs from y=257 to the pill's top edge at 376.5, and
it is the same photo that continues behind the pill's face. It carries one
strong horizontal feature, a bright band at rows 312 to 334, whose mean is 128 to
144 against 57 to 85 on either side. That feature is the landmark the bound at
the end is built on.

A 5 px vertical gap between two photo tiles, at x=525 to 529, crosses the pill
top to bottom and continues below it. It is the only sharp feature that survives
inside the glass, so it is what the frost is measured on.

## The rim, at the top edge

Mean luminance over x=300..760, against the face's own level just inside (61.5,
the mean of rows 382 to 392):

| row | mean | lift |
| --- | --- | --- |
| 376 | 62.53 | -0.5 |
| 377 | 102.35 | **+39.4** |
| 378 | 91.67 | **+28.7** |
| 379 | 80.11 | **+17.1** |
| 380 | 59.85 | -3.1 |
| 381 | 60.74 | -2.2 |
| 382 | 61.67 | -1.3 |

Three rows, falling 39.4, 28.7, 17.1, then nothing. At 3x that is a rim **1.0 pt
wide**. A straight line through the first and last of the three lands at 28.24
where the middle reads 28.68, so the ramp is straight to within half a level; the
measurement noise of the source is about one level.

The bottom edge reads wider and stronger, +24.7, +34.9, +48.3, +52.9 at rows 518
to 521 with a three-row tail, but the pill's bottom edge sits almost exactly on
the tile gap between photo rows 2 and 3, so that number is confounded by the
white gap showing through and it is not used as the rim's shape.

## The frost

The 5 px gap, measured across its own width:

| where | width at half maximum | peak over local base |
| --- | --- | --- |
| above the pill, sharp (row 370) | 4.96 px | 208 over 69 |
| inside the face (row 440) | 6.96 px | +29 over 57 |
| below the pill, sharp (row 540) | 5.12 px | +90 over 17 |

Row 350 is not used as the sharp reference: it carries a bright shoulder at x=520
that crosses the half maximum and doubles the measured width to 9.5 px.

A box of 5.0 px convolved with a Gaussian has a half maximum width of 6.96 px at
sigma 2.07 px. So the face's horizontal blur is **sigma 2.07 px, 0.69 pt at 3x**.

On the vertical side the same frost shows up as the collapse of the vertical
detail, the mean |dL/dy| over x=300..760:

| where | detail, levels per pixel |
| --- | --- |
| rows 340 and 360, above the pill | 14.5, 11.1 |
| row 377, first row inside | 14.6 |
| row 378 | 13.2 |
| row 380 | 5.2 |
| row 382 | 2.9 |
| row 388 | 1.8 |
| rows 400 to 500 | 0.25 to 0.75 |

The first two rows inside the edge are as sharp as the backdrop; from the third
row on the detail falls by a factor of five over about twenty pixels and then
stops. So the sharp band is **two pixels, 0.7 pt**, and the frost ramps in behind
it rather than starting at the rim. A sigma of 2 to 4 px accounts for the ramp, so
the frost reads as roughly isotropic and light, not as the heavy frost a
panel-sized sheet would carry.

## The displacement: this capture cannot support a profile

The intended method was row matching: for each row inside the band, find the row
above the pill whose horizontal profile it reproduces, and read the shift off
the match. It does not work here, and the failure is measurable rather than a
matter of opinion.

**1. The matching has no discriminating power.** Zero-mean normalised cross
correlation of high-passed horizontal profiles over x=440..580, sources 250 to
372, for the first 48 rows inside the edge:

- best scores 0.73 to 0.88, and the best match jumps between source rows that
  are 100 px apart from one row to the next: shifts of 5, 16, 129, 130, 131, 24,
  25, 87, 88, 116, 117, 118, 132, 120, 111, 32, 33, 34, 35, 51, 27, 28, 29, 30,
  31, 32, 58, 59, 45, 46, 47, 63, 139, 140, 141, 142, 143, 144, 145, 62, 63, 64,
  149, 150, 151, 174.
- the control: rows deep in the face, where no displacement can exist (430, 440,
  450), score 0.82 to 0.86 against the same sources. That is the same score as
  the band rows. The metric is not measuring the band; it is measuring that every
  row of this scene resembles every other one once the gap is high-passed.
- rows outside the pill match themselves at 1.000, which only shows the metric is
  sane.

**2. There is no vertical compression anywhere in the band.** A lens that
compresses the backdrop into the band raises the vertical detail above the
source's level. The source above the pill runs 11.1 to 14.5 levels per pixel and
the band's first two rows run 14.6 and 13.2, which is the same, not more; from
there it falls to 5.2 at row 380, 2.9 at 382 and 0.25 at 400. It never rises.
Whatever the band is doing, it is not visibly compressing the backdrop.

**3. The one strong landmark is not imaged anywhere inside the pill.** The bright
band at rows 312 to 334 sits 42 to 64 px above the top edge. A clean displacement
of 44 to 56 px at any depth in the band would print it at the band's first rows;
60 to 70 px would print it at rows 381 to 391. The row means inside the pill are
60 to 70 from row 381 to row 431, flat within 2 levels. It is not there.

**4. The gap does not move sideways.** Sub-pixel peak of the gap per row: 524.6
to 525.0 above the pill, 526.5 to 529.0 inside it, and no trend against depth
(528.3 at 3.5 px in, 527.8 at 23.5, 529.0 at 43.5, 527.0 at 63.5, 526.5 at
123.5). The scatter is 2.5 px and the sharp gap is itself asymmetric, so this is
an upper bound of about 4 px, not a profile.

**What the capture does not support:** the shape of Apple's displacement, the
band's width, or the push at the rim. The refracted content is at most two
pixels deep before the frost takes over, and the frost erases the very features a
row match needs. Any number for Apple's displacement profile out of this image
would be invented.

**What it does bound:** no clean displacement of 44 to 56 px (14.7 to 18.7 pt)
exists at any depth in the band, and the first 12 px of the band show no
compression.

## Our column against it

Ours, from `crates/tokens/src/tokens.rs`: band `min(h/4, 20)` px, push
`min(h/2, 60)` px, and `walk(d) = push * (1 - d/band)^2`. On a 1x framebuffer one
pixel is one point.

| depth | ours as shipped (band 20, push 60) | ours at the pill's height (band 12.1, push 24.1) | Apple |
| --- | --- | --- | --- |
| 0 px | 60.0 pt | 24.1 pt | not resolvable; 44-56 px excluded |
| 1 px | 54.2 | 20.7 | 45-57 px excluded |
| 2 px | 48.6 | 17.4 | 46-58 px excluded |
| 3 px | 43.4 | 14.4 | 47-59 px excluded |
| 4 px | 38.4 | 11.7 | below the noise |
| 8 px | 21.6 | 3.1 | below the noise |
| 12 px | 11.1 | 0 | below the noise |
| 20 px | 0 | 0 | - |

Our shipped column is at 60 pt at the rim and 48.6 pt at 2 px, and the capture
excludes a clean 45 to 57 pt at 1 px and 46 to 58 pt at 2 px. Even the column
scaled to the pill's own height, 24.1 pt at the rim, sits above the 18.7 pt
ceiling the capture allows to be clean.

Rim, measured the same way on our own frame (`docs/screenshots/lubb-desktop.png`,
row 400, the main panel's left edge at x=111): +27, +21, +15 over three pixels,
then the face. So ours is **3 pt wide against Apple's 1 pt**, and the relative
lift is comparable (0.79 of the face for ours, 0.62 for Apple's), so the
difference is width and not height.

Frost: ours is `BLUR_ORDER` 16 at `DOWNSAMPLE` 4, which is sigma
`sqrt(16/4) * 4` = 8 px = 8 pt, before the wider frost cloud. Apple's on this
control is 0.69 pt. That is twelve times the blur, and it is the largest single
difference the capture shows.

**Read the last two lines with their scope.** The capture pins a *small control*
with a light material. Our panels are 300 px and up, and Apple's window glass is a
different material from its control glass. The rim and the band scale with the
element in our own code; whether they scale the same way in Apple's is not
established by this image.

## What would settle it

A capture of a large Apple glass surface with a sharp, high-contrast feature
crossing its edge at a known distance, at 3x, with the device model pinned by
something better than the pixel width. A macOS 26 window over a screenshot with
text in it is the obvious candidate: text at 12 pt gives vertical strokes 3 to 4
px wide at 2x and the strokes are periodic, which is what a row match needs.
