/// Pure-Rust MPEG-TS (188-byte packet) audio PES payload extractor.
/// Handles adaptation fields and strips TS/PES headers for audio stream IDs `0xC0..=0xDF`.
pub const TS_PACKET_SIZE: usize = 188;

pub fn is_mpeg_ts(data: &[u8]) -> bool {
    if data.len() < TS_PACKET_SIZE || data[0] != 0x47 {
        return false;
    }
    if data.len() >= TS_PACKET_SIZE * 3 {
        data[TS_PACKET_SIZE] == 0x47 && data[TS_PACKET_SIZE * 2] == 0x47
    } else if data.len() >= TS_PACKET_SIZE * 2 {
        data[TS_PACKET_SIZE] == 0x47
    } else {
        true
    }
}

pub fn extract_audio_pes(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut offset = 0usize;
    let mut audio_pid: Option<u16> = None;
    let mut in_audio_pes = false;

    while offset + TS_PACKET_SIZE <= data.len() {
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

        if (pkt[1] & 0x80) != 0 {
            continue;
        }
        let pusi = (pkt[1] & 0x40) != 0;
        let pid = (((pkt[1] & 0x1F) as u16) << 8) | (pkt[2] as u16);
        let afc = (pkt[3] >> 4) & 0x03;

        if pid == 0x1FFF || pid <= 0x0002 || afc == 0 || afc == 2 {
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

fn parse_audio_pes_header_offset(payload: &[u8]) -> Option<usize> {
    if payload.len() < 9 || payload[0] != 0x00 || payload[1] != 0x00 || payload[2] != 0x01 {
        return None;
    }
    let stream_id = payload[3];
    if !(0xC0..=0xDF).contains(&stream_id) {
        return None;
    }
    let es_start = 9usize.saturating_add(payload[8] as usize);
    if es_start <= payload.len() {
        Some(es_start)
    } else {
        None
    }
}
