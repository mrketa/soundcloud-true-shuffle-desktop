use std::collections::HashMap;

use anyhow::{Context, Result, bail};

#[derive(Debug, Clone)]
pub struct VoiceMatrix {
    pub rows: usize,
    pub cols: usize,
    pub data: Vec<f32>,
}

/// Parses an uncompressed `.npz` archive (ZIP containing NumPy `.npy` float32 matrices)
/// matching `parseVoicesNpz` in `SC Trueshuffle.js`, including ZIP64 extra fields.
pub fn parse_voices_npz(bytes: &[u8]) -> Result<HashMap<String, VoiceMatrix>> {
    if bytes.len() < 22 {
        bail!("voice archive too small");
    }
    let min_eocd = bytes.len().saturating_sub(65_535 + 22);
    let mut eocd = bytes.len() - 22;
    loop {
        if read_u32_le(bytes, eocd) == Some(0x0605_4b50) {
            break;
        }
        if eocd <= min_eocd {
            bail!("invalid voice archive: missing EOCD");
        }
        eocd -= 1;
    }

    let count = read_u16_le(bytes, eocd.checked_add(10).context("EOCD count off")?)
        .context("missing EOCD entry count")? as usize;
    let mut cd = read_u32_le(bytes, eocd.checked_add(16).context("EOCD CD off")?)
        .context("missing EOCD CD offset")? as usize;
    let mut out = HashMap::new();

    for _ in 0..count {
        if read_u32_le(bytes, cd) != Some(0x0201_4b50) {
            break;
        }
        let method = read_u16_le(bytes, cd.checked_add(10).context("CD method off")?)
            .context("CD method")?;
        let name_len = read_u16_le(bytes, cd.checked_add(28).context("CD name len off")?)
            .context("CD name len")? as usize;
        let extra_len = read_u16_le(bytes, cd.checked_add(30).context("CD extra len off")?)
            .context("CD extra len")? as usize;
        let comment_len = read_u16_le(bytes, cd.checked_add(32).context("CD comment len off")?)
            .context("CD comment len")? as usize;
        let comp_size = read_u32_le(bytes, cd.checked_add(20).context("CD comp off")?)
            .context("CD comp size")? as u64;
        let uncomp_size = read_u32_le(bytes, cd.checked_add(24).context("CD uncomp off")?)
            .context("CD uncomp size")? as u64;
        let mut local_off = read_u32_le(bytes, cd.checked_add(42).context("CD local off")?)
            .context("CD local off")? as u64;

        let name_start = cd.checked_add(46).context("CD name start overflow")?;
        let name_end = name_start
            .checked_add(name_len)
            .context("CD name end overflow")?;
        let raw_name = bytes.get(name_start..name_end).context("CD name slice")?;
        let name = String::from_utf8_lossy(raw_name)
            .trim_end_matches(".npy")
            .to_string();

        let e_end = name_end
            .checked_add(extra_len)
            .context("CD extra end overflow")?;
        if e_end > bytes.len() {
            bail!("truncated CD extra field for '{name}'");
        }
        if comp_size == 0xffff_ffff || local_off == 0xffff_ffff {
            let mut eo = name_end;
            while let Some(hdr_end) = eo.checked_add(4)
                && hdr_end <= e_end
            {
                let eid = read_u16_le(bytes, eo).unwrap_or(0);
                let esz = read_u16_le(bytes, eo + 2).unwrap_or(0) as usize;
                let field_end = hdr_end
                    .checked_add(esz)
                    .context("ZIP64 extra field overflow")?;
                if field_end > e_end {
                    bail!("truncated ZIP64 extra field for '{name}'");
                }
                if eid == 0x0001 {
                    let mut p = hdr_end;
                    if uncomp_size == 0xffff_ffff {
                        p = p.checked_add(8).context("ZIP64 uncomp overflow")?;
                    }
                    if comp_size == 0xffff_ffff {
                        p = p.checked_add(8).context("ZIP64 comp overflow")?;
                    }
                    if local_off == 0xffff_ffff {
                        let off_end = p.checked_add(8).context("ZIP64 local off overflow")?;
                        if off_end <= field_end
                            && let Some(off64) = read_u64_le(bytes, p)
                        {
                            local_off = off64;
                        } else {
                            bail!("truncated ZIP64 local header offset for '{name}'");
                        }
                    }
                }
                eo = field_end;
            }
        }

        if method != 0 {
            bail!("unsupported compressed .npz entry '{name}' (method {method})");
        }

        let lo = usize::try_from(local_off).context("local header offset overflow")?;
        if read_u32_le(bytes, lo) != Some(0x0403_4b50) {
            bail!("invalid local file header magic for '{name}'");
        }
        let l_name_len = read_u16_le(bytes, lo.checked_add(26).context("LH name len off")?)
            .context("LH name len")? as usize;
        let l_extra_len = read_u16_le(bytes, lo.checked_add(28).context("LH extra len off")?)
            .context("LH extra len")? as usize;
        let data_off = lo
            .checked_add(30)
            .and_then(|v| v.checked_add(l_name_len))
            .and_then(|v| v.checked_add(l_extra_len))
            .context("data offset overflow")?;
        let data_hdr_end = data_off.checked_add(10).context("npy header off overflow")?;
        if data_hdr_end > bytes.len() {
            bail!("truncated .npy header for '{name}'");
        }
        if bytes.get(data_off..data_off + 6) != Some(b"\x93NUMPY") {
            bail!("invalid .npy magic for '{name}'");
        }
        let major = bytes[data_off + 6];
        let (hdr_len, hdr_start) = match major {
            1 => {
                let hl = read_u16_le(bytes, data_off + 8).context("npy v1 hdr len")? as usize;
                (hl, data_off + 10)
            }
            2 => {
                if data_off.checked_add(12).is_none_or(|end| end > bytes.len()) {
                    bail!("truncated .npy v2 header for '{name}'");
                }
                let hl = read_u32_le(bytes, data_off + 8).context("npy v2 hdr len")? as usize;
                (hl, data_off + 12)
            }
            other => bail!("unsupported .npy format version {other} for '{name}'"),
        };
        let hdr_end = hdr_start
            .checked_add(hdr_len)
            .context("npy header end overflow")?;
        let hdr_bytes = bytes.get(hdr_start..hdr_end).context("npy header slice")?;
        let hdr = String::from_utf8_lossy(hdr_bytes);
        if !hdr.contains("'<f4'") && !hdr.contains("\"<f4\"") {
            bail!("unsupported .npy dtype for '{name}' (expected '<f4')");
        }
        if hdr.contains("fortran_order': True") || hdr.contains("fortran_order\": True") {
            bail!("unsupported Fortran-ordered .npy matrix for '{name}'");
        }
        let (rows, cols) = parse_shape_2d(&hdr)
            .with_context(|| format!("expected non-empty exact 2D shape for '{name}'"))?;
        let float_count = rows.checked_mul(cols).context("shape overflow")?;
        let byte_count = float_count.checked_mul(4).context("byte overflow")?;
        let f_end = hdr_end
            .checked_add(byte_count)
            .context("npy float end overflow")?;
        let f_bytes = bytes.get(hdr_end..f_end).context("npy float slice")?;
        let mut data = Vec::with_capacity(float_count);
        for chunk in f_bytes.chunks_exact(4) {
            data.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
        }
        out.insert(name, VoiceMatrix { rows, cols, data });

        cd = e_end
            .checked_add(comment_len)
            .context("next CD entry overflow")?;
    }

    if out.is_empty() {
        bail!("no voice embeddings found in .npz archive");
    }
    Ok(out)
}

fn parse_shape_2d(header: &str) -> Option<(usize, usize)> {
    let key_idx = header.find("'shape'").or_else(|| header.find("\"shape\""))?;
    let open = header[key_idx..].find('(')? + key_idx + 1;
    let close = header[open..].find(')')? + open;
    let inner = &header[open..close];
    let mut parts = Vec::new();
    for tok in inner.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(tok.parse::<usize>().ok()?);
    }
    if parts.len() != 2 || parts[0] == 0 || parts[1] == 0 {
        return None;
    }
    Some((parts[0], parts[1]))
}

fn read_u16_le(buf: &[u8], off: usize) -> Option<u16> {
    let end = off.checked_add(2)?;
    let s = buf.get(off..end)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
    let end = off.checked_add(4)?;
    let s = buf.get(off..end)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_u64_le(buf: &[u8], off: usize) -> Option<u64> {
    let end = off.checked_add(8)?;
    let s = buf.get(off..end)?;
    Some(u64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_synthetic_uncompressed_npz() {
        let mut npy = Vec::new();
        npy.extend_from_slice(b"\x93NUMPY\x01\x00");
        let hdr = b"{'descr': '<f4', 'fortran_order': False, 'shape': (2, 3), }   \n";
        npy.extend_from_slice(&(hdr.len() as u16).to_le_bytes());
        npy.extend_from_slice(hdr);
        let vals = [1.0_f32, 2.0, 3.0, 4.0, 5.0, 6.0];
        for v in vals {
            npy.extend_from_slice(&v.to_le_bytes());
        }

        let name = b"expr-voice-2-m.npy";
        let mut zip = Vec::new();
        let lh_off = 0_u32;
        // Local file header
        zip.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
        zip.extend_from_slice(&20_u16.to_le_bytes());
        zip.extend_from_slice(&0_u16.to_le_bytes());
        zip.extend_from_slice(&0_u16.to_le_bytes());
        zip.extend_from_slice(&0_u32.to_le_bytes());
        zip.extend_from_slice(&0_u32.to_le_bytes());
        zip.extend_from_slice(&(npy.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(npy.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(name.len() as u16).to_le_bytes());
        zip.extend_from_slice(&0_u16.to_le_bytes());
        zip.extend_from_slice(name);
        zip.extend_from_slice(&npy);

        // Central directory header
        let cd_off = zip.len() as u32;
        zip.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
        zip.extend_from_slice(&20_u16.to_le_bytes());
        zip.extend_from_slice(&20_u16.to_le_bytes());
        zip.extend_from_slice(&0_u16.to_le_bytes());
        zip.extend_from_slice(&0_u16.to_le_bytes());
        zip.extend_from_slice(&0_u32.to_le_bytes());
        zip.extend_from_slice(&0_u32.to_le_bytes());
        zip.extend_from_slice(&(npy.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(npy.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(name.len() as u16).to_le_bytes());
        zip.extend_from_slice(&0_u16.to_le_bytes());
        zip.extend_from_slice(&0_u16.to_le_bytes());
        zip.extend_from_slice(&0_u16.to_le_bytes());
        zip.extend_from_slice(&0_u16.to_le_bytes());
        zip.extend_from_slice(&0_u32.to_le_bytes());
        zip.extend_from_slice(&lh_off.to_le_bytes());
        zip.extend_from_slice(name);
        let cd_size = zip.len() as u32 - cd_off;

        // EOCD
        zip.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
        zip.extend_from_slice(&0_u16.to_le_bytes());
        zip.extend_from_slice(&0_u16.to_le_bytes());
        zip.extend_from_slice(&1_u16.to_le_bytes());
        zip.extend_from_slice(&1_u16.to_le_bytes());
        zip.extend_from_slice(&cd_size.to_le_bytes());
        zip.extend_from_slice(&cd_off.to_le_bytes());
        zip.extend_from_slice(&0_u16.to_le_bytes());

        let map = parse_voices_npz(&zip).expect("parse npz");
        let vm = map.get("expr-voice-2-m").expect("voice entry");
        assert_eq!(vm.rows, 2);
        assert_eq!(vm.cols, 3);
        assert_eq!(vm.data, vals);
    }
}
