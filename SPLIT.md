# The crate split: where it stands

One dependency direction, bottom to top. Nothing below may import anything
above it, and `tools/check-deps.sh` fails the build if it does.

    tokens  -> gfx -> { motion, glass, type } -> widgets -> desktop -> kernel

## Done and verified (ISO built, booted, framebuffer compared)

| crate | holds | depends on |
| --- | --- | --- |
| `crates/tokens` | colour, curve, token table, theme, scene data, type scale | nothing |
| `crates/gfx` | surface, blend + sRGB tables, shape field, stroke, number formatting | tokens |
| `crates/motion` | springs, curves, animated values | tokens |
| `crates/glass` | refraction, blur, bevel, shadow, scene painting | tokens, gfx |
| `crates/type` | build-time atlas, atlas, text layout | tokens, gfx |
| `crates/widgets` | nine components, ten icons | tokens, gfx, motion, glass, type |
| `desktop` | the four zones | widgets and everything below |
| `kit` | what is left: the compositor and the service traits, re-exporting the crates above so old paths still resolve | all of the above |

Three boundaries had to become traits rather than just moves:

* `gfx::blend::Blend` - the blend needs the sRGB tables, the colour does not.
* `glass::backdrop::Backdrop` - the scene is data in tokens; painting it needs a surface.
* `ty::text::FaceOf` - the type scale is data; which atlas face draws it is type.

## Next

1. `abi`: lift the service traits out of `kit/src/service` and the present
   contract out of `kit/src/compositor`, and move `gfx::surface` down into it
   (surface, rect, pixel format, event queue, clock). Then `gfx` depends on
   `abi` and `kit` disappears.
2. Kernel split: `kernel/boot` (entry, Limine handoff, memory map),
   `kernel/arch` (GDT, IDT, interrupts, port IO), `kernel/drivers` (PS/2,
   framebuffer, serial), `kernel/core` (frame loop, service implementations).
3. One host test per crate: tokens (theme parses a file), gfx (a shape covers
   the pixels it should), glass (a panel blurs what it covers), motion (a
   spring settles), type (an advance equals the sum of the glyph advances),
   widgets (every component paints in all five states).
4. README, repackage, video.

## Backups

`/tmp/os-green.tar.gz` - the tree before the split began.
`/tmp/os-split3.tar.gz` - the tree with tokens, gfx, motion, glass and type.
