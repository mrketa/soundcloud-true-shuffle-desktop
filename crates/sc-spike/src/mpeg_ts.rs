/// Pure-Rust MPEG-TS (188-byte packet) audio PES payload extractor.
/// Handles adaptation fields and strips TS/PES headers for audio stream IDs 0xC0..=0xDF.
pub const TS_PACKET_SIZE: usize = 188;

pub fn is_mpeg_ts(data: &[u8]) -> bool {
    if data.len() < TS_PACKET_SIZE {
        return false;
    }
    if data[0] != 0x47 {
        return false;
    }
    if data.len() >= TS_PACKET_SIZE * 2 {
        data[TS_PACKET_SIZE] == 0x47
    } else {
        true
    }
}

/// Extract concatenated elementary audio bytes (MP3 or ADTS AAC) from MPEG-TS bytes.
/// Returns `Vec<u8>` containing stripped PES payloads for the first audio PID encountered.
pub fn extract_audio_pes(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut offset = 0usize;
    let mut audio_pid: Option<u16> = None;
    let mut in_audio_pes = false;

    while offset + TS_PACKET_SIZE <= data.len() {
        // Re-sync on 0x47 if any padding/junk exists between packets.
        if data[offset] != 0x47 {
            if let Some(rel) = data[offset..].iter().position(|&b| b == 0x47) {
                offset += rel;
                if offset + TS_PACKET_SIZE > data.len() {
                    break;
                }
            } else {
                break;
            }
        }

        let pkt = &data[offset..offset + TS_PACKET_SIZE];
        offset += TS_PACKET_SIZE;

        let pusi = (pkt[1] & 0x40) != 0;
        let pid = (((pkt[1] & 0x1F) as u16) << 8) | (pkt[2] as u16);
        let afc = (pkt[3] >> 4) & 0x03;

        // Ignore null packets (0x1FFF) and PAT/CAT/NIT tables (0x0000..=0x0002).
        if pid == 0x1FFF || pid <= 0x0002 {
            continue;
        }
        // Adaptation field only (no payload).
        if afc == 0 || afc == 2 {
            continue;
        }

        let mut payload_start = 4usize;
        if afc == 3 {
            let af_len = pkt[4] as usize;
            payload_start = 5usize.saturating_add(af_len);
            if payload_start >= TS_PACKET_SIZE {
                continue;
            }
        }
        let payload = &pkt[payload_start..];

        if pusi {
            if let Some(pes_offset) = parse_audio_pes_header_offset(payload) {
                if audio_pid.is_none() {
                    audio_pid = Some(pid);
                }
                if audio_pid == Some(pid) {
                    in_audio_pes = true;
                    out.extend_from_slice(&payload[pes_offset..]);
                } else {
                    in_audio_pes = false;
                }
            } else if audio_pid == Some(pid) {
                in_audio_pes = false;
            }
        } else if in_audio_pes && audio_pid == Some(pid) {
            out.extend_from_slice(payload);
        }
    }

    out
}

/// If `payload` starts with a PES packet header for an audio stream (0xC0..=0xDF),
/// return the byte offset where the elementary audio payload begins.
fn parse_audio_pes_header_offset(payload: &[u8]) -> Option<usize> {
    if payload.len() < 9 {
        return None;
    }
    if payload[0] != 0x00 || payload[1] != 0x00 || payload[2] != 0x01 {
        return None;
    }
    let stream_id = payload[3];
    if !(0xC0..=0xDF).contains(&stream_id) {
        return None;
    }
    let header_data_len = payload[8] as usize;
    let es_start = 9usize.saturating_add(header_data_len);
    if es_start <= payload.len() {
        Some(es_start)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_ts_packet(pid: u16, pusi: bool, adaptation: Option<&[u8]>, payload: &[u8]) -> [u8; TS_PACKET_SIZE] {
        let mut pkt = [0xFFu8; TS_PACKET_SIZE];
        pkt[0] = 0x47;
        pkt[1] = (if pusi { 0x40 } else { 0x00 }) | (((pid >> 8) as u8) & 0x1F);
        pkt[2] = (pid & 0xFF) as u8;

        match adaptation {
            Some(af) => {
                pkt[3] = 0x30 | 0x01; // adaptation + payload
                pkt[4] = af.len() as u8;
                pkt[5..5 + af.len()].copy_from_slice(af);
                let start = 5 + af.len();
                let copy_len = payload.len().min(TS_PACKET_SIZE - start);
                pkt[start..start + copy_len].copy_from_slice(&payload[..copy_len]);
            }
            None => {
                pkt[3] = 0x10 | 0x01; // payload only
                let copy_len = payload.len().min(TS_PACKET_SIZE - 4);
                pkt[4..4 + copy_len].copy_from_slice(&payload[..copy_len]);
            }
        }
        pkt
    }

    #[test]
    fn extracts_audio_pes_with_and_without_adaptation_field() {
        let mut ts = Vec::new();
        // Non-audio PAT packet should be ignored.
        ts.extend_from_slice(&build_ts_packet(0x0000, true, None, &[0x00, 0x00, 0x01, 0xE0]));

        // First audio packet (PUSI=1, stream_id=0xC0, PTS=5 bytes)
        let mut p1 = vec![
            0x00, 0x00, 0x01, 0xC0, // start code + audio stream ID
            0x00, 0x00, // PES packet length (0 = unbounded)
            0x80, 0x80, // flags (PTS present)
            0x05, // header data len = 5
            0x21, 0x00, 0x01, 0x00, 0x01, // dummy PTS
        ];
        let audio_part1 = vec![0xAA; 170];
        p1.extend_from_slice(&audio_part1);
        ts.extend_from_slice(&build_ts_packet(0x0101, true, None, &p1));

        // Second audio packet (PUSI=0, with 7-byte adaptation field)
        let af = [0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
        let audio_part2 = vec![0xBB; TS_PACKET_SIZE - 5 - af.len()];
        ts.extend_from_slice(&build_ts_packet(0x0101, false, Some(&af), &audio_part2));

        // Non-matching video PES packet (0xE0) on another PID must be ignored.
        let mut v = vec![0x00, 0x00, 0x01, 0xE0, 0x00, 0x10, 0x80, 0x00, 0x00];
        v.extend_from_slice(&[0xCC; 40]);
        ts.extend_from_slice(&build_ts_packet(0x0102, true, None, &v));

        assert!(is_mpeg_ts(&ts));
        let extracted = extract_audio_pes(&ts);
        let mut expected = Vec::new();
        expected.extend_from_slice(&audio_part1);
        expected.extend_from_slice(&audio_part2);
        assert_eq!(extracted, expected);
    }
}
