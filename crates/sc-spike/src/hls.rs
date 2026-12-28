use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::Mutex;
use std::sync::mpsc::Receiver;

use aes::Aes128;
use anyhow::{Context, Result, bail};
use cbc::cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
use m3u8_rs::{KeyMethod, Playlist};
use reqwest::Client;
use symphonia::core::io::MediaSource;
use url::Url;

use crate::mpeg_ts::{extract_audio_pes, is_mpeg_ts};

type Aes128CbcDec = cbc::Decryptor<Aes128>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerKind {
    Fmp4,
    MpegTs,
    Mp3,
    AdtsAac,
    Ogg,
    Unknown,
}

impl ContainerKind {
    pub fn symphonia_hint(self) -> &'static str {
        match self {
            ContainerKind::Fmp4 => "mp4",
            ContainerKind::MpegTs => "mp3", // after PES stripping
            ContainerKind::Mp3 => "mp3",
            ContainerKind::AdtsAac => "aac",
            ContainerKind::Ogg => "ogg",
            ContainerKind::Unknown => "mp3",
        }
    }
}

#[derive(Debug, Clone)]
pub struct HlsSegmentPlan {
    pub url: String,
    pub duration_secs: f32,
    pub media_sequence: u64,
    pub key_uri: Option<String>,
    pub key_iv: Option<[u8; 16]>,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct HlsPlan {
    pub init_map_url: Option<String>,
    pub media_playlist_url: String,
    pub segments: Vec<HlsSegmentPlan>,
    pub is_encrypted_aes128: bool,
    pub total_duration_secs: f32,
}

pub fn sniff_container(bytes: &[u8]) -> ContainerKind {
    if bytes.len() >= 8 && &bytes[4..8] == b"ftyp" {
        return ContainerKind::Fmp4;
    }
    if bytes.len() >= 8 && (&bytes[4..8] == b"moof" || &bytes[4..8] == b"styp" || &bytes[4..8] == b"moov") {
        return ContainerKind::Fmp4;
    }
    if is_mpeg_ts(bytes) {
        return ContainerKind::MpegTs;
    }
    if bytes.len() >= 4 && &bytes[0..4] == b"OggS" {
        return ContainerKind::Ogg;
    }
    if bytes.len() >= 3 && &bytes[0..3] == b"ID3" {
        return ContainerKind::Mp3;
    }
    if bytes.len() >= 2 && bytes[0] == 0xFF {
        // Distinguish ADTS AAC (syncword 0xFFF, layer bits 00) from MP3 (layer bits != 00).
        let b1 = bytes[1];
        if (b1 & 0xF6) == 0xF0 {
            return ContainerKind::AdtsAac;
        }
        if (b1 & 0xE0) == 0xE0 {
            return ContainerKind::Mp3;
        }
    }
    ContainerKind::Unknown
}

pub fn sniff_container_from_extracted(raw: &[u8]) -> (ContainerKind, Vec<u8>) {
    let kind = sniff_container(raw);
    if kind == ContainerKind::MpegTs {
        let es = extract_audio_pes(raw);
        let inner = sniff_container(&es);
        let out_kind = if inner == ContainerKind::Unknown {
            ContainerKind::Mp3
        } else {
            inner
        };
        (out_kind, es)
    } else {
        (kind, raw.to_vec())
    }
}

pub async fn fetch_and_parse_hls(http: &Client, manifest_url: &str) -> Result<HlsPlan> {
    let mut current_url = manifest_url.to_string();
    for _depth in 0..3 {
        let resp = http
            .get(&current_url)
            .send()
            .await
            .with_context(|| format!("failed to fetch HLS manifest {current_url}"))?;
        let status = resp.status();
        let body = resp.bytes().await?;
        if !status.is_success() {
            bail!("HLS manifest returned HTTP {status}: {current_url}");
        }
        let base = Url::parse(&current_url)?;
        let parsed = m3u8_rs::parse_playlist_res(&body)
            .map_err(|e| anyhow::anyhow!("failed to parse m3u8 manifest {current_url}: {e:?}"))?;

        match parsed {
            Playlist::MasterPlaylist(master) => {
                let best = master
                    .variants
                    .iter()
                    .max_by_key(|v| v.bandwidth)
                    .context("master HLS playlist contains no variants")?;
                current_url = base.join(&best.uri)?.to_string();
            }
            Playlist::MediaPlaylist(media) => {
                let mut init_map_url: Option<String> = None;
                let mut active_key_uri: Option<String> = None;
                let mut active_key_iv: Option<[u8; 16]> = None;
                let mut is_encrypted_aes128 = false;
                let mut segments = Vec::with_capacity(media.segments.len());
                let mut total_duration_secs = 0.0f32;

                for (idx, seg) in media.segments.iter().enumerate() {
                    if let Some(map) = &seg.map {
                        init_map_url = Some(base.join(&map.uri)?.to_string());
                    }
                    if let Some(key) = &seg.key {
                        match &key.method {
                            KeyMethod::None => {
                                active_key_uri = None;
                                active_key_iv = None;
                            }
                            KeyMethod::AES128 => {
                                is_encrypted_aes128 = true;
                                if let Some(uri) = &key.uri {
                                    active_key_uri = Some(base.join(uri)?.to_string());
                                }
                                active_key_iv = match &key.iv {
                                    Some(iv_str) => Some(parse_hls_iv(iv_str)?),
                                    None => None,
                                };
                            }
                            other => {
                                bail!("Unsupported HLS encryption method: {other:?}");
                            }
                        }
                    }
                    let seg_url = base.join(&seg.uri)?.to_string();
                    total_duration_secs += seg.duration;
                    segments.push(HlsSegmentPlan {
                        url: seg_url,
                        duration_secs: seg.duration,
                        media_sequence: media.media_sequence + idx as u64,
                        key_uri: active_key_uri.clone(),
                        key_iv: active_key_iv,
                    });
                }

                return Ok(HlsPlan {
                    init_map_url,
                    media_playlist_url: current_url,
                    segments,
                    is_encrypted_aes128,
                    total_duration_secs,
                });
            }
        }
    }
    bail!("Exceeded HLS master playlist redirect depth for {manifest_url}")
}

pub fn parse_hls_iv(raw: &str) -> Result<[u8; 16]> {
    let trimmed = raw
        .trim()
        .strip_prefix("0x")
        .or_else(|| raw.trim().strip_prefix("0X"))
        .unwrap_or(raw.trim());
    let bytes = hex::decode(trimmed).with_context(|| format!("invalid hex HLS IV '{raw}'"))?;
    if bytes.len() > 16 {
        bail!("HLS IV exceeds 16 bytes: {} bytes", bytes.len());
    }
    let mut iv = [0u8; 16];
    let start = 16 - bytes.len();
    iv[start..].copy_from_slice(&bytes);
    Ok(iv)
}

pub fn sequence_iv(media_sequence: u64) -> [u8; 16] {
    let mut iv = [0u8; 16];
    iv[8..16].copy_from_slice(&media_sequence.to_be_bytes());
    iv
}

pub fn decrypt_aes128_cbc(
    ciphertext: &[u8],
    key: &[u8; 16],
    iv: &[u8; 16],
) -> Result<Vec<u8>> {
    let mut buf = ciphertext.to_vec();
    let plain = Aes128CbcDec::new(key.into(), iv.into())
        .decrypt_padded_mut::<Pkcs7>(&mut buf)
        .map_err(|_| anyhow::anyhow!("AES-128-CBC PKCS7 decryption failed (len={})", ciphertext.len()))?;
    Ok(plain.to_vec())
}

pub async fn fetch_segment_bytes(
    http: &Client,
    seg: &HlsSegmentPlan,
    key_cache: &mut HashMap<String, [u8; 16]>,
) -> Result<Vec<u8>> {
    let resp = http
        .get(&seg.url)
        .send()
        .await
        .with_context(|| format!("failed to fetch segment {}", seg.url))?;
    if !resp.status().is_success() {
        bail!("HLS segment returned HTTP {}: {}", resp.status(), seg.url);
    }
    let raw = resp.bytes().await?;
    if let Some(key_uri) = &seg.key_uri {
        let key = if let Some(cached) = key_cache.get(key_uri) {
            *cached
        } else {
            let k_resp = http.get(key_uri).send().await?;
            if !k_resp.status().is_success() {
                bail!("HLS AES-128 key returned HTTP {}: {}", k_resp.status(), key_uri);
            }
            let k_bytes = k_resp.bytes().await?;
            if k_bytes.len() != 16 {
                bail!("Expected 16-byte AES-128 key, got {} bytes", k_bytes.len());
            }
            let mut key_arr = [0u8; 16];
            key_arr.copy_from_slice(&k_bytes);
            key_cache.insert(key_uri.clone(), key_arr);
            key_arr
        };
        let iv = seg.key_iv.unwrap_or_else(|| sequence_iv(seg.media_sequence));
        decrypt_aes128_cbc(&raw, &key, &iv)
    } else {
        Ok(raw.to_vec())
    }
}

/// Bounded streaming MediaSource backed by a synchronous channel (capacity 4 segments).
pub struct ChannelMediaSource {
    rx: Mutex<Receiver<Vec<u8>>>,
    current: Vec<u8>,
    pos: usize,
    total_read: u64,
    eof: bool,
}

impl ChannelMediaSource {
    pub fn from_prefix_and_receiver(prefix: Vec<u8>, rx: Receiver<Vec<u8>>) -> Self {
        Self {
            rx: Mutex::new(rx),
            current: prefix,
            pos: 0,
            total_read: 0,
            eof: false,
        }
    }
}

impl Read for ChannelMediaSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.eof {
            return Ok(0);
        }
        while self.pos >= self.current.len() {
            let recv_res = self
                .rx
                .lock()
                .map_err(|_| io::Error::other("channel mutex poisoned"))?
                .recv();
            match recv_res {
                Ok(chunk) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    self.current = chunk;
                    self.pos = 0;
                }
                Err(_) => {
                    self.eof = true;
                    return Ok(0);
                }
            }
        }
        let available = &self.current[self.pos..];
        let n = available.len().min(buf.len());
        buf[..n].copy_from_slice(&available[..n]);
        self.pos += n;
        self.total_read += n as u64;
        Ok(n)
    }
}

impl Seek for ChannelMediaSource {
    fn seek(&mut self, _pos: SeekFrom) -> io::Result<u64> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "ChannelMediaSource is non-seekable",
        ))
    }
}

impl MediaSource for ChannelMediaSource {
    fn is_seekable(&self) -> bool {
        false
    }

    fn byte_len(&self) -> Option<u64> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cbc::cipher::BlockEncryptMut;

    type Aes128CbcEnc = cbc::Encryptor<Aes128>;

    #[test]
    fn decrypts_aes128_cbc_with_explicit_and_sequence_iv() {
        let key: [u8; 16] = *b"0123456789abcdef";
        let explicit_iv = parse_hls_iv("0x00112233445566778899aabbccddeeff").unwrap();
        let plain = b"Hello SoundCloud True Shuffle AES-128 HLS segment payload!";

        let mut buf = vec![0u8; plain.len() + 16];
        buf[..plain.len()].copy_from_slice(plain);
        let ct1 = Aes128CbcEnc::new(&key.into(), &explicit_iv.into())
            .encrypt_padded_mut::<Pkcs7>(&mut buf, plain.len())
            .unwrap()
            .to_vec();
        assert_eq!(decrypt_aes128_cbc(&ct1, &key, &explicit_iv).unwrap(), plain);

        let seq_iv = sequence_iv(42);
        assert_eq!(&seq_iv[8..16], &42u64.to_be_bytes());
        let mut buf2 = vec![0u8; plain.len() + 16];
        buf2[..plain.len()].copy_from_slice(plain);
        let ct2 = Aes128CbcEnc::new(&key.into(), &seq_iv.into())
            .encrypt_padded_mut::<Pkcs7>(&mut buf2, plain.len())
            .unwrap()
            .to_vec();
        assert_eq!(decrypt_aes128_cbc(&ct2, &key, &seq_iv).unwrap(), plain);
    }

    #[test]
    fn sniffs_common_audio_containers() {
        let mut fmp4 = vec![0u8; 12];
        fmp4[4..8].copy_from_slice(b"ftyp");
        assert_eq!(sniff_container(&fmp4), ContainerKind::Fmp4);

        let mut adts = vec![0xFF, 0xF1, 0x50, 0x80];
        adts.resize(16, 0);
        assert_eq!(sniff_container(&adts), ContainerKind::AdtsAac);

        let mut mp3 = vec![0xFF, 0xFB, 0x90, 0x00];
        mp3.resize(16, 0);
        assert_eq!(sniff_container(&mp3), ContainerKind::Mp3);

        assert_eq!(sniff_container(b"ID3\x04\x00\x00"), ContainerKind::Mp3);
        assert_eq!(sniff_container(b"OggS\x00\x02"), ContainerKind::Ogg);
    }
}
