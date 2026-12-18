"""Generates res/icon.ico (a red feather) and res/icon-preview.png, using only the standard library.

Run:  python tools/make_icon.py
"""
import math
import os
import struct
import zlib

SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

# Feather axis: from the quill end (bottom-left) to the tip (top-right), in unit coordinates.
A = (0.14, 0.90)
B = (0.88, 0.10)
VANE_START = 0.20  # fraction along the axis where the vane begins

LIGHT = (0xFF, 0x6B, 0x6B)   # upper vane, toward the tip
MID = (0xE5, 0x2B, 0x3E)     # upper vane, toward the base
DARK = (0xB3, 0x16, 0x2C)    # lower vane (shaded side)
DARK_TIP = (0xD6, 0x2A, 0x3F)
SHAFT = (0xFF, 0xE3, 0xE6)
QUILL = (0x9E, 0x12, 0x26)

# Notches (splits between barbs): (side, position along the vane 0..1)
NOTCHES = [(1, 0.34), (1, 0.62), (-1, 0.48), (-1, 0.76)]


def png_bytes(w, h, rgba):
    raw = b"".join(b"\x00" + bytes(rgba[y * w * 4:(y + 1) * w * 4]) for y in range(h))

    def chunk(tag, data):
        c = struct.pack(">I", len(data)) + tag + data
        return c + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)

    return (b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(raw, 9))
            + chunk(b"IEND", b""))


def lerp3(a, b, t):
    return tuple(a[i] + (b[i] - a[i]) * t for i in range(3))


def widths(s):
    """Half-widths of the upper and lower vane at position s (0 = base, 1 = tip)."""
    body = math.sin(math.pi * min(max(s, 0.0), 1.0)) ** 0.75
    upper = 0.165 * body * (1.0 - 0.15 * s)
    lower = 0.115 * body * (1.0 - 0.05 * s)
    return upper, lower


def sample(x, y, small):
    """Color (r, g, b) or None for one sample point in unit coordinates."""
    dx, dy = B[0] - A[0], B[1] - A[1]
    length = math.hypot(dx, dy)
    ux, uy = dx / length, dy / length
    px, py = x - A[0], y - A[1]
    u = (px * ux + py * uy) / length           # 0 at quill end, 1 at tip
    v = (ux * py - uy * px) / length           # >0 is the upper-left side of the axis
    v = -v
    s = (u - VANE_START) / (1.0 - VANE_START)
    bend = 0.07 * s * s if s > 0 else 0.0      # tip curls slightly
    vv = v - bend

    shaft_w = (0.030 - 0.020 * max(min(u, 1.0), 0.0)) * (1.6 if small else 1.0)
    on_shaft = 0.0 <= u <= 0.98 and abs(vv) <= shaft_w / 2

    if 0.0 < s < 1.0:
        up, lo = widths(s)
        inside = (0 <= vv <= up) or (0 > vv >= -lo)
        if inside and not small:
            for side, s0 in NOTCHES:
                w = up if side > 0 else lo
                d = vv * side
                if d > 0.35 * w:
                    # slanted split running from the edge back toward the shaft
                    target = s0 - 0.9 * (w - d)
                    if abs(s - target) < 0.012:
                        inside = False
        if inside and not on_shaft:
            if vv >= 0:
                return lerp3(MID, LIGHT, s)
            return lerp3(DARK, DARK_TIP, s)
    if on_shaft:
        return SHAFT if s > 0.02 else QUILL
    return None


def render(size):
    small = size <= 24
    n = 4  # 4x4 supersampling
    out = bytearray(size * size * 4)
    for j in range(size):
        for i in range(size):
            r = g = b = 0.0
            hits = 0
            for sj in range(n):
                for si in range(n):
                    x = (i + (si + 0.5) / n) / size
                    y = (j + (sj + 0.5) / n) / size
                    c = sample(x, y, small)
                    if c:
                        r += c[0]
                        g += c[1]
                        b += c[2]
                        hits += 1
            k = (j * size + i) * 4
            if hits:
                out[k:k + 4] = bytes((int(r / hits), int(g / hits), int(b / hits), int(255 * hits / (n * n))))
    return out


def main():
    images = [(s, png_bytes(s, s, render(s))) for s in SIZES]
    header = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    entries = b""
    data = b""
    for s, png in images:
        dim = 0 if s >= 256 else s
        entries += struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(png), offset + len(data))
        data += png
    with open(os.path.join(ROOT, "res", "icon.ico"), "wb") as f:
        f.write(header + entries + data)
    with open(os.path.join(ROOT, "res", "icon-preview.png"), "wb") as f:
        f.write(dict(images)[256])
    for s in (16, 32):
        with open(os.path.join(ROOT, "res", f"icon-preview-{s}.png"), "wb") as f:
            f.write(dict(images)[s])
    print("wrote res/icon.ico with sizes", SIZES)


if __name__ == "__main__":
    main()
