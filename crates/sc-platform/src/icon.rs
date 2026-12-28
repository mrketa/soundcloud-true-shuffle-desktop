/// Procedural RGBA icon matching True Shuffle Dark (#090a0c) + Cool Accent (#aebaf3).
/// Requires zero external image files on disk.
pub fn generate_tray_rgba_icon(size: u32) -> Vec<u8> {
    let s = size.max(16);
    let mut buf = vec![0u8; (s * s * 4) as usize];
    let center = (s as f32 - 1.0) * 0.5;
    let radius = s as f32 * 0.44;
    let inner_r = s as f32 * 0.40;

    for y in 0..s {
        for x in 0..s {
            let fx = x as f32 - center;
            let fy = y as f32 - center;
            let dist = (fx * fx + fy * fy).sqrt();
            let idx = ((y * s + x) * 4) as usize;

            if dist > radius + 0.6 {
                continue;
            }

            // Anti-aliased outer rounded disc (#090a0c with subtle #aebaf3 ring).
            let edge_alpha = (radius + 0.6 - dist).clamp(0.0, 1.0);
            let mut r = 0x09u8;
            let mut g = 0x0au8;
            let mut b = 0x0cu8;

            if dist > inner_r {
                r = 0xae;
                g = 0xba;
                b = 0xf3;
            } else {
                // Normalized coordinates inside disc [-1, 1].
                let nx = fx / inner_r;
                let ny = fy / inner_r;
                // Minimal crisp play triangle shifted slightly right for optical balance.
                let in_play = nx >= -0.26
                    && nx <= 0.44
                    && ny.abs() <= (0.44 - nx) * 0.72;
                if in_play {
                    r = 0xae;
                    g = 0xba;
                    b = 0xf3;
                }
            }

            buf[idx] = r;
            buf[idx + 1] = g;
            buf[idx + 2] = b;
            buf[idx + 3] = (edge_alpha * 255.0).round() as u8;
        }
    }
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_icon_rgba_dimensions_and_non_empty() {
        let pixels = generate_tray_rgba_icon(32);
        assert_eq!(pixels.len(), 32 * 32 * 4);
        assert!(pixels.chunks(4).any(|p| p[3] == 255));
        assert!(pixels.chunks(4).any(|p| p[0] == 0xae && p[1] == 0xba && p[2] == 0xf3));
    }
}
