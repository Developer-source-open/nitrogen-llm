#!/usr/bin/env python3
"""Generate Nitrogen LLM app icons from code (no external deps).

Ink square, paper "N" posts, one vermillion diagonal. Run from the repo root:
    python3 scripts/gen_icons.py
"""
import os
import struct
import subprocess
import sys
import zlib

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ICON_DIR = os.path.join(ROOT, "crates", "app", "icons")
BG = (0x1B, 0x1A, 0x16, 255)
PAPER = (0xF2, 0xEE, 0xE5, 255)
ACCENT = (0xFF, 0x6B, 0x3D, 255)


def png_bytes(width, height, pixels):
    def chunk(tag, data):
        c = struct.pack(">I", len(data)) + tag + data
        return c + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)

    raw = bytearray()
    stride = width * 4
    for y in range(height):
        raw.append(0)
        raw.extend(pixels[y * stride:(y + 1) * stride])
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", zlib.compress(bytes(raw), 9))
        + chunk(b"IEND", b"")
    )


def rounded_rect_inside(x, y, r):
    # x, y in 0..1; rounded square radius r near the corners
    cx = min(max(x, r), 1.0 - r)
    cy = min(max(y, r), 1.0 - r)
    dx = x - cx
    dy = y - cy
    return dx * dx + dy * dy <= r * r


def seg_dist(px, py, ax, ay, bx, by):
    vx, vy = bx - ax, by - ay
    wx, wy = px - ax, py - ay
    t = (wx * vx + wy * vy) / (vx * vx + vy * vy)
    t = max(0.0, min(1.0, t))
    cx, cy = ax + t * vx, ay + t * vy
    return ((px - cx) ** 2 + (py - cy) ** 2) ** 0.5


def sample(x, y):
    if not rounded_rect_inside(x, y, 0.19):
        return (0, 0, 0, 0)
    # posts
    if (0.245 <= x <= 0.345 or 0.655 <= x <= 0.755) and 0.205 <= y <= 0.795:
        return PAPER
    # accent diagonal, top-left to bottom-right
    if seg_dist(x, y, 0.295, 0.235, 0.705, 0.765) <= 0.058:
        return ACCENT
    return BG


def render(size, ss=4):
    out = bytearray(size * size * 4)
    inv = 1.0 / (size * ss)
    for py in range(size):
        for px in range(size):
            r = g = b = a = 0.0
            for sy in range(ss):
                for sx in range(ss):
                    x = (px * ss + sx + 0.5) * inv
                    y = (py * ss + sy + 0.5) * inv
                    cr, cg, cb, ca = sample(x, y)
                    r += cr * ca
                    g += cg * ca
                    b += cb * ca
                    a += ca
            n = ss * ss
            a_out = a / n
            i = (py * size + px) * 4
            if a > 0:
                out[i] = int(round(r / a))
                out[i + 1] = int(round(g / a))
                out[i + 2] = int(round(b / a))
                out[i + 3] = int(round(a_out))
            else:
                out[i:i + 4] = b"\x00\x00\x00\x00"
    return bytes(out)


def write_png(path, size, cache):
    if size not in cache:
        cache[size] = png_bytes(size, size, render(size))
    with open(path, "wb") as f:
        f.write(cache[size])


def build_ico(path, sizes, cache):
    entries = []
    for size in sizes:
        data = cache[size]
        w = 0 if size >= 256 else size
        h = 0 if size >= 256 else size
        entries.append((w, h, data))
    offset = 6 + 16 * len(entries)
    out = bytearray(struct.pack("<HHH", 0, 1, len(entries)))
    for w, h, data in entries:
        out += struct.pack("<BBBBHHII", w, h, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    for _, _, data in entries:
        out += data
    with open(path, "wb") as f:
        f.write(bytes(out))


def main():
    os.makedirs(ICON_DIR, exist_ok=True)
    cache = {}
    for size in [16, 24, 32, 48, 64, 128, 256, 512, 1024]:
        cache[size] = png_bytes(size, size, render(size))
        print(f"rendered {size}px")

    write_targets = {
        "32x32.png": 32,
        "128x128.png": 128,
        "128x128@2x.png": 256,
        "icon.png": 512,
    }
    for name, size in write_targets.items():
        with open(os.path.join(ICON_DIR, name), "wb") as f:
            f.write(cache[size])

    build_ico(os.path.join(ICON_DIR, "icon.ico"), [16, 24, 32, 48, 64, 128, 256], cache)

    iconset = os.path.join(ICON_DIR, "AppIcon.iconset")
    os.makedirs(iconset, exist_ok=True)
    mapping = {
        "icon_16x16.png": 16,
        "icon_16x16@2x.png": 32,
        "icon_32x32.png": 32,
        "icon_32x32@2x.png": 64,
        "icon_128x128.png": 128,
        "icon_128x128@2x.png": 256,
        "icon_256x256.png": 256,
        "icon_256x256@2x.png": 512,
        "icon_512x512.png": 512,
        "icon_512x512@2x.png": 1024,
    }
    for name, size in mapping.items():
        with open(os.path.join(iconset, name), "wb") as f:
            f.write(cache[size])

    if sys.platform == "darwin":
        try:
            subprocess.run(
                ["iconutil", "-c", "icns", iconset, "-o", os.path.join(ICON_DIR, "icon.icns")],
                check=True,
            )
            print("wrote icon.icns")
        except Exception as e:  # iconutil is macOS-only; CI on Windows/Linux ignores icns here
            print(f"iconutil failed: {e}", file=sys.stderr)
    # keep iconset out of the repo once the icns exists
    if os.path.exists(os.path.join(ICON_DIR, "icon.icns")):
        subprocess.run(["rm", "-rf", iconset], check=False)
    print("icons written to", ICON_DIR)


if __name__ == "__main__":
    main()
