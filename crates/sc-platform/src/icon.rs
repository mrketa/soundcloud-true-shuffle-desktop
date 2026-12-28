/// Procedural RGBA icon matching **Concept B — Waveform Cloud**:
/// Matte obsidian rounded square (#0d0f18) with hairline rim (#282d3f) and transparent exterior
/// corners, containing 7 vertical equalizer bars forming the SoundCloud silhouette in a smooth
/// gradient from warm SoundCloud orange (#ff5500) to soft periwinkle indigo (#aebaf3).
/// Requires zero external image files on disk.
pub fn generate_tray_rgba_icon(size: u32) -> Vec<u8> {
    let s = size.max(16);
    let mut buf = vec![0u8; (s * s * 4) as usize];
    let offsets = [-0.25_f32, 0.25_f32];

    for y in 0..s {
        for x in 0..s {
            let mut r_acc = 0.0_f32;
            let mut g_acc = 0.0_f32;
            let mut b_acc = 0.0_f32;
            let mut a_acc = 0.0_f32;

            for oy in offsets {
                for ox in offsets {
                    // Normalized coordinates [0, 1] inside icon canvas.
                    let u = (x as f32 + 0.5 + ox) / s as f32;
                    let v = (y as f32 + 0.5 + oy) / s as f32;

                    // Rounded square SDF (radius 0.22, full bleed with 0.01 inset for crisp AA).
                    let half = 0.49_f32;
                    let rad = 0.21_f32;
                    let dx = (u - 0.5).abs() - (half - rad);
                    let dy = (v - 0.5).abs() - (half - rad);
                    let ox_d = dx.max(0.0);
                    let oy_d = dy.max(0.0);
                    let dist = (ox_d * ox_d + oy_d * oy_d).sqrt() + dx.max(dy).min(0.0) - rad;
                    let aa = 1.0_f32 / s as f32;
                    let tile_a = (0.5 - dist / aa).clamp(0.0, 1.0);
                    if tile_a <= 0.0 {
                        continue;
                    }

                    // Matte obsidian tile (#0d0f18) with subtle hairline rim (#282d3f).
                    let rim = dist > -0.032;
                    let (mut r, mut g, mut b): (f32, f32, f32) = if rim {
                        (0x28 as f32, 0x2d as f32, 0x3f as f32)
                    } else {
                        (0x0d as f32, 0x0f as f32, 0x18 as f32)
                    };

                    if in_waveform_cloud(u, v) {
                        let t = ((u - 0.14) / 0.72).clamp(0.0, 1.0);
                        let (br, bg, bb) = waveform_gradient(t);
                        r = br;
                        g = bg;
                        b = bb;
                    }

                    r_acc += r * tile_a;
                    g_acc += g * tile_a;
                    b_acc += b * tile_a;
                    a_acc += tile_a;
                }
            }

            let idx = ((y * s + x) * 4) as usize;
            let a_norm = a_acc * 0.25;
            if a_norm > 0.0 {
                buf[idx] = (r_acc / a_acc).round().clamp(0.0, 255.0) as u8;
                buf[idx + 1] = (g_acc / a_acc).round().clamp(0.0, 255.0) as u8;
                buf[idx + 2] = (b_acc / a_acc).round().clamp(0.0, 255.0) as u8;
                buf[idx + 3] = (a_norm * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    buf
}

fn in_waveform_cloud(u: f32, v: f32) -> bool {
    // Bottom flat baseline at v = 0.72; reject outside overall horizontal/vertical span early.
    const BASE_Y: f32 = 0.71;
    if !(0.14..=0.86).contains(&u) || !(0.28..=BASE_Y).contains(&v) {
        return false;
    }

    // 7 crisp vertical equalizer bars separated by 6 narrow gaps.
    const BAR_CENTERS: [f32; 7] = [0.185, 0.290, 0.395, 0.500, 0.605, 0.710, 0.815];
    const BAR_HALF_W: f32 = 0.036;
    if !BAR_CENTERS
        .iter()
        .any(|&cx| (u - cx).abs() <= BAR_HALF_W)
    {
        return false;
    }

    // Asymmetric SoundCloud silhouette: 4 dome circles + lower body band.
    let in_dome = |cx: f32, cy: f32, r: f32| -> bool {
        let dx = u - cx;
        let dy = v - cy;
        dx * dx + dy * dy <= r * r
    };

    let body = v >= 0.56 && v <= BASE_Y && u >= 0.14 && u <= 0.86;
    let d1 = in_dome(0.24, 0.58, 0.10);
    let d2 = in_dome(0.39, 0.49, 0.13);
    let d3 = in_dome(0.58, 0.46, 0.18);
    let d4 = in_dome(0.76, 0.58, 0.10);

    body || d1 || d2 || d3 || d4
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn waveform_gradient(t: f32) -> (f32, f32, f32) {
    // #ff5500 -> #ff7936 -> #f69f92 -> #c39de6 -> #aebaf3
    const STOPS: [(f32, [f32; 3]); 5] = [
        (0.00, [0xff as f32, 0x55 as f32, 0x00 as f32]),
        (0.25, [0xff as f32, 0x79 as f32, 0x36 as f32]),
        (0.50, [0xf6 as f32, 0x9f as f32, 0x92 as f32]),
        (0.75, [0xc3 as f32, 0x9d as f32, 0xe6 as f32]),
        (1.00, [0xae as f32, 0xba as f32, 0xf3 as f32]),
    ];
    for w in STOPS.windows(2) {
        let (t0, c0) = w[0];
        let (t1, c1) = w[1];
        if t <= t1 {
            let local = ((t - t0) / (t1 - t0)).clamp(0.0, 1.0);
            return (
                lerp(c0[0], c1[0], local),
                lerp(c0[1], c1[1], local),
                lerp(c0[2], c1[2], local),
            );
        }
    }
    let last = STOPS[STOPS.len() - 1].1;
    (last[0], last[1], last[2])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_icon_rgba_dimensions_and_non_empty() {
        let s = 32u32;
        let pixels = generate_tray_rgba_icon(s);
        assert_eq!(pixels.len(), (s * s * 4) as usize);
        // Transparent rounded-square exterior corners.
        assert_eq!(pixels[3], 0);
        assert_eq!(pixels[((s - 1) * 4 + 3) as usize], 0);
        assert_eq!(pixels[(((s - 1) * s) * 4 + 3) as usize], 0);
        assert_eq!(pixels[(((s * s) - 1) * 4 + 3) as usize], 0);
        // Opaque interior pixels.
        assert!(pixels.chunks(4).any(|p| p[3] == 255));
        // Contains both warm SoundCloud orange and cool periwinkle bar pixels.
        assert!(
            pixels
                .chunks(4)
                .any(|p| p[3] > 200 && p[0] > 210 && p[1] < 140 && p[2] < 90),
            "expected warm orange waveform pixels"
        );
        assert!(
            pixels
                .chunks(4)
                .any(|p| p[3] > 200 && p[2] > 200 && p[0] > 130),
            "expected cool periwinkle waveform pixels"
        );
    }
}
