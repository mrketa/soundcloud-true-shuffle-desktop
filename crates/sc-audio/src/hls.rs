use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aes::Aes128;
use cbc::cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
use m3u8_rs::{KeyMethod, Playlist};
use reqwest::{Client, StatusCode};
use symphonia::core::io::MediaSource;
use tokio::sync::watch;
use url::Url;

use crate::AudioError;
use crate::mpeg_ts::{extract_audio_pes, is_mpeg_ts};

type Aes128CbcDec = cbc::Decryptor<Aes128>;

const HTTP_RETRY_BACKOFFS: [Duration; 3] = [
    Duration::from_millis(250),
    Duration::from_millis(750),
    Duration::from_secs(2),
];
const CHANNEL_RECV_TIMEOUT: Duration = Duration::from_millis(50);
pub(crate) const MAX_HLS_MANIFEST_BYTES: usize = 4 * 1024 * 1024;
pub(crate) const MAX_HLS_KEY_BYTES: usize = 1024;
pub(crate) const MAX_HLS_INIT_BYTES: usize = 4 * 1024 * 1024;
pub(crate) const MAX_HLS_SEGMENT_BYTES: usize = 32 * 1024 * 1024;
pub(crate) const MAX_HLS_KEY_CACHE_ENTRIES: usize = 32;

fn is_retryable_status(status: StatusCode) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error()
}

pub(crate) async fn wait_cancelled(cancel: &mut watch::Receiver<bool>) {
    if *cancel.borrow() {
        return;
    }
    while cancel.changed().await.is_ok() {
        if *cancel.borrow() {
            return;
        }
    }
}

pub(crate) async fn wait_any_cancel(
    global_cancel: &mut watch::Receiver<bool>,
    local_cancel: &mut watch::Receiver<bool>,
) {
    if *global_cancel.borrow() || *local_cancel.borrow() {
        return;
    }
    tokio::select! {
        _ = wait_cancelled(global_cancel) => {}
        _ = wait_cancelled(local_cancel) => {}
    }
}

pub(crate) async fn send_get_with_retry(
    http: &Client,
    url: &str,
    label: &str,
    global_cancel: &mut watch::Receiver<bool>,
    local_cancel: &mut watch::Receiver<bool>,
) -> Result<reqwest::Response, AudioError> {
    let mut attempt = 0usize;
    loop {
        if *global_cancel.borrow() || *local_cancel.borrow() {
            return Err(AudioError::Network(format!("{label} cancelled")));
        }
        let send_res = tokio::select! {
            res = http.get(url).send() => res,
            _ = wait_any_cancel(global_cancel, local_cancel) => {
                return Err(AudioError::Network(format!("{label} cancelled")));
            }
        };
        let err = match send_res {
            Ok(resp) => {
                let status = resp.status();
                if status.is_success() {
                    return Ok(resp);
                }
                let msg = format!("{label} returned HTTP {status}");
                if !is_retryable_status(status) {
                    return Err(AudioError::Network(msg));
                }
                AudioError::Network(msg)
            }
            Err(e) => AudioError::Network(crate::redact_reqwest_error(&e)),
        };

        if attempt >= HTTP_RETRY_BACKOFFS.len() {
            return Err(err);
        }
        let delay = HTTP_RETRY_BACKOFFS[attempt];
        attempt += 1;
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = wait_any_cancel(global_cancel, local_cancel) => {
                return Err(AudioError::Network(format!("{label} cancelled")));
            }
        }
    }
}

pub(crate) async fn fetch_bytes_with_retry(
    http: &Client,
    url: &str,
    label: &str,
    max_bytes: usize,
    global_cancel: &mut watch::Receiver<bool>,
    local_cancel: &mut watch::Receiver<bool>,
) -> Result<Vec<u8>, AudioError> {
    let mut attempt = 0usize;
    loop {
        if *global_cancel.borrow() || *local_cancel.borrow() {
            return Err(AudioError::Network(format!("{label} cancelled")));
        }
        let send_res = tokio::select! {
            res = http.get(url).send() => res,
            _ = wait_any_cancel(global_cancel, local_cancel) => {
                return Err(AudioError::Network(format!("{label} cancelled")));
            }
        };
        let err = match send_res {
            Ok(mut resp) => {
                let status = resp.status();
                if !status.is_success() {
                    let msg = format!("{label} returned HTTP {status}");
                    if !is_retryable_status(status) {
                        return Err(AudioError::Network(msg));
                    }
                    AudioError::Network(msg)
                } else if resp
                    .content_length()
                    .is_some_and(|len| len > max_bytes as u64)
                {
                    return Err(AudioError::Network(format!(
                        "{label} exceeded size limit ({max_bytes} bytes)"
                    )));
                } else {
                    let mut out = Vec::new();
                    let read_err = loop {
                        let next_chunk = tokio::select! {
                            res = resp.chunk() => res,
                            _ = wait_any_cancel(global_cancel, local_cancel) => {
                                return Err(AudioError::Network(format!("{label} cancelled")));
                            }
                        };
                        match next_chunk {
                            Ok(Some(chunk)) => {
                                if out.len().saturating_add(chunk.len()) > max_bytes {
                                    return Err(AudioError::Network(format!(
                                        "{label} exceeded size limit ({max_bytes} bytes)"
                                    )));
                                }
                                out.extend_from_slice(&chunk);
                            }
                            Ok(None) => return Ok(out),
                            Err(e) => break AudioError::Network(crate::redact_reqwest_error(&e)),
                        }
                    };
                    read_err
                }
            }
            Err(e) => AudioError::Network(crate::redact_reqwest_error(&e)),
        };

        if attempt >= HTTP_RETRY_BACKOFFS.len() {
            return Err(err);
        }
        let delay = HTTP_RETRY_BACKOFFS[attempt];
        attempt += 1;
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = wait_any_cancel(global_cancel, local_cancel) => {
                return Err(AudioError::Network(format!("{label} cancelled")));
            }
        }
    }
}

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
            ContainerKind::MpegTs | ContainerKind::Mp3 | ContainerKind::Unknown => "mp3",
            ContainerKind::AdtsAac => "aac",
            ContainerKind::Ogg => "ogg",
        }
    }
}

#[derive(Debug, Clone)]
pub struct HlsSegmentPlan {
    pub url: String,
    pub start_secs: f64,
    pub duration_secs: f32,
    pub media_sequence: u64,
    pub init_map_url: Option<Arc<str>>,
    pub key_uri: Option<Arc<str>>,
    pub key_iv: Option<[u8; 16]>,
}

#[derive(Debug, Clone)]
pub struct HlsPlan {
    pub init_map_url: Option<String>,
    pub segments: Vec<HlsSegmentPlan>,
    pub is_encrypted_aes128: bool,
    pub total_duration_secs: f64,
}

impl HlsPlan {
    /// Locate the segment index and fractional offset within that segment for `target_secs`.
    pub fn seek_target(&self, target_secs: f64) -> (usize, f64) {
        if self.segments.is_empty() || !target_secs.is_finite() || target_secs <= 0.0 {
            return (0, 0.0);
        }
        let max_dur = if self.total_duration_secs.is_finite() {
            self.total_duration_secs.max(0.0)
        } else {
            0.0
        };
        let clamped = target_secs.min(max_dur);
        for (idx, seg) in self.segments.iter().enumerate() {
            let end = seg.start_secs + seg.duration_secs as f64;
            if clamped < end || idx + 1 == self.segments.len() {
                return (idx, (clamped - seg.start_secs).max(0.0));
            }
        }
        (0, 0.0)
    }
}

pub fn sniff_container(bytes: &[u8]) -> ContainerKind {
    if bytes.len() >= 8
        && (&bytes[4..8] == b"ftyp"
            || &bytes[4..8] == b"moof"
            || &bytes[4..8] == b"styp"
            || &bytes[4..8] == b"moov")
    {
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

pub async fn fetch_and_parse_hls(http: &Client, manifest_url: &str) -> Result<HlsPlan, AudioError> {
    let (_tx, mut cancel) = watch::channel(false);
    fetch_and_parse_hls_cancellable(http, manifest_url, &mut cancel).await
}

pub async fn fetch_and_parse_hls_cancellable(
    http: &Client,
    manifest_url: &str,
    cancel: &mut watch::Receiver<bool>,
) -> Result<HlsPlan, AudioError> {
    let (_local_tx, mut local_cancel) = watch::channel(false);
    let mut current_url = manifest_url.to_string();
    for _depth in 0..3 {
        let body = fetch_bytes_with_retry(
            http,
            &current_url,
            "HLS manifest",
            MAX_HLS_MANIFEST_BYTES,
            cancel,
            &mut local_cancel,
        )
        .await?;
        let base = Url::parse(&current_url).map_err(|e| AudioError::Hls(e.to_string()))?;
        let parsed = m3u8_rs::parse_playlist_res(&body)
            .map_err(|e| AudioError::Hls(format!("failed to parse m3u8: {e:?}")))?;

        match parsed {
            Playlist::MasterPlaylist(master) => {
                let best = master
                    .variants
                    .iter()
                    .max_by_key(|v| v.bandwidth)
                    .ok_or_else(|| AudioError::Hls("empty HLS master playlist".to_string()))?;
                current_url = base
                    .join(&best.uri)
                    .map_err(|e| AudioError::Hls(e.to_string()))?
                    .to_string();
            }
            Playlist::MediaPlaylist(media) => {
                let mut active_init_map_url: Option<Arc<str>> = None;
                let mut active_key_uri: Option<Arc<str>> = None;
                let mut active_key_iv: Option<[u8; 16]> = None;
                let mut is_encrypted_aes128 = false;
                let mut segments = Vec::with_capacity(media.segments.len());
                let mut cursor_secs = 0.0_f64;

                for (idx, seg) in media.segments.iter().enumerate() {
                    if let Some(map) = &seg.map {
                        active_init_map_url = Some(Arc::<str>::from(
                            base.join(&map.uri)
                                .map_err(|e| AudioError::Hls(e.to_string()))?
                                .as_str(),
                        ));
                    }
                    if let Some(key) = &seg.key {
                        match &key.method {
                            KeyMethod::None => {
                                active_key_uri = None;
                                active_key_iv = None;
                            }
                            KeyMethod::AES128 => {
                                is_encrypted_aes128 = true;
                                let uri = key
                                    .uri
                                    .as_deref()
                                    .filter(|u| !u.trim().is_empty())
                                    .ok_or_else(|| {
                                        AudioError::Hls("AES-128 HLS key missing URI".to_string())
                                    })?;
                                active_key_uri = Some(Arc::<str>::from(
                                    base.join(uri)
                                        .map_err(|e| AudioError::Hls(e.to_string()))?
                                        .as_str(),
                                ));
                                active_key_iv = match &key.iv {
                                    Some(iv_str) => Some(parse_hls_iv(iv_str)?),
                                    None => None,
                                };
                            }
                            other => {
                                return Err(AudioError::Hls(format!(
                                    "unsupported HLS key method: {other:?}"
                                )));
                            }
                        }
                    }
                    let seg_url = base
                        .join(&seg.uri)
                        .map_err(|e| AudioError::Hls(e.to_string()))?
                        .to_string();
                    segments.push(HlsSegmentPlan {
                        url: seg_url,
                        start_secs: cursor_secs,
                        duration_secs: seg.duration,
                        media_sequence: media.media_sequence + idx as u64,
                        init_map_url: active_init_map_url.clone(),
                        key_uri: active_key_uri.clone(),
                        key_iv: active_key_iv,
                    });
                    cursor_secs += seg.duration as f64;
                }

                let init_map_url = segments
                    .first()
                    .and_then(|s| s.init_map_url.as_deref().map(str::to_string));
                return Ok(HlsPlan {
                    init_map_url,
                    segments,
                    is_encrypted_aes128,
                    total_duration_secs: cursor_secs,
                });
            }
        }
    }
    Err(AudioError::Hls(
        "exceeded master playlist redirect depth".to_string(),
    ))
}

pub fn parse_hls_iv(raw: &str) -> Result<[u8; 16], AudioError> {
    let trimmed = raw.trim();
    let hex_part = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    let bytes = if hex_part.len() % 2 == 1 {
        let mut padded = String::with_capacity(hex_part.len() + 1);
        padded.push('0');
        padded.push_str(hex_part);
        hex::decode(&padded)
    } else {
        hex::decode(hex_part)
    }
    .map_err(|e| AudioError::Hls(format!("invalid IV: {e}")))?;
    if bytes.len() > 16 {
        return Err(AudioError::Hls(format!("IV too long: {} bytes", bytes.len())));
    }
    let mut iv = [0u8; 16];
    iv[16 - bytes.len()..].copy_from_slice(&bytes);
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
) -> Result<Vec<u8>, AudioError> {
    let mut buf = ciphertext.to_vec();
    let plain_len = Aes128CbcDec::new(key.into(), iv.into())
        .decrypt_padded_mut::<Pkcs7>(&mut buf)
        .map_err(|_| AudioError::Hls("AES-128-CBC PKCS7 decryption failed".to_string()))?
        .len();
    buf.truncate(plain_len);
    Ok(buf)
}

pub async fn fetch_segment_bytes(
    http: &Client,
    seg: &HlsSegmentPlan,
    key_cache: &mut HashMap<String, [u8; 16]>,
) -> Result<Vec<u8>, AudioError> {
    let (_tx1, mut global_cancel) = watch::channel(false);
    let (_tx2, mut local_cancel) = watch::channel(false);
    fetch_segment_bytes_cancellable(http, seg, key_cache, &mut global_cancel, &mut local_cancel)
        .await
}

pub async fn fetch_segment_bytes_cancellable(
    http: &Client,
    seg: &HlsSegmentPlan,
    key_cache: &mut HashMap<String, [u8; 16]>,
    global_cancel: &mut watch::Receiver<bool>,
    local_cancel: &mut watch::Receiver<bool>,
) -> Result<Vec<u8>, AudioError> {
    let raw = fetch_bytes_with_retry(
        http,
        &seg.url,
        "HLS segment",
        MAX_HLS_SEGMENT_BYTES,
        global_cancel,
        local_cancel,
    )
    .await?;
    if let Some(key_uri) = &seg.key_uri {
        let key = if let Some(cached) = key_cache.get(key_uri.as_ref()) {
            *cached
        } else {
            let k_bytes = fetch_bytes_with_retry(
                http,
                key_uri,
                "HLS key",
                MAX_HLS_KEY_BYTES,
                global_cancel,
                local_cancel,
            )
            .await?;
            if k_bytes.len() != 16 {
                return Err(AudioError::Hls(format!(
                    "expected 16-byte AES-128 key, got {}",
                    k_bytes.len()
                )));
            }
            let mut key_arr = [0u8; 16];
            key_arr.copy_from_slice(&k_bytes);
            if key_cache.len() >= MAX_HLS_KEY_CACHE_ENTRIES {
                key_cache.clear();
            }
            key_cache.insert(key_uri.to_string(), key_arr);
            key_arr
        };
        let iv = seg.key_iv.unwrap_or_else(|| sequence_iv(seg.media_sequence));
        decrypt_aes128_cbc(&raw, &key, &iv)
    } else {
        Ok(raw)
    }
}

pub struct ChannelMediaSource {
    rx: Mutex<Receiver<Result<Vec<u8>, AudioError>>>,
    stop_flag: Arc<AtomicBool>,
    seek_seq: Arc<AtomicU64>,
    expected_seek_seq: u64,
    current: Vec<u8>,
    pos: usize,
    eof: bool,
}

impl ChannelMediaSource {
    pub fn from_prefix_and_receiver(
        prefix: Vec<u8>,
        rx: Receiver<Result<Vec<u8>, AudioError>>,
        stop_flag: Arc<AtomicBool>,
    ) -> Self {
        Self::from_prefix_and_receiver_with_seek_seq(
            prefix,
            rx,
            stop_flag,
            Arc::new(AtomicU64::new(0)),
            0,
        )
    }

    pub fn from_prefix_and_receiver_with_seek_seq(
        prefix: Vec<u8>,
        rx: Receiver<Result<Vec<u8>, AudioError>>,
        stop_flag: Arc<AtomicBool>,
        seek_seq: Arc<AtomicU64>,
        expected_seek_seq: u64,
    ) -> Self {
        Self {
            rx: Mutex::new(rx),
            stop_flag,
            seek_seq,
            expected_seek_seq,
            current: prefix,
            pos: 0,
            eof: false,
        }
    }

    #[inline]
    fn should_abort(&self) -> bool {
        self.stop_flag.load(Ordering::Acquire)
            || self.seek_seq.load(Ordering::Acquire) != self.expected_seek_seq
    }
}

impl Read for ChannelMediaSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.eof {
            return Ok(0);
        }
        if self.should_abort() {
            self.eof = true;
            return Ok(0);
        }
        while self.pos >= self.current.len() {
            if self.should_abort() {
                self.eof = true;
                return Ok(0);
            }
            let recv_res = self
                .rx
                .lock()
                .map_err(|_| io::Error::other("channel mutex poisoned"))?
                .recv_timeout(CHANNEL_RECV_TIMEOUT);
            match recv_res {
                Ok(Ok(chunk)) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    self.current = chunk;
                    self.pos = 0;
                }
                Ok(Err(err)) => {
                    self.eof = true;
                    return Err(io::Error::other(crate::redact_error_string(
                        &err.to_string(),
                    )));
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    self.eof = true;
                    return Ok(0);
                }
            }
        }
        let available = &self.current[self.pos..];
        let n = available.len().min(buf.len());
        buf[..n].copy_from_slice(&available[..n]);
        self.pos += n;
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
