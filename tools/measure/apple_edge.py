#!/usr/bin/env python3
"""Measure the edge of Apple's glass out of the iOS 26 Photos segmented control.

    python3 tools/measure/apple_edge.py /path/to/img_1489.jpeg

The capture is <https://cdn.macstories.net/img_1489-1757681656466.jpeg>, 1320x605,
sha256 14bf9c4877097f5246193dd44dd34ec5ba9c73f5cbde6c3b2836294bebd4af27.

Every number in docs/measurements/apple-glass-edge.md comes out of this file.
It needs numpy and Pillow and nothing else.

What it does not do: report a displacement profile. The last section shows why
the row match fails on this image, which is the honest result.
"""

import sys

import numpy as np
from PIL import Image

X0, X1 = 300, 760            # a window with no text in it
GAP = (525, 529)             # the 5 px gap between two photo tiles
TOP, BOTTOM = 376.5, 521.5   # the pill's edges, from the row means below
FACE_ROWS = (382, 392)       # the face's own level, just inside the rim


def load(path):
    rgb = np.asarray(Image.open(path).convert('RGB')).astype(np.float64)
    luma = 0.2126 * rgb[:, :, 0] + 0.7152 * rgb[:, :, 1] + 0.0722 * rgb[:, :, 2]
    return luma


def highpass(row, k=31):
    pad = np.pad(row, (k // 2, k // 2), mode='edge')
    return row - np.convolve(pad, np.ones(k) / k, mode='valid')


def zncc(a, b):
    a = a - a.mean()
    b = b - b.mean()
    na, nb = np.sqrt((a * a).sum()), np.sqrt((b * b).sum())
    if na == 0 or nb == 0:
        return 0.0
    return float((a * b).sum() / (na * nb))


def fwhm(xs, prof, base):
    """Width at half maximum of the bump in prof over base, by linear crossing."""
    half = base + (prof.max() - base) / 2.0
    above = np.where(prof >= half)[0]
    if len(above) == 0:
        return float('nan')
    lo, hi = above[0], above[-1]
    def cross(i, j):
        return xs[i] + (half - prof[i]) / (prof[j] - prof[i]) * (xs[j] - xs[i])
    left = cross(lo - 1, lo) if lo > 0 else xs[lo]
    right = cross(hi, hi + 1) if hi + 1 < len(xs) else xs[hi]
    return float(right - left)


def main(path):
    L = load(path)
    print('image %s  %dx%d' % (path, L.shape[1], L.shape[0]))

    # ---------------------------------------------------------------- geometry
    print('\n== the pill')
    for y in range(374, 380):
        print('  row %d  mean %7.2f' % (y, L[y, X0:X1].mean()))
    print('  top edge %.1f (row 376 is the last outside row, 377 the first inside)'
          % TOP)
    for y in range(520, 524):
        print('  row %d  mean %7.2f' % (y, L[y, X0:X1].mean()))
    print('  bottom edge %.1f' % BOTTOM)
    for x in range(250, 254):
        print('  column %d at y=447  %7.2f' % (x, L[447, x]))
    for x in range(1074, 1079):
        print('  column %d at y=447  %7.2f' % (x, L[447, x]))
    print('  height %.1f px = %.1f pt at 3x' % (BOTTOM - TOP, (BOTTOM - TOP) / 3.0))

    # ---------------------------------------------------------------- rim
    print('\n== rim at the top edge, mean over x=%d..%d' % (X0, X1))
    face = L[FACE_ROWS[0]:FACE_ROWS[1], X0:X1].mean()
    print('   face level (rows %d..%d) %.2f' % (FACE_ROWS[0], FACE_ROWS[1], face))
    for y in range(374, 384):
        print('   row %d  %7.2f  lift %+6.2f' % (y, L[y, X0:X1].mean(),
                                                 L[y, X0:X1].mean() - face))
    print('== rim at the bottom edge (confounded: the edge sits on a tile gap)')
    face_b = L[470:500, X0:X1].mean()
    for y in range(514, 524):
        print('   row %d  %7.2f  lift %+6.2f' % (y, L[y, X0:X1].mean(),
                                                 L[y, X0:X1].mean() - face_b))

    # ---------------------------------------------------------------- frost
    print('\n== the frost, from the %d px gap at x=%d..%d' % (GAP[1] - GAP[0] + 1, *GAP))
    xs = np.arange(GAP[0] - 20, GAP[1] + 21)
    # row 370 is the sharpest row above the pill; row 350 has a bright shoulder
    # at x=520 that crosses the half maximum and doubles the measured width.
    rows = {'sharp, above': 370, 'inside the face': 440, 'sharp, below': 540}
    widths = {}
    for name, y in rows.items():
        prof = L[y, xs]
        base = float(np.median(np.r_[prof[:10], prof[-10:]]))
        w = fwhm(xs, prof, base)
        widths[name] = w
        print('   %-16s row %3d  base %5.1f  peak %5.1f  fwhm %5.2f px'
              % (name, y, base, prof.max(), w))
    d2 = widths['inside the face'] ** 2 - widths['sharp, above'] ** 2
    if d2 > 0:
        sigma = np.sqrt(d2) / 2.3548
        print('   implied horizontal blur sigma %.2f px = %.2f pt at 3x'
              % (sigma, sigma / 3.0))

    print('\n== vertical detail, mean |dL/dy| over x=%d..%d' % (X0, X1))
    print('   (row 440 is the text, not the frost)')
    for y in (340, 360, 376, 377, 378, 380, 382, 388, 400, 440, 500):
        print('   row %3d  %6.2f' % (y, np.abs(L[y + 1, X0:X1] - L[y, X0:X1]).mean()))

    # ---------------------------------------------------------------- row match
    print('\n== row matching inside the band: the method fails on this capture')
    wx = slice(440, 581)
    sources = list(range(250, 373))
    src = {s: highpass(L[s, wx]) for s in sources}
    print('   target  best source  shift   score')
    for y in range(377, 400, 2):
        t = highpass(L[y, wx])
        scored = sorted(((zncc(t, src[s]), s) for s in sources), reverse=True)
        print('   %4d    %4d        %5.1f   %5.3f' % (y, scored[0][1],
                                                      y - scored[0][1], scored[0][0]))
    print('   control: rows deep in the face, where no displacement can exist')
    for y in (430, 440, 450):
        t = highpass(L[y, wx])
        scored = sorted(((zncc(t, src[s]), s) for s in sources), reverse=True)
        print('   %4d    %4d        %5.1f   %5.3f' % (y, scored[0][1],
                                                      y - scored[0][1], scored[0][0]))
    print('   control: rows outside the pill match themselves')
    for y in (330, 360):
        t = highpass(L[y, wx])
        print('   %4d    %4d        %5.1f   %5.3f'
              % (y, y, 0.0, zncc(t, highpass(L[y, wx]))))

    # ---------------------------------------------------------------- sideways
    print('\n== the gap\'s sub-pixel peak, per row')
    def peak(y):
        p = L[y, xs]
        w = np.clip(p - np.convolve(np.pad(p, (7, 7), mode='edge'),
                                    np.ones(15) / 15, mode='valid'), 0, None)
        return float((xs * w).sum() / w.sum()) if w.sum() > 0 else float('nan')
    for y in (340, 360, 375):
        print('   above %4d  %.2f' % (y, peak(y)))
    for y in range(380, 522, 20):
        print('   inside %4d  %.2f  (depth %.1f)' % (y, peak(y), y - TOP))

    # ---------------------------------------------------------------- bound
    print('\n== the landmark above the pill is not imaged inside it')
    print('   the bright band in the photo above (mean over x=300..1050):')
    for y in range(306, 340, 4):
        print('   %4d  %7.2f' % (y, L[y, 300:1051].mean()))
    print('   row means inside the pill, flat to within two levels:')
    for y in range(380, 434, 6):
        print('   %4d  %7.2f' % (y, L[y, 300:1051].mean()))
    print('   a clean 44 to 56 px displacement would print the band at the first')
    print('   rows of the band; 60 to 70 px at rows 381 to 391. Neither appears.')

    # ---------------------------------------------------------------- ours
    print('\n== our column (crates/tokens/src/tokens.rs): walk(d) = push*(1-d/band)^2')
    print('   depth   as shipped (20/60)   at the pill height (12.1/24.1)')
    for d in (0, 1, 2, 3, 4, 8, 12, 16, 20):
        a = 60.0 * max(0.0, 1 - d / 20.0) ** 2
        b = 24.1 * max(0.0, 1 - d / 12.1) ** 2
        print('   %3d px  %10.1f pt        %10.1f pt' % (d, a, b))


if __name__ == '__main__':
    main(sys.argv[1] if len(sys.argv) > 1 else 'img_1489.jpeg')
