"""Generate multi-resolution PNG-in-ICO icon for SoundCloud True Shuffle Desktop.

Primary mode: uses Pillow to resample `packaging/logo.png` (Concept B — Waveform Cloud) into
16/24/32/48/64/128/256 PNG-in-ICO frames.
Fallback mode (no Pillow or no logo.png): Python stdlib procedural 7-bar Waveform Cloud icon
matching `sc-platform/src/icon.rs`.
"""
from __future__ import annotations

import io
import math
import os
import struct
import zlib

SIZES = (16, 24, 32, 48, 64, 128, 256)


def _in_waveform_cloud(u: float, v: float) -> bool:
    base_y = 0.71
    if not (0.14 <= u <= 0.86 and 0.28 <= v <= base_y):
        return False
    bar_centers = (0.185, 0.290, 0.395, 0.500, 0.605, 0.710, 0.815)
    bar_half_w = 0.036
    if not any(abs(u - cx) <= bar_half_w for cx in bar_centers):
        return False

    def in_dome(cx: float, cy: float, r: float) -> bool:
        return (u - cx) ** 2 + (v - cy) ** 2 <= r * r

    body = 0.56 <= v <= base_y and 0.14 <= u <= 0.86
    return (
        body
        or in_dome(0.24, 0.58, 0.10)
        or in_dome(0.39, 0.49, 0.13)
        or in_dome(0.58, 0.46, 0.18)
        or in_dome(0.76, 0.58, 0.10)
    )


def _gradient_rgb(t: float) -> tuple[float, float, float]:
    stops = (
        (0.00, (0xFF, 0x55, 0x00)),
        (0.25, (0xFF, 0x79, 0x36)),
        (0.50, (0xF6, 0x9F, 0x92)),
        (0.75, (0xC3, 0x9D, 0xE6)),
        (1.00, (0xAE, 0xBA, 0xF3)),
    )
    for (t0, c0), (t1, c1) in zip(stops, stops[1:]):
        if t <= t1:
            local = max(0.0, min(1.0, (t - t0) / (t1 - t0)))
            return (
                c0[0] + (c1[0] - c0[0]) * local,
                c0[1] + (c1[1] - c0[1]) * local,
                c0[2] + (c1[2] - c0[2]) * local,
            )
    last = stops[-1][1]
    return float(last[0]), float(last[1]), float(last[2])


def render_rgba_fallback(size: int) -> bytes:
    buf = bytearray(size * size * 4)
    offsets = (-0.25, 0.25)
    for y in range(size):
        for x in range(size):
            r_acc = g_acc = b_acc = a_acc = 0.0
            for oy in offsets:
                for ox in offsets:
                    u = (x + 0.5 + ox) / size
                    v = (y + 0.5 + oy) / size
                    half = 0.49
                    rad = 0.21
                    dx = abs(u - 0.5) - (half - rad)
                    dy = abs(v - 0.5) - (half - rad)
                    dist = math.hypot(max(dx, 0.0), max(dy, 0.0)) + min(max(dx, dy), 0.0) - rad
                    tile_a = max(0.0, min(1.0, 0.5 - dist * size))
                    if tile_a <= 0.0:
                        continue
                    if dist > -0.032:
                        cr, cg, cb = 0x28, 0x2D, 0x3F
                    else:
                        cr, cg, cb = 0x0D, 0x0F, 0x18
                    if _in_waveform_cloud(u, v):
                        t = max(0.0, min(1.0, (u - 0.14) / 0.72))
                        cr, cg, cb = _gradient_rgb(t)
                    r_acc += cr * tile_a
                    g_acc += cg * tile_a
                    b_acc += cb * tile_a
                    a_acc += tile_a
            a_norm = a_acc * 0.25
            idx = (y * size + x) * 4
            if a_norm > 0.0:
                buf[idx] = min(255, int(round(r_acc / a_acc)))
                buf[idx + 1] = min(255, int(round(g_acc / a_acc)))
                buf[idx + 2] = min(255, int(round(b_acc / a_acc)))
                buf[idx + 3] = min(255, int(round(a_norm * 255.0)))
    return bytes(buf)


def png_chunk(chunk_type: bytes, data: bytes) -> bytes:
    crc = zlib.crc32(chunk_type + data) & 0xFFFFFFFF
    return struct.pack(">I", len(data)) + chunk_type + data + struct.pack(">I", crc)


def encode_png(size: int, rgba: bytes) -> bytes:
    stride = size * 4
    raw = bytearray()
    for y in range(size):
        raw.append(0)
        raw.extend(rgba[y * stride : (y + 1) * stride])
    ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    idat = zlib.compress(bytes(raw), level=9)
    return b"\x89PNG\r\n\x1a\n" + png_chunk(b"IHDR", ihdr) + png_chunk(b"IDAT", idat) + png_chunk(b"IEND", b"")


def write_ico_from_blobs(out_path: str, images: list[tuple[int, bytes]]) -> None:
    header = struct.pack("<HHH", 0, 1, len(images))
    entries = bytearray()
    offset = 6 + 16 * len(images)
    blobs = bytearray()
    for s, blob in images:
        dim = 0 if s >= 256 else s
        entries.extend(struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(blob), offset))
        blobs.extend(blob)
        offset += len(blob)

    os.makedirs(os.path.dirname(out_path), exist_ok=True)
    with open(out_path, "wb") as f:
        f.write(header)
        f.write(entries)
        f.write(blobs)


def write_ico(out_path: str) -> None:
    script_dir = os.path.dirname(os.path.abspath(__file__))
    logo_path = os.path.join(script_dir, "logo.png")
    images: list[tuple[int, bytes]] = []
    used_mode = "procedural fallback"

    if os.path.isfile(logo_path):
        try:
            from PIL import Image

            src = Image.open(logo_path).convert("RGBA")
            for s in SIZES:
                resized = src.resize((s, s), Image.Resampling.LANCZOS)
                buf = io.BytesIO()
                resized.save(buf, "PNG", optimize=True)
                images.append((s, buf.getvalue()))
            used_mode = f"Pillow from {logo_path}"
        except ImportError:
            images = []

    if not images:
        for s in SIZES:
            images.append((s, encode_png(s, render_rgba_fallback(s))))

    write_ico_from_blobs(out_path, images)
    print(f"Generated {out_path} ({os.path.getsize(out_path)} bytes, {used_mode}) for sizes {SIZES}")


if __name__ == "__main__":
    script_dir = os.path.dirname(os.path.abspath(__file__))
    write_ico(os.path.join(script_dir, "icon.ico"))
