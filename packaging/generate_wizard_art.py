"""Generate Studio Matte 24-bit BMP wizard branding assets for Inno Setup 6.

Outputs:
  - packaging/wizard-sidebar.bmp (328x628, 2x HiDPI for Inno's 164x314 welcome sidebar)
  - packaging/wizard-small.bmp   (110x110, 2x HiDPI for Inno's 55x55 header badge)

Uses Pillow if installed to resample `packaging/logo.png` cleanly with LANCZOS;
falls back to pure Python stdlib procedural Waveform Cloud rendering otherwise.
Zero baked text so images stay crisp across DPI scaling and both EN/DE languages.
"""
from __future__ import annotations

import math
import os
import struct

SIDEBAR_W, SIDEBAR_H = 328, 628
SMALL_W, SMALL_H = 110, 110


def _lerp(a: float, b: float, t: float) -> float:
    return a + (b - a) * max(0.0, min(1.0, t))


def _mix_rgb(c0: tuple[int, int, int], c1: tuple[int, int, int], t: float) -> tuple[int, int, int]:
    return (
        int(round(_lerp(c0[0], c1[0], t))),
        int(round(_lerp(c0[1], c1[1], t))),
        int(round(_lerp(c0[2], c1[2], t))),
    )


def _write_bmp_24(path: str, width: int, height: int, rgb_bytes: bytes) -> None:
    """Write uncompressed 24-bit Windows BMP (bottom-up BGR scanlines, 4-byte padded)."""
    row_bytes = width * 3
    pad_len = (4 - (row_bytes % 4)) % 4
    padded_row = row_bytes + pad_len
    pixel_size = padded_row * height
    file_size = 54 + pixel_size

    bmp_header = struct.pack("<2sIHHI", b"BM", file_size, 0, 0, 54)
    dib_header = struct.pack(
        "<IIIHHIIIIII",
        40,
        width,
        height,
        1,
        24,
        0,
        pixel_size,
        2835,
        2835,
        0,
        0,
    )

    out = bytearray(file_size)
    out[0:14] = bmp_header
    out[14:54] = dib_header

    pad = b"\x00" * pad_len
    dst = 54
    for y in range(height - 1, -1, -1):
        src = y * row_bytes
        for x in range(width):
            si = src + x * 3
            out[dst] = rgb_bytes[si + 2]      # B
            out[dst + 1] = rgb_bytes[si + 1]  # G
            out[dst + 2] = rgb_bytes[si]      # R
            dst += 3
        if pad_len:
            out[dst : dst + pad_len] = pad
            dst += pad_len

    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as f:
        f.write(out)


def _load_logo_rgba(logo_path: str, target_size: int) -> tuple[int, int, bytes] | None:
    if not os.path.isfile(logo_path):
        return None
    try:
        from PIL import Image

        img = Image.open(logo_path).convert("RGBA")
        img = img.resize((target_size, target_size), Image.Resampling.LANCZOS)
        return target_size, target_size, img.tobytes()
    except ImportError:
        return None


def _in_fallback_cloud(u: float, v: float) -> bool:
    base_y = 0.71
    if not (0.14 <= u <= 0.86 and 0.28 <= v <= base_y):
        return False
    bars = (0.185, 0.290, 0.395, 0.500, 0.605, 0.710, 0.815)
    if not any(abs(u - cx) <= 0.036 for cx in bars):
        return False

    def dome(cx: float, cy: float, r: float) -> bool:
        return (u - cx) ** 2 + (v - cy) ** 2 <= r * r

    return (
        (0.56 <= v <= base_y)
        or dome(0.24, 0.58, 0.10)
        or dome(0.39, 0.49, 0.13)
        or dome(0.58, 0.46, 0.18)
        or dome(0.76, 0.58, 0.10)
    )


def _composite_logo(
    canvas: bytearray,
    cw: int,
    ch: int,
    ox: int,
    oy: int,
    logo_size: int,
    logo_rgba: bytes | None,
) -> None:
    for ly in range(logo_size):
        dy = oy + ly
        if not (0 <= dy < ch):
            continue
        for lx in range(logo_size):
            dx = ox + lx
            if not (0 <= dx < cw):
                continue
            di = (dy * cw + dx) * 3
            if logo_rgba is not None:
                si = (ly * logo_size + lx) * 4
                sr, sg, sb, sa = (
                    logo_rgba[si],
                    logo_rgba[si + 1],
                    logo_rgba[si + 2],
                    logo_rgba[si + 3] / 255.0,
                )
            else:
                u = (lx + 0.5) / logo_size
                v = (ly + 0.5) / logo_size
                if _in_fallback_cloud(u, v):
                    t = max(0.0, min(1.0, (u - 0.14) / 0.72))
                    sr, sg, sb = _mix_rgb((0xFF, 0x55, 0x00), (0xAE, 0xBA, 0xF3), t)
                    sa = 1.0
                else:
                    continue
            if sa <= 0.0:
                continue
            canvas[di] = int(round(canvas[di] * (1.0 - sa) + sr * sa))
            canvas[di + 1] = int(round(canvas[di + 1] * (1.0 - sa) + sg * sa))
            canvas[di + 2] = int(round(canvas[di + 2] * (1.0 - sa) + sb * sa))


def build_sidebar(logo_path: str, out_path: str) -> None:
    canvas = bytearray(SIDEBAR_W * SIDEBAR_H * 3)
    top_warm = (0x1F, 0x17, 0x13)
    mid_carbon = (0x0C, 0x0C, 0x0C)
    base_black = (0x09, 0x09, 0x09)
    ember = (0xFF, 0x55, 0x00)
    border = (0x24, 0x24, 0x24)

    for y in range(SIDEBAR_H):
        fy = y / (SIDEBAR_H - 1)
        if fy < 0.34:
            col = _mix_rgb(top_warm, mid_carbon, fy / 0.34)
        else:
            col = _mix_rgb(mid_carbon, base_black, (fy - 0.34) / 0.66)
        row_off = y * SIDEBAR_W * 3
        for x in range(SIDEBAR_W):
            i = row_off + x * 3
            if x == SIDEBAR_W - 1:
                canvas[i], canvas[i + 1], canvas[i + 2] = border
            else:
                canvas[i], canvas[i + 1], canvas[i + 2] = col

    # Subtle radial warm carbon glow behind the logo center.
    cx, cy = SIDEBAR_W * 0.5, 224.0
    for y in range(90, 360):
        row_off = y * SIDEBAR_W * 3
        for x in range(SIDEBAR_W - 1):
            d2 = ((x - cx) / 130.0) ** 2 + ((y - cy) / 130.0) ** 2
            if d2 < 2.2:
                glow = math.exp(-d2 * 1.9) * 0.14
                i = row_off + x * 3
                canvas[i] = min(255, int(round(canvas[i] + 0xFF * glow)))
                canvas[i + 1] = min(255, int(round(canvas[i + 1] + 0x55 * glow)))
                canvas[i + 2] = min(255, int(round(canvas[i + 2] + 0x18 * glow)))

    # Centered Waveform Cloud logo.
    logo_size = 128
    loaded = _load_logo_rgba(logo_path, logo_size)
    _composite_logo(
        canvas,
        SIDEBAR_W,
        SIDEBAR_H,
        (SIDEBAR_W - logo_size) // 2,
        160,
        logo_size,
        loaded[2] if loaded else None,
    )

    # Razor-thin surgical #FF5500 Ember horizontal accent line below logo.
    line_y = 326
    line_half = 44
    lx0 = (SIDEBAR_W // 2) - line_half
    lx1 = (SIDEBAR_W // 2) + line_half
    for ly in (line_y, line_y + 1):
        row_off = ly * SIDEBAR_W * 3
        for x in range(lx0, lx1):
            i = row_off + x * 3
            canvas[i], canvas[i + 1], canvas[i + 2] = ember

    # Subtle dark matte waveform bars near the bottom edge.
    bar_count = 36
    bar_w = 4
    bar_gap = 4
    total_w = bar_count * bar_w + (bar_count - 1) * bar_gap
    bx0 = (SIDEBAR_W - total_w) // 2
    base_line = 556
    for bi in range(bar_count):
        t = bi / (bar_count - 1)
        env = math.sin(t * math.pi) ** 0.75
        mod = 0.42 + 0.58 * abs(math.sin(bi * 0.72) * math.cos(bi * 0.34))
        bh = max(6, int(round(env * mod * 44)))
        bx = bx0 + bi * (bar_w + bar_gap)
        is_lit = t < 0.36
        bar_col = _mix_rgb((0x3A, 0x1D, 0x10), ember, 0.38) if is_lit else (0x1B, 0x1B, 0x1B)
        for y in range(base_line - bh, base_line):
            row_off = y * SIDEBAR_W * 3
            for x in range(bx, bx + bar_w):
                if 0 <= x < SIDEBAR_W - 1:
                    i = row_off + x * 3
                    canvas[i], canvas[i + 1], canvas[i + 2] = bar_col

    _write_bmp_24(out_path, SIDEBAR_W, SIDEBAR_H, bytes(canvas))
    mode = "Pillow LANCZOS" if loaded else "stdlib fallback"
    print(f"Generated {out_path} ({SIDEBAR_W}x{SIDEBAR_H}, {os.path.getsize(out_path)} B, {mode})")


def build_small(logo_path: str, out_path: str) -> None:
    canvas = bytearray(SMALL_W * SMALL_H * 3)
    bg = (0x09, 0x09, 0x09)
    border = (0x24, 0x24, 0x24)
    for y in range(SMALL_H):
        row_off = y * SMALL_W * 3
        for x in range(SMALL_W):
            i = row_off + x * 3
            if x == 0 or y == 0 or x == SMALL_W - 1 or y == SMALL_H - 1:
                canvas[i], canvas[i + 1], canvas[i + 2] = border
            else:
                canvas[i], canvas[i + 1], canvas[i + 2] = bg

    logo_size = 76
    loaded = _load_logo_rgba(logo_path, logo_size)
    _composite_logo(
        canvas,
        SMALL_W,
        SMALL_H,
        (SMALL_W - logo_size) // 2,
        (SMALL_H - logo_size) // 2,
        logo_size,
        loaded[2] if loaded else None,
    )

    _write_bmp_24(out_path, SMALL_W, SMALL_H, bytes(canvas))
    mode = "Pillow LANCZOS" if loaded else "stdlib fallback"
    print(f"Generated {out_path} ({SMALL_W}x{SMALL_H}, {os.path.getsize(out_path)} B, {mode})")


if __name__ == "__main__":
    script_dir = os.path.dirname(os.path.abspath(__file__))
    logo = os.path.join(script_dir, "logo.png")
    build_sidebar(logo, os.path.join(script_dir, "wizard-sidebar.bmp"))
    build_small(logo, os.path.join(script_dir, "wizard-small.bmp"))
