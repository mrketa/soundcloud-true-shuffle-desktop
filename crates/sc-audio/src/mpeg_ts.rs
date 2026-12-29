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

/// Stateful MPEG-TS (188-byte packet) audio PES payload extractor.
/// Preserves `audio_pid`, `in_audio_pes`, and unaligned trailing bytes across chunk boundaries.
#[derive(Debug, Default)]
pub struct MpegTsAudioExtractor {
    audio_pid: Option<u16>,
    in_audio_pes: bool,
    remainder: Vec<u8>,
}

impl MpegTsAudioExtractor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len());
        self.push_into(data, &mut out);
        out
    }

    pub fn push_into(&mut self, data: &[u8], out: &mut Vec<u8>) {
        if data.is_empty() && self.remainder.len() < TS_PACKET_SIZE {
            return;
        }
        if self.remainder.is_empty() {
            let consumed = self.process_slice(data, out);
            if consumed < data.len() {
                self.remainder.extend_from_slice(&data[consumed..]);
            }
        } else {
            self.remainder.extend_from_slice(data);
            let buf = std::mem::take(&mut self.remainder);
            let consumed = self.process_slice(&buf, out);
            if consumed < buf.len() {
                self.remainder.extend_from_slice(&buf[consumed..]);
            }
        }
    }

    pub fn flush(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        self.flush_into(&mut out);
        out
    }

    pub fn flush_into(&mut self, out: &mut Vec<u8>) {
        if self.remainder.len() >= TS_PACKET_SIZE {
            let buf = std::mem::take(&mut self.remainder);
            let _ = self.process_slice(&buf, out);
        } else {
            self.remainder.clear();
        }
        self.in_audio_pes = false;
    }

    fn process_slice(&mut self, data: &[u8], out: &mut Vec<u8>) -> usize {
        let mut offset = 0usize;

        while offset + TS_PACKET_SIZE <= data.len() {
            if data[offset] != 0x47 {
                if let Some(rel) = data[offset..].iter().position(|&b| b == 0x47) {
                    offset += rel;
                    if offset + TS_PACKET_SIZE > data.len() {
                        break;
                    }
                } else {
                    return data.len();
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
                    if self.audio_pid.is_none() {
                        self.audio_pid = Some(pid);
                    }
                    if self.audio_pid == Some(pid) {
                        self.in_audio_pes = true;
                        out.extend_from_slice(&payload[pes_offset..]);
                    }
                } else if self.audio_pid == Some(pid) {
                    self.in_audio_pes = false;
                }
            } else if self.in_audio_pes && self.audio_pid == Some(pid) {
                out.extend_from_slice(payload);
            }
        }

        offset
    }
}

pub fn extract_audio_pes(data: &[u8]) -> Vec<u8> {
    let mut extractor = MpegTsAudioExtractor::new();
    extractor.push(data)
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
