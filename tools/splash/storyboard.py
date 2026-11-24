"""Boot splash storyboard, rendered pixel-exact.

1. The logotype "L⌂UDEN" (assets/logotype.svg): white letters, red house as
   the A, on black; letters as high as the house of the round logo.
2. The letters fade, the red house glides to the logo's place (same size and
   shape as the house of assets/logo.svg).
3. The red disc grows behind it and swallows the red house (no faint lines:
   the house shows only as the white line draws).
4. The line draws itself (render_splash.Reveal: straight segments, the join
   appears with the inner roof).
5. The small logotype with the slogan fades in under the logo.
Timings are 1.5x the first version, at 60 fps, so the motion stays smooth.
6. The PanelOS logo takes over (the start-up part): the logotype and the
   white line fade, the red disc shrinks into the first dot of the PanelOS
   mark (LAUDEN red to Signal), the mark writes itself with the timing of
   MorseWrite (app/ui/loading.slint; the last dot with the brand film's small
   overshoot), the name rises in under it (the stacked logo, mark unit 16 px).
   The start-up tone (branding/kit/sound/panelos-start-up.wav, P in Morse)
   sounds with the mark: each element's onset with the picture in which that
   part of the mark appears (the player starts the sound on the same clock).
Then the name dims and a soft light band runs across it, at least once and
on until the panel app has started (it may wait for the network, the panel
is no use without it); the player fades back to the finished picture before
the app's first frame. The app starts from that picture (app/assets/start.rgba,
the same pixels in layers) and opens it onto its pages.

Writes for the panel:
  splash.bin      delta frames and the tone for nspanel-splash (format: see write_bin)
  start.rgba      the finished PanelOS picture in layers for the app (format: see write_layers)
  bootlogo.bmp    the first picture for the stock U-Boot (logo.bmp in the resource)
  preview.gif     the sequence (with --preview)

Usage: python storyboard.py <assets dir> <branding dir> <out dir> [--preview]
"""

import math
import struct
import sys
from pathlib import Path

import numpy as np
from PIL import Image

import render_splash as rs
import svgraster as sr

SIZE = rs.SIZE
FPS = 60                      # the panel refreshes at 60.1 Hz (REFRESH_HZ)
SLOW = 1.5                    # 1.5x the first timing
DIM = 0.6                     # waiting: the name's brightness outside the light band
BAND = 14.0                   # light band width (Gaussian sigma, px)
TILT_DEG = 15.0               # light band slant from vertical (its top ahead in the direction it runs)
FADE_S = 0.4                  # finished picture <-> dimmed name
SWEEP_S = 1.2                 # one pass of the light band
PAUSE_S = 0.4                 # dimmed pause between passes
LOOP_STEP = 2                 # light band frames every 2 ticks (30 fps)
LOGO_CY = 214                 # logo centre: logo + text block centred on the screen
# step 1: letter height = the round logo's house height (10182 of 17632 units of its 96 px disc)
WORD_H = 10182 * rs.DISC / rs.VIEW
SMALL_H = 22                  # step 5: small logotype letter height (half of 44; slogan ~6.5 px)
TEXT_GAP = 16                 # logo bottom -> small logotype top
SLOGAN = 0.8                  # slogan brightness (letters are white)
RED, WHITE = rs.RED, rs.WHITE
# Step 6 (times from the LAUDEN done picture, s): the stacked PanelOS logo at a 16 px mark unit, centred.
U = 16                        # mark unit (MorseWrite on the loading and connecting screens)
MX, MY = 200, 179             # the mark's top left (80 x 48)
DOT1 = (MX + 8, MY + 8)       # the first dot's centre (the shrunk LAUDEN disc)
DOT2 = (MX + 72, MY + 40)     # the last dot's centre
WORD_X = 131.5625             # the name: left edge, baseline, 40 px per wordmark unit (cap 40 px)
WORD_BASE = MY + 241.607 / 2
WORD_K = 40.0
WORD_RISE = U * 0.25          # the name rises in by a quarter unit
SIGNAL = np.array((0xFF, 0x4A, 0x1C), np.float32)
PAPER = np.array((0xF5, 0xF3, 0xEE), np.float32)
T_HOLD = 0.8                  # the LAUDEN done picture holds
T_TXT = (0.8, 1.1)            # LAUDEN's name, slogan and white line fade (smoothstep)
T_SHRINK = (0.9, 1.5)         # the disc shrinks to the first dot (ease-in-out cubic), red to Signal
T_BASE = 1.34                 # MorseWrite's round starts (its first dot is the shrunk disc)
T_WORD = (2.65, 0.45)         # the name rises in (start, length; ease-out cubic)
T_DONE = 3.1                  # the finished PanelOS picture
REST_S = 0.3                  # it holds this long before the waiting light starts
TONE = "kit/sound/panelos-start-up.wav"  # in the branding folder (build_brand.py tone_wav)
SOUND_RATE = 48000
# The panel's display mode (16 MHz pixel clock, 517 x 515 pixels in all): 60.1 pictures a second. The player draws
# straight into the scanned-out buffer, so a drawn part shows on average half a refresh later.
REFRESH_HZ = 16e6 / (517 * 515)


def ease(t):
    return t * t * (3 - 2 * t)


def shift_y(a, dy):
    out = np.zeros_like(a)
    if dy < 0:
        out[:dy] = a[-dy:]
    elif dy > 0:
        out[dy:] = a[:-dy]
    else:
        out[:] = a
    return out


def place(subpaths, scale, tx, ty, rule):
    """Coverage of subpaths drawn at screen = p * scale + (tx, ty), full canvas."""
    x0, y0, x1, y1 = sr.bounds(subpaths)
    rx0 = max(0, int(math.floor(x0 * scale + tx)) - 2)
    ry0 = max(0, int(math.floor(y0 * scale + ty)) - 2)
    rx1 = min(SIZE, int(math.ceil(x1 * scale + tx)) + 2)
    ry1 = min(SIZE, int(math.ceil(y1 * scale + ty)) + 2)
    cov = sr.coverage(subpaths, rx1 - rx0, ry1 - ry0, scale, (rx0 - tx) / scale, (ry0 - ty) / scale, rule=rule)
    full = np.zeros((SIZE, SIZE), np.float32)
    full[ry0:ry1, rx0:rx1] = cov
    return full


def paint(img, cov, color, alpha=1.0):
    a = (cov * alpha)[..., None]
    return img * (1 - a) + color[None, None, :] * a


def build(assets):
    logo_svg = (assets / "logo.svg").read_text(encoding="utf-8")
    paths = sr.parse_paths((assets / "logotype.svg").read_text(encoding="utf-8"))
    letters = [s for c, subs in paths if c == "fil0" for s in subs]
    slogan = [s for c, subs in paths if c == "fil1" for s in subs]
    house = [s for c, subs in paths if c == "fil2" for s in subs]
    cap = 1611.0                         # letter / house height in logotype units
    total_w = 7604.13

    # Round logo at its final place (rendered centred, moved up by whole pixels).
    dy = LOGO_CY - SIZE // 2
    disc0, white0 = rs.logo_layers(logo_svg)
    reveal = rs.Reveal(white0)
    disc, white = shift_y(disc0, dy), shift_y(white0, dy)

    # Step 1: big logotype.
    sb = WORD_H / cap
    tbx, tby = SIZE / 2 - total_w * sb / 2, SIZE / 2 - WORD_H / 2
    big_letters = place(letters, sb, tbx, tby, "nonzero")
    hx0, hy0, hx1, hy1 = sr.bounds(house)
    hcx, hcy = (hx0 + hx1) / 2, (hy0 + hy1) / 2
    start_c = (tbx + hcx * sb, tby + hcy * sb)
    # The logo's house: bounding box of its white cut-out (same shape as the logotype's A).
    k = rs.DISC / rs.VIEW
    lx0, lx1, ly0, ly1 = 3691.0, 13941.0, 3030.0, 13212.0
    st = (lx1 - lx0) * k / (hx1 - hx0)
    end_c = (SIZE / 2 - rs.DISC / 2 + (lx0 + lx1) / 2 * k, LOGO_CY - rs.DISC / 2 + (ly0 + ly1) / 2 * k)

    frames = []                          # (uint8 frame, hold ticks)

    def add(img, hold=1):
        frames.append((np.clip(img + 0.5, 0, 255).astype(np.uint8), hold))

    black = np.zeros((SIZE, SIZE, 3), np.float32)
    house_big = place(house, sb, start_c[0] - hcx * sb, start_c[1] - hcy * sb, "evenodd")
    add(paint(paint(black, big_letters, WHITE), house_big, RED), hold=int(0.8 * SLOW * FPS))

    # Step 2: letters fade, house glides to the logo's place.
    n = int(0.6 * SLOW * FPS)
    for f in range(1, n + 1):
        e = ease(f / n)
        s = sb + (st - sb) * e
        cx = start_c[0] + (end_c[0] - start_c[0]) * e
        cy = start_c[1] + (end_c[1] - start_c[1]) * e
        h = place(house, s, cx - hcx * s, cy - hcy * s, "evenodd")
        fade = max(0.0, 1 - f / (0.7 * n))
        add(paint(paint(black, big_letters, WHITE, fade), h, RED))

    # Step 3: the disc grows behind the house (0.3 s); inside it the house turns into faint lines.
    yy, xx = np.mgrid[0:SIZE, 0:SIZE].astype(np.float32) + 0.5
    dist = np.hypot(xx - SIZE / 2, yy - LOGO_CY)
    g = 0.0                              # no faint lines on the disc
    n = int(0.3 * SLOW * FPS)
    for f in range(1, n + 1):
        r = rs.DISC / 2 * (1 - (1 - f / n) ** 2)
        d = disc if f == n else np.minimum(np.clip(r - dist + 0.5, 0, 1), disc)
        on_disc = RED[None, None, :] * (1 - g * white[..., None]) + WHITE[None, None, :] * (g * white[..., None])
        off_disc = RED[None, None, :] * white[..., None]
        add(on_disc * d[..., None] + off_disc * (1 - d[..., None]))
    add(frames[-1][0].astype(np.float32), hold=int(0.2 * SLOW * FPS) - 1)

    # Step 4: draw-on.
    n = int(rs.DRAW_S * SLOW * FPS)
    for f in range(1, n + 1):
        w = g * white + (1 - g) * shift_y(reveal.shown(ease(f / n)), dy)
        face = RED[None, None, :] * (1 - w[..., None]) + WHITE[None, None, :] * w[..., None]
        add(face * disc[..., None])
    logo_img = frames[-1][0].astype(np.float32)

    # Step 5: small logotype with slogan fades in (0.6 s).
    ss_ = SMALL_H / cap
    tsx, tsy = SIZE / 2 - total_w * ss_ / 2, LOGO_CY + rs.DISC / 2 + TEXT_GAP
    s_letters = place(letters, ss_, tsx, tsy, "nonzero")
    s_slogan = place(slogan, ss_, tsx, tsy, "nonzero")
    s_house = place(house, ss_, tsx, tsy, "evenodd")
    n = int(0.6 * SLOW * FPS)
    for f in range(1, n + 1):
        a = ease(f / n)
        img = paint(logo_img, s_letters, WHITE, a)
        img = paint(img, s_slogan, WHITE * SLOGAN, a)
        img = paint(img, s_house, RED, a)
        add(img)
    done_layers = dict(disc=disc, white=white, letters=s_letters, slogan=s_slogan, house=s_house)
    return frames, done_layers


def ease_out(x):
    return 1 - (1 - min(max(x, 0.0), 1.0)) ** 3


def ease_in_out(x):
    x = min(max(x, 0.0), 1.0)
    return 4 * x ** 3 if x < 0.5 else 1 - (-2 * x + 2) ** 3 / 2


def smooth(x):
    return ease(min(max(x, 0.0), 1.0))


def logo_at(logo_svg, cx, cy, k):
    """The LAUDEN logo's disc and white line (coverage), drawn k times its size around (cx, cy),
    the way render_splash.logo_layers draws them (8x supersampled polygons, box filtered)."""
    from PIL import ImageDraw
    subs = rs.parse_path(logo_svg)
    ss = rs.SS
    big = SIZE * ss
    d = rs.DISC * k * ss
    scale = d / rs.VIEW
    ox, oy = cx * ss - d / 2, cy * ss - d / 2

    def poly(sub):
        return [(ox + x * scale, oy + y * scale) for x, y in sub]

    disc = Image.new("L", (big, big), 0)
    ImageDraw.Draw(disc).polygon(poly(subs[0]), fill=255)
    white = Image.new("L", (big, big), 0)
    dw = ImageDraw.Draw(white)
    dw.polygon(poly(subs[1]), fill=255)
    dw.polygon(poly(subs[2]), fill=0)

    def to(im):
        return np.asarray(im.resize((SIZE, SIZE), Image.BOX), np.float32) / 255.0
    return to(disc), to(white)


def pill(x, y, w, h, ss=16):
    """Coverage (full canvas) of a rectangle with fully rounded ends (radius h / 2), supersampled."""
    r = h / 2
    x0, y0 = int(math.floor(x)), int(math.floor(y))
    x1, y1 = int(math.ceil(x + w)), int(math.ceil(y + h))
    sx = x0 + (np.arange((x1 - x0) * ss) + 0.5) / ss
    sy = y0 + (np.arange((y1 - y0) * ss) + 0.5) / ss
    px, py = np.meshgrid(sx, sy)
    cx = np.clip(px, x + r, x + w - r)
    inside = (px - cx) ** 2 + (py - (y + r)) ** 2 <= r * r
    cov = inside.reshape(y1 - y0, ss, x1 - x0, ss).mean(axis=(1, 3)).astype(np.float32)
    full = np.zeros((SIZE, SIZE), np.float32)
    full[y0:y1, x0:x1] = cov
    return full


class Logo:
    """Step 6: the PanelOS logo taking over from the LAUDEN done picture, as a picture at time t
    (seconds from the done picture), plus the coverage of its parts once it is finished."""

    def __init__(self, assets, branding, done_layers):
        self.logo_svg = (assets / "logo.svg").read_text(encoding="utf-8")
        self.word = sr._subpaths((branding / "wordmark-path.txt").read_text(encoding="utf-8").strip())
        self.L = done_layers
        self.cache = {}

    def disc_at(self, s):
        cx = SIZE / 2 + (DOT1[0] - SIZE / 2) * s
        cy = LOGO_CY + (DOT1[1] - LOGO_CY) * s
        k = (rs.DISC + (U - rs.DISC) * s) / rs.DISC
        key = ("disc", round(s, 9))
        if key not in self.cache:
            self.cache[key] = logo_at(self.logo_svg, cx, cy, k)
        return self.cache[key]

    def name_at(self, dy):
        key = ("name", round(dy, 9))
        if key not in self.cache:
            self.cache[key] = place(self.word, WORD_K, WORD_X, WORD_BASE + dy, "evenodd")
        return self.cache[key]

    def parts(self, t):
        """[(coverage, colour, alpha, part)] in drawing order; part names the finished picture's layers."""
        out = []
        f_txt = 1 - smooth((t - T_TXT[0]) / (T_TXT[1] - T_TXT[0]))
        s = ease_in_out((t - T_SHRINK[0]) / (T_SHRINK[1] - T_SHRINK[0]))
        disc, white = self.disc_at(s)
        color = np.array([round(a + (b - a) * s) for a, b in zip((255, 0, 0), (0xFF, 0x4A, 0x1C))], np.float32)
        out.append((disc, color, 1.0, "mark"))
        if f_txt > 0:
            out.append((disc * white, WHITE, f_txt, None))
            out.append((self.L["letters"], WHITE, f_txt, None))
            out.append((self.L["slogan"], WHITE * SLOGAN, f_txt, None))
            out.append((self.L["house"], RED, f_txt, None))
        ms = (t - T_BASE) * 1000

        def grow(start, length):
            return ease_out((ms - start) / length)
        if ms >= 200:
            out.append((pill(MX + 2 * U, MY, max(U, 3 * U * grow(200, 300)), U), PAPER, 1.0, "mark"))
        if ms >= 600:
            out.append((pill(MX, MY + 2 * U, max(U, 3 * U * grow(600, 300)), U), PAPER, 1.0, "mark"))
        if ms >= 1000:
            p = (ms - 1000) / 160
            sc = ease_out(p) * (1 + 0.12 * math.sin(min(p, 1.0) * math.pi))
            if sc > 0:
                r = U / 2 * sc
                out.append((pill(DOT2[0] - r, DOT2[1] - r, 2 * r, 2 * r), SIGNAL, 1.0, "dot"))
        wa = ease_out((t - T_WORD[0]) / T_WORD[1])
        if wa > 0:
            out.append((self.name_at(WORD_RISE * (1 - wa)), PAPER, wa, "name"))
        return out

    def picture(self, t, name_bright=None):
        img = np.zeros((SIZE, SIZE, 3), np.float32)
        for cov, color, alpha, part in self.parts(t):
            if part == "name" and name_bright is not None:
                # per column, or per pixel (a slanted band)
                a = cov[..., None]
                bright = name_bright[None, :, None] if name_bright.ndim == 1 else name_bright[..., None]
                img = img * (1 - a) + color[None, None, :] * bright * a
            else:
                img = paint(img, cov, color, alpha)
        return img

    def layers(self):
        """The finished picture's layers: mark (without its last dot), last dot, name: each the
        coverage of its parts (they do not overlap)."""
        cov = {"mark": np.zeros((SIZE, SIZE), np.float32), "dot": None, "name": None}
        for c, _, _, part in self.parts(T_DONE):
            if part == "mark":
                cov["mark"] = np.maximum(cov["mark"], c)
            elif part:
                cov[part] = c
        return cov


def q(img):
    return np.clip(img + 0.5, 0, 255).astype(np.uint8)


def logo_part(logo):
    """D (LAUDEN done) -> P (PanelOS finished): one picture per tick, equal ones merged into holds."""
    out = [(None, int(T_HOLD * FPS) - 1)]          # D holds (its own record already held one tick)
    n = int(round((T_DONE - T_HOLD) * FPS))
    for f in range(1, n + 1):
        img = q(logo.picture(T_HOLD + f / FPS))
        if out[-1][0] is not None and np.array_equal(out[-1][0], img):
            out[-1] = (img, out[-1][1] + 1)
        else:
            out.append((img, 1))
    return out


def waiting(logo, p_img):
    """While the app starts: the name dims, a light band runs across it, a dimmed pause, again.
    The loop starts and ends on the dimmed picture; the player fades back to P itself."""
    u_img = q(logo.picture(T_DONE, np.full(SIZE, DIM, np.float32)))
    k = int(FADE_S * FPS)
    fade_in = [(q(p_img * (1 - ease(f / k)) + u_img * ease(f / k)), 1) for f in range(1, k)] + [(u_img, 1)]
    x0, y0, x1, y1 = sr.bounds(logo.word)
    # the band's centre line: through (xc, yc), its top TILT_DEG ahead; BAND across it
    tilt = math.radians(TILT_DEG)
    yc = WORD_BASE + (y0 + y1) / 2 * WORD_K
    reach = (y1 - y0) / 2 * WORD_K * math.tan(tilt)
    x_from, x_to = WORD_X + x0 * WORD_K - 3 * BAND - reach, WORD_X + x1 * WORD_K + 3 * BAND + reach
    xs = np.arange(SIZE, dtype=np.float32)[None, :] + 0.5
    ys = np.arange(SIZE, dtype=np.float32)[:, None] + 0.5
    loop = []
    steps = int(SWEEP_S * FPS / LOOP_STEP)
    for f in range(1, steps + 1):
        xc = x_from + (x_to - x_from) * f / steps
        across = (xs - xc - (yc - ys) * np.float32(math.tan(tilt))) * np.float32(math.cos(tilt))
        loop.append((q(logo.picture(T_DONE, DIM + (1 - DIM) * np.exp(-(across / BAND) ** 2))), LOOP_STEP))
    loop.append((u_img, int(PAUSE_S * FPS)))        # ends on the dimmed picture: loops without a seam
    # the band crosses the whole name: in the middle of its pass it lights the name's middle
    lit = loop[steps // 2][0][int(WORD_BASE) - 30:int(WORD_BASE), :].astype(int).sum(axis=(0, 2))
    left, right = WORD_X + x0 * WORD_K, WORD_X + x1 * WORD_K
    assert abs(int(np.argmax(lit)) - (left + right) / 2) < (right - left) / 4, "the light band misses the name"
    return fade_in, loop


def tone(branding):
    """The start-up tone as the brand kit has it: (mono samples from its first sound to its last, the silent
    frames before them, the onset of each Morse element in frames from the file's start). Both channels of
    the file are the same."""
    import wave
    with wave.open(str(branding / TONE), "rb") as w:
        assert (w.getnchannels(), w.getsampwidth(), w.getframerate()) == (2, 2, SOUND_RATE), "not 48 kHz 16-bit stereo"
        a = np.frombuffer(w.readframes(w.getnframes()), "<i2").reshape(-1, 2)
    assert np.array_equal(a[:, 0], a[:, 1]), "the tone's channels differ"
    m = a[:, 0]
    nz = np.nonzero(m)[0]
    # the elements: runs of sound more than 10 ms apart (a sine has single zero samples)
    breaks = np.nonzero(np.diff(nz) > SOUND_RATE // 100)[0]
    onsets = [int(nz[0])] + [int(nz[b + 1]) for b in breaks]
    return m[nz[0]:nz[-1] + 1].copy(), int(nz[0]), onsets


def appearances(frames, part):
    """When the mark's later parts first show (ticks from the start of the play): the first dash, the second
    dash, the last dot. Each at the first picture of the start-up part in which the middle of that part of the
    mark lights again after it was black (the LAUDEN disc covers all three spots first)."""
    spots = [(MY + U // 2, MX + 2 * U + U // 2), (MY + 2 * U + U // 2, MX + U // 2), (DOT2[1], DOT2[0])]
    found, black = [None] * 3, [False] * 3
    tick, prev = sum(h for _, h in frames), frames[-1][0]
    for img, hold in part:
        img = prev if img is None else img
        for i, (y, x) in enumerate(spots):
            lit = img[y, x].any()
            if not lit:
                black[i] = True
            elif black[i] and found[i] is None:
                found[i] = tick
        tick += hold
        prev = img
    assert None not in found, "a part of the mark never appears"
    return found


def sound_start(frames, part, onsets):
    """Seconds from the start of the play at which the tone file's first frame is due at the speaker, so that
    each element sounds as its part of the mark shows (the first dot is the shrunk disc: its onset is
    MorseWrite's round start, 200 ms before the first dash, as in the file)."""
    shown = appearances(frames, part)
    heard = [o - onsets[1] for o in onsets[1:]]
    # the mark writes itself with the tone's timing: dash, dash, dot 0.4 s and 0.8 s after the first dash
    assert [round((t - shown[0]) / FPS * SOUND_RATE) for t in shown] == heard, (shown, heard)
    assert len(onsets) == 4 and onsets[1] - onsets[0] == round(0.2 * SOUND_RATE), onsets
    return shown[0] / FPS + 0.5 / REFRESH_HZ - onsets[1] / SOUND_RATE


def delta(prev, img):
    """Spans of changed pixels: u16 y, u16 x, u16 n, n x RGB."""
    changed = np.any(img != prev, axis=2)
    body = []
    for y in np.nonzero(changed.any(axis=1))[0]:
        xs = np.nonzero(changed[y])[0]
        # merge runs closer than 4 pixels (span header = 6 bytes)
        start = last = xs[0]
        for x in list(xs[1:]) + [None]:
            if x is not None and x - last <= 4:
                last = x
                continue
            n = last - start + 1
            body.append(struct.pack("<HHH", int(y), int(start), int(n)) + img[y, start:last + 1].tobytes())
            if x is not None:
                start = last = x
    return b"".join(body)


def write_bin(frames, part, fade_in, loop, sound, path):
    """splash.bin v5: "NSPA", u16 version=5, u16 fps, u16 sequence records,
    u16 part records, u16 fade-in records, u16 loop records, u16 fade-back
    ticks, u16 rest ticks, u32 sound start (microseconds from the start of the
    play at which the tone file's first frame is due at the speaker), u32
    silent frames at the tone's start (not stored), u32 tone frames; then the
    records in that order, each u16 hold (ticks of 1/fps), u32 bytes, spans
    against the previous picture:
      sequence  black -> ... -> D (LAUDEN done picture)
      part      D -> ... -> P (PanelOS finished picture, the app's first frame)
      fade-in   P -> ... -> W (the name dimmed)
      loop      W -> light band frames -> W (its last record is the pause, so
                it repeats without a seam)
    then the tone frames, 48 kHz mono s16. P holds for the rest ticks before
    the waiting starts; the light band runs across the name at least once;
    the player fades back to P over the fade-back ticks from wherever the
    waiting is.
    """
    samples, lead, start = sound
    out = [b"NSPA", struct.pack("<HHHHHHHH", 5, FPS, len(frames), len(part), len(fade_in), len(loop),
                                int(FADE_S * FPS), int(REST_S * FPS)),
           struct.pack("<III", round(start * 1e6), lead, len(samples))]
    prev = np.zeros((SIZE, SIZE, 3), np.uint8)
    for records in (frames, part, fade_in, loop):
        for img, hold in records:
            img = prev if img is None else img
            data = delta(prev, img)
            out.append(struct.pack("<HI", hold, len(data)) + data)
            prev = img
    assert np.array_equal(fade_in[-1][0], loop[-1][0])
    out.append(samples.astype("<i2").tobytes())
    Path(path).write_bytes(b"".join(out))


def write_layers(p_img, cov, path):
    """start.rgba: u16 layer count, then per layer u16 x, y, w, h and w x h
    premultiplied RGBA (the finished picture's pixels, alpha = coverage): the
    mark without its last dot, the last dot, the name. On black they give the
    finished picture exactly."""
    out = [struct.pack("<H", 3)]
    shown = np.zeros_like(p_img)
    for name in ("mark", "dot", "name"):
        c = cov[name]
        ys, xs = np.nonzero(c > 0)
        x0, x1, y0, y1 = xs.min(), xs.max() + 1, ys.min(), ys.max() + 1
        rgb = p_img[y0:y1, x0:x1].copy()
        rgb[c[y0:y1, x0:x1] <= 0] = 0
        alpha = np.clip(np.floor(c[y0:y1, x0:x1] * 255 + 0.5), 0, 255).astype(np.uint8)
        alpha = np.maximum(alpha, rgb.max(axis=2))       # premultiplied: no channel above alpha
        out.append(struct.pack("<HHHH", x0, y0, x1 - x0, y1 - y0) + np.dstack([rgb, alpha]).tobytes())
        shown[y0:y1, x0:x1] = np.maximum(shown[y0:y1, x0:x1], rgb)
    assert np.array_equal(shown, p_img), "the layers do not give the finished picture"
    Path(path).write_bytes(b"".join(out))


def main():
    assets, branding, out = Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3])
    out.mkdir(parents=True, exist_ok=True)
    frames, done_layers = build(assets)
    logo = Logo(assets, branding, done_layers)
    # the start-up part begins on the LAUDEN done picture to the pixel
    assert np.array_equal(q(logo.picture(T_HOLD)), frames[-1][0]), "step 6 does not start on the done picture"
    part = logo_part(logo)
    p_img = part[-1][0]
    assert np.array_equal(p_img, q(logo.picture(T_DONE)))
    fade_in, loop = waiting(logo, p_img.astype(np.float32))
    samples, lead, onsets = tone(branding)
    start = sound_start(frames, part, onsets)
    write_bin(frames, part, fade_in, loop, (samples, lead, start), out / "splash.bin")
    write_layers(p_img, logo.layers(), out / "start.rgba")
    # Bootloader logo: the first picture, 480x480 8-bit palette BMP like the stock logo.bmp.
    logo_bmp = Image.fromarray(frames[0][0]).quantize(256, dither=Image.Dither.NONE)
    pal = logo_bmp.getpalette()[:768]
    logo_bmp.putpalette(pal + [0] * (768 - len(pal)))     # always 256 entries, as in the stock file
    logo_bmp.save(out / "bootlogo.bmp")
    if "--preview" in sys.argv:
        imgs, durs = [], []
        prev = None
        for img, hold in frames + part + fade_in + loop + loop:
            img = prev if img is None else img
            imgs.append(Image.fromarray(img))
            durs.append(int(1000 * hold / FPS))
            prev = img
        imgs.append(Image.fromarray(p_img))
        durs.append(1500)
        # GIF delays are in 10 ms steps: merge 60 fps frames in pairs for the preview
        imgs, durs = imgs[::2], [a + b for a, b in zip(durs[::2], durs[1::2] + [0])]
        imgs[0].save(out / "preview.gif", save_all=True, append_images=imgs[1:], duration=durs, loop=0)
        keys = [T_HOLD, 1.0, 1.2, 1.4, 1.6, 2.0, 2.4, 2.8, T_DONE]
        strip = Image.new("RGB", (SIZE * len(keys) + 6 * (len(keys) - 1), SIZE), (60, 60, 60))
        for i, t in enumerate(keys):
            strip.paste(Image.fromarray(q(logo.picture(t))), (i * (SIZE + 6), 0))
        strip.save(out / "keyframes.png")
    size = (out / "splash.bin").stat().st_size
    print(f"{len(frames)} frames ({sum(h for _, h in frames) / FPS:.2f} s), "
          f"part {len(part)} records ({sum(h for _, h in part) / FPS:.2f} s), "
          f"loop {len(loop)} records ({sum(h for _, h in loop) / FPS:.2f} s), "
          f"tone {len(samples) / SOUND_RATE:.2f} s from {start:.4f} s + {lead / SOUND_RATE:.4f} s, splash.bin {size} bytes")


if __name__ == "__main__":
    main()
