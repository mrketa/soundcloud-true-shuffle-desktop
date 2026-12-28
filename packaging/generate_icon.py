"""Generate multi-resolution PNG-in-ICO icon matching sc-platform's tray logo.

Uses Python stdlib only (no Pillow required).
Colors: #090a0c disc, #aebaf3 ring and centered play triangle.
"""
from __future__ import annotations

import math
import os
import struct
import zlib

SIZES = (16, 32, 48, 256)
BG_RGB = (0x09, 0x0A, 0x0C)
ACCENT_RGB = (0xAE, 0xBA, 0xF3)


def render_rgba(size: int) -> bytes:
    buf = bytearray(size * size * 4)
    center = (size - 1) * 0.5
    radius = size * 0.44
    inner_r = size * 0.40
    # 2x2 supersampling for crisp anti-aliased edges at small sizes
    offsets = (-0.25, 0.25)

    for y in range(size):
        for x in range(size):
            r_acc = g_acc = b_acc = a_acc = 0.0
            for oy in offsets:
                for ox in offsets:
                    fx = (x + ox) - center
                    fy = (y + oy) - center
                    dist = math.hypot(fx, fy)
                    if dist > radius + 0.5:
                        continue
                    edge_a = max(0.0, min(1.0, radius + 0.5 - dist))
                    if dist > inner_r:
                        cr, cg, cb = ACCENT_RGB
                    else:
                        nx = fx / inner_r
                        ny = fy / inner_r
                        in_play = (-0.26 <= nx <= 0.44) and (abs(ny) <= (0.44 - nx) * 0.72)
                        cr, cg, cb = ACCENT_RGB if in_play else BG_RGB
                    r_acc += cr * edge_a
                    g_acc += cg * edge_a
                    b_acc += cb * edge_a
                    a_acc += edge_a
            n = 4.0
            a_norm = a_acc / n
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
        raw.append(0)  # filter type None
        raw.extend(rgba[y * stride : (y + 1) * stride])
    ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    idat = zlib.compress(bytes(raw), level=9)
    return b"\x89PNG\r\n\x1a\n" + png_chunk(b"IHDR", ihdr) + png_chunk(b"IDAT", idat) + png_chunk(b"IEND", b"")


def write_ico(out_path: str) -> None:
    images = []
    for s in SIZES:
        images.append((s, encode_png(s, render_rgba(s))))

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


if __name__ == "__main__":
    script_dir = os.path.dirname(os.path.abspath(__file__))
    target = os.path.join(script_dir, "icon.ico")
    write_ico(target)
    print(f"Generated {target} ({os.path.getsize(target)} bytes) for sizes {SIZES}")
