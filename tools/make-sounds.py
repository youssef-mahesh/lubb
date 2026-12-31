#!/usr/bin/env python3
"""The system sounds, generated rather than found.

Five short sounds, 48 kHz, 16-bit, mono, written as WAV because the container is
the only thing a wave file adds: the bytes after the 44-byte header are the PCM
the HDA driver hands to a buffer descriptor list.

    startup       a low warm swell of air rising and settling, under two
                  seconds, ending on a soft major third
    notification  one soft marimba-like tap
    click         the shortest possible: a filtered noise tick under 30 ms
    error         the same tap, lower, with a slight downward bend
    shutdown      the startup swell, reversed

Every sound is synthesised here from a seed, so the files are reproducible and
the repository carries the recipe rather than only the result. Nothing is
sampled from anything: the noise is a seeded generator, the tones are sine
partials, and the "air" is noise through a one-pole low-pass with a moving
cutoff.

Run from the repository root:

    python3 tools/make-sounds.py

It prints what it made and measures it: duration, peak, RMS and the level at the
frequencies the sound is supposed to contain, so a file that is silent, clipped
or the wrong length says so instead of being committed.
"""

import array
import math
import os
import random
import struct
import wave

RATE = 48000
OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "assets", "sounds")

# A major third: 220 Hz (A3) and 277.18 Hz (C#4), the interval the startup ends
# on. The error sound is the notification tap a fifth lower, which is the same
# interval down rather than an unrelated pitch.
A3 = 220.0
CS4 = 277.183
NOTIFICATION_PITCH = 523.251   # C5, a marimba bar's fundamental
ERROR_PITCH = NOTIFICATION_PITCH * 0.667   # a fifth below, then bent down


def envelope(count, attack, decay, curve=4.0):
    """An attack that is a fraction of a second and a decay after it, in [0, 1]."""
    out = []
    attack_samples = max(1, int(attack * RATE))
    for i in range(count):
        if i < attack_samples:
            out.append(i / attack_samples)
        else:
            t = (i - attack_samples) / max(1.0, (count - attack_samples))
            out.append(math.exp(-curve * t) * (1.0 - t))
    return out


def one_pole_lowpass(samples, cutoff_hz):
    """One pole, in place of a filter design: enough to shape noise into air."""
    alpha = 1.0 - math.exp(-2.0 * math.pi * cutoff_hz / RATE)
    state = 0.0
    out = []
    for value in samples:
        state += alpha * (value - state)
        out.append(state)
    return out


def highpass(samples, cutoff_hz):
    """The complement of the one pole: what the low-pass threw away."""
    low = one_pole_lowpass(samples, cutoff_hz)
    return [samples[i] - low[i] for i in range(len(samples))]


def mix(*parts):
    length = max(len(p) for p in parts)
    out = [0.0] * length
    for part in parts:
        for i, value in enumerate(part):
            out[i] += value
    return out


def silence(seconds):
    return [0.0] * int(seconds * RATE)


def noise(count, seed, amplitude=1.0):
    generator = random.Random(seed)
    return [generator.uniform(-amplitude, amplitude) for _ in range(count)]


def startup():
    """A swell of air that rises and settles, and two tones that end as a third."""
    seconds = 1.8
    count = int(seconds * RATE)
    air = noise(count, seed=7)
    # The cutoff rises from 300 Hz to 1.6 kHz over the first second, then falls
    # back: the air comes up and settles rather than swelling to the end.
    shaped = []
    state = 0.0
    for i in range(count):
        t = i / count
        rise = min(1.0, t / 0.55)
        cutoff = 300.0 + 1300.0 * rise - 500.0 * max(0.0, t - 0.55)
        alpha = 1.0 - math.exp(-2.0 * math.pi * cutoff / RATE)
        state += alpha * (air[i] - state)
        shaped.append(state)
    # A slow amplitude swell with the peak at 60% of the sound.
    swell = []
    for i in range(count):
        t = i / count
        swell.append(math.sin(math.pi * min(1.0, t / 0.6) / 2.0) ** 2 * (1.0 - 0.35 * max(0.0, t - 0.6)))
    air_part = [shaped[i] * swell[i] * 0.55 for i in range(count)]

    # The two tones: they arrive with the air and hold to the end, the upper one
    # a little quieter, which is what makes an interval sound warm rather than
    # like two oscillators.
    tones = []
    for i in range(count):
        t = i / RATE
        level = min(1.0, (i / RATE) / 0.9) ** 1.5
        level *= 1.0 if t < seconds - 0.25 else max(0.0, (seconds - t) / 0.25)
        tones.append(level * (0.30 * math.sin(2 * math.pi * A3 * t)
                              + 0.20 * math.sin(2 * math.pi * CS4 * t)
                              + 0.06 * math.sin(2 * math.pi * 2 * A3 * t)))
    return mix(air_part, tones)


def marimba(pitch, seconds, bend=0.0, seed=11):
    """A struck bar: fast attack, exponential decay, a couple of partials.

    A marimba bar's overtones are not harmonic; the second partial of a bar is
    about 4x the fundamental, which is why this sounds like wood and not like an
    organ. `bend` slides the pitch down over the decay, in fractions of a tone.
    """
    count = int(seconds * RATE)
    out = []
    phase = 0.0
    for i in range(count):
        t = i / RATE
        glide = pitch * (1.0 - bend * (i / count))
        phase += 2.0 * math.pi * glide / RATE
        decay = math.exp(-6.0 * t / seconds)
        attack = min(1.0, t / 0.004)
        out.append(attack * decay * (0.62 * math.sin(phase)
                                     + 0.22 * math.sin(4.0 * phase) * math.exp(-2.0 * t / seconds)
                                     + 0.08 * math.sin(9.0 * phase) * math.exp(-4.0 * t / seconds)))
    # The strike itself: a few milliseconds of noise where the mallet meets wood.
    strike = noise(count, seed=seed, amplitude=0.25)
    strike = highpass(strike, 2500.0)
    strike_env = envelope(count, 0.0005, seconds, curve=30.0)
    return [out[i] + strike[i] * strike_env[i] * 0.5 for i in range(count)]


def click():
    """Under 30 ms: a noise tick with no tail to speak of."""
    count = int(0.012 * RATE)
    body = highpass(noise(count, seed=3), 4000.0)
    env = envelope(count, 0.0004, 0.012, curve=9.0)
    return [body[i] * env[i] * 1.6 for i in range(count)]


def normalise(samples, peak=0.89):
    highest = max(1e-9, max(abs(value) for value in samples))
    return [value * (peak / highest) for value in samples]


def write(name, samples):
    path = os.path.join(OUT, name + ".wav")
    pcm = array.array("h")
    for value in samples:
        clipped = max(-1.0, min(1.0, value))
        pcm.append(int(round(clipped * 32767.0)))
    with wave.open(path, "wb") as handle:
        handle.setnchannels(1)
        handle.setsampwidth(2)
        handle.setframerate(RATE)
        handle.writeframes(pcm.tobytes())
    return path, pcm


def goertzel(pcm, frequency):
    """The energy at one frequency, in dB relative to full scale: a way to say a
    tone is really there without trusting the code that put it there."""
    coefficient = 2.0 * math.cos(2.0 * math.pi * frequency / RATE)
    s1 = s2 = 0.0
    for sample in pcm:
        s0 = sample / 32768.0 + coefficient * s1 - s2
        s2, s1 = s1, s0
    power = s1 * s1 + s2 * s2 - coefficient * s1 * s2
    amplitude = 2.0 * math.sqrt(max(0.0, power)) / max(1, len(pcm))
    return 20.0 * math.log10(max(1e-12, amplitude))


def report(name, path, pcm, tones):
    seconds = len(pcm) / RATE
    peak = max(abs(sample) for sample in pcm) / 32768.0
    rms = math.sqrt(sum((sample / 32768.0) ** 2 for sample in pcm) / max(1, len(pcm)))
    print(f"  {name:13s} {seconds:5.3f} s  {os.path.getsize(path):6d} bytes  "
          f"peak {peak:5.3f}  rms {20 * math.log10(max(1e-9, rms)):6.1f} dBFS")
    for frequency in tones:
        print(f"                {frequency:8.2f} Hz  {goertzel(pcm, frequency):7.1f} dB")


def main():
    os.makedirs(OUT, exist_ok=True)
    made = []
    for name, samples, tones in [
        ("startup", startup(), [A3, CS4]),
        ("notification", marimba(NOTIFICATION_PITCH, 0.42), [NOTIFICATION_PITCH]),
        ("click", click(), []),
        ("error", marimba(ERROR_PITCH, 0.5, bend=0.12, seed=13), [ERROR_PITCH]),
        ("shutdown", list(reversed(startup())), [A3, CS4]),
    ]:
        path, pcm = write(name, normalise(samples))
        made.append((name, path, pcm, tones))
    print("wrote 5 sounds to assets/sounds:")
    total = 0
    for name, path, pcm, tones in made:
        report(name, path, pcm, tones)
        total += os.path.getsize(path)
    print(f"total {total} bytes, {total / 1024:.0f} KiB, {RATE} Hz 16-bit mono PCM in WAV")


if __name__ == "__main__":
    main()
