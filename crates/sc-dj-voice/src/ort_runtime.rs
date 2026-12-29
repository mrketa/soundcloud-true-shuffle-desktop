use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static TMP_NONCE: AtomicU64 = AtomicU64::new(1);

struct TempFileGuard {
    path: PathBuf,
    keep: bool,
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

use anyhow::{Context, Result, bail};
use clap::Parser;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::Tensor;
use sc_model::{DjVoiceId, DjVoiceModel};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::dsp::{encode_i16_b64, prepare_dj_voice_samples};
use crate::g2p::VoicePhonemizer;
use crate::npz::{VoiceMatrix, parse_voices_npz};

const KOKORO_BASE: &str = "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231";
const KOKORO_LEGACY_BASE: &str =
    "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/main";
const LITE_TOK_URL: &str = "https://huggingface.co/onnx-community/kitten-tts-nano-0.1-ONNX/resolve/2aa48850b3c619a1214a1013ebce9e181548c358/tokenizer.json";
const LITE_TOK_LEGACY_URL: &str =
    "https://huggingface.co/onnx-community/kitten-tts-nano-0.1-ONNX/resolve/main/tokenizer.json";
const LITE_VOICES_URL: &str = "https://huggingface.co/KittenML/kitten-tts-nano-0.8-int8/resolve/84781d74e29ee25217551556398b42f80593a813/voices.npz";
const LITE_VOICES_LEGACY_URL: &str =
    "https://huggingface.co/KittenML/kitten-tts-nano-0.8-int8/resolve/main/voices.npz";
const LITE_MODEL_URL: &str = "https://huggingface.co/KittenML/kitten-tts-nano-0.8-int8/resolve/84781d74e29ee25217551556398b42f80593a813/kitten_tts_nano_v0_8.onnx";
const LITE_MODEL_LEGACY_URL: &str = "https://huggingface.co/KittenML/kitten-tts-nano-0.8-int8/resolve/main/kitten_tts_nano_v0_8.onnx";

const MAX_UTTERANCE_CACHE: usize = 16;

#[derive(Parser, Debug)]
#[command(
    name = "sc-dj-voice",
    about = "Opt-in local neural AI DJ voice sidecar for SoundCloud True Shuffle Desktop"
)]
struct Args {
    #[arg(long)]
    cache_dir: PathBuf,

    #[arg(long, default_value = "studio-hd")]
    model: String,
}

#[derive(Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum VoiceCmd {
    Synthesize {
        id: u64,
        text: String,
        voice: String,
        #[serde(default = "default_speed")]
        speed: f32,
    },
    Quit,
}

fn default_speed() -> f32 {
    1.0
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum VoiceEvent<'a> {
    Status {
        status: &'a str,
        progress: u8,
        detail: &'a str,
    },
    Audio {
        id: u64,
        sample_rate: u32,
        pcm_i16_b64: &'a str,
        duration_secs: f32,
    },
    Error {
        id: u64,
        message: &'a str,
    },
}

fn emit(ev: &VoiceEvent<'_>) {
    if let Ok(json) = serde_json::to_string(ev) {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{json}");
        let _ = out.flush();
    }
}

fn parse_model(raw: &str) -> DjVoiceModel {
    match raw.trim().to_ascii_lowercase().as_str() {
        "fast-lite" | "lite" => DjVoiceModel::FastLite,
        _ => DjVoiceModel::StudioHd,
    }
}

fn parse_tokenizer_vocab(tok_bytes: &[u8]) -> Result<HashMap<char, i64>> {
    let val: Value = serde_json::from_slice(tok_bytes).context("invalid tokenizer.json")?;
    let obj = val
        .get("model")
        .and_then(|m| m.get("vocab"))
        .and_then(|v| v.as_object())
        .context("tokenizer.json missing model.vocab")?;
    let mut vocab = HashMap::with_capacity(obj.len());
    for (k, v) in obj {
        let mut chars = k.chars();
        if let (Some(ch), None, Some(id)) = (chars.next(), chars.next(), v.as_i64()) {
            vocab.insert(ch, id);
        }
    }
    if vocab.is_empty() {
        bail!("tokenizer vocabulary is empty");
    }
    Ok(vocab)
}

async fn ensure_file_downloaded(
    http: &reqwest::Client,
    dest: &Path,
    primary_url: &str,
    fallback_url: &str,
    label: &str,
    expected_bytes: u64,
) -> Result<()> {
    if dest.exists()
        && dest
            .metadata()
            .map(|m| m.len() > 256)
            .unwrap_or(false)
    {
        return Ok(());
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create dir {}", parent.display()))?;
    }

    let mut last_err = None;
    for url in [primary_url, fallback_url] {
        match download_once(http, dest, url, label, expected_bytes).await {
            Ok(()) => return Ok(()),
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("download failed for {label}")))
}

async fn download_once(
    http: &reqwest::Client,
    dest: &Path,
    url: &str,
    label: &str,
    expected_bytes: u64,
) -> Result<()> {
    emit(&VoiceEvent::Status {
        status: "downloading",
        progress: 0,
        detail: &format!("Downloading {label}..."),
    });

    let mut resp = http
        .get(url)
        .send()
        .await
        .with_context(|| format!("request failed for {url}"))?;
    if !resp.status().is_success() {
        bail!("HTTP {} downloading {label}", resp.status());
    }
    let expected_content_length = resp.content_length();
    let total = expected_content_length.unwrap_or(expected_bytes).max(1);
    let nonce = TMP_NONCE.fetch_add(1, Ordering::Relaxed);
    let file_name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("asset");
    let tmp_path = dest.with_file_name(format!("{file_name}.{}.{nonce}.part", std::process::id()));
    let mut tmp_guard = TempFileGuard {
        path: tmp_path.clone(),
        keep: false,
    };
    let raw_file = std::fs::File::create(&tmp_path)
        .with_context(|| format!("failed to create {}", tmp_path.display()))?;
    let mut file = BufWriter::new(raw_file);

    let mut loaded: u64 = 0;
    let mut last_emit = Instant::now() - Duration::from_secs(1);
    let mut last_pct: u8 = 255;

    while let Some(chunk) = resp.chunk().await.context("stream read error")? {
        file.write_all(&chunk).context("disk write error")?;
        loaded += chunk.len() as u64;
        let pct = ((loaded.saturating_mul(100)) / total).min(99) as u8;
        if pct != last_pct && last_emit.elapsed() >= Duration::from_millis(120) {
            last_pct = pct;
            last_emit = Instant::now();
            emit(&VoiceEvent::Status {
                status: "downloading",
                progress: pct,
                detail: &format!("Downloading {label}..."),
            });
        }
    }
    file.flush().context("flush error")?;
    drop(file);

    if let Some(expected) = expected_content_length
        && loaded != expected
    {
        bail!(
            "incomplete download for {label}: received {loaded} bytes, expected {expected}"
        );
    }
    if loaded < 128 {
        bail!("downloaded file for {label} is unexpectedly tiny ({loaded} bytes)");
    }
    // Swap safely without deleting `dest` before the replacement is moved into place.
    let backup_path = if dest.exists() {
        let bak = dest.with_file_name(format!("{file_name}.{}.{nonce}.bak", std::process::id()));
        std::fs::rename(dest, &bak)
            .with_context(|| format!("failed to stage existing {}", dest.display()))?;
        Some(bak)
    } else {
        None
    };
    if let Err(err) = std::fs::rename(&tmp_path, dest) {
        if let Some(bak) = backup_path {
            let _ = std::fs::rename(&bak, dest);
        }
        return Err(err).with_context(|| format!("failed to finalize {}", dest.display()));
    }
    tmp_guard.keep = true;
    if let Some(bak) = backup_path {
        let _ = std::fs::remove_file(&bak);
    }
    emit(&VoiceEvent::Status {
        status: "downloading",
        progress: 100,
        detail: &format!("Downloaded {label}"),
    });
    Ok(())
}

struct CachedClip {
    key: String,
    sample_rate: u32,
    pcm_i16_b64: String,
    duration_secs: f32,
}

enum LoadedBackend {
    Kokoro {
        model_dir: PathBuf,
        voices: HashMap<String, Vec<f32>>,
    },
    Lite {
        voices: HashMap<String, VoiceMatrix>,
    },
}

struct VoiceEngine {
    model: DjVoiceModel,
    http: reqwest::Client,
    rt: tokio::runtime::Runtime,
    phonemizer: VoicePhonemizer,
    vocab: HashMap<char, i64>,
    session: Session,
    backend: LoadedBackend,
    cache: VecDeque<CachedClip>,
}

impl VoiceEngine {
    fn boot(cache_dir: &Path, model: DjVoiceModel) -> Result<Self> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .context("failed to build async runtime")?;
        let http = reqwest::Client::builder()
            .user_agent("SoundCloudTrueShuffleDesktop/0.1")
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(60))
            .build()
            .context("failed to build HTTP client")?;

        let (model_path, vocab, backend) = match model {
            DjVoiceModel::StudioHd => {
                let dir = cache_dir.join("kokoro-v1.0");
                let tok_path = dir.join("tokenizer.json");
                let mdl_path = dir.join("model_quantized.onnx");
                let default_voice_path = dir.join("voices").join("am_michael.bin");
                rt.block_on(async {
                    ensure_file_downloaded(
                        &http,
                        &tok_path,
                        &format!("{KOKORO_BASE}/tokenizer.json"),
                        &format!("{KOKORO_LEGACY_BASE}/tokenizer.json"),
                        "Kokoro tokenizer",
                        4_400,
                    )
                    .await?;
                    ensure_file_downloaded(
                        &http,
                        &default_voice_path,
                        &format!("{KOKORO_BASE}/voices/am_michael.bin"),
                        &format!("{KOKORO_LEGACY_BASE}/voices/am_michael.bin"),
                        "Xavier voice",
                        522_240,
                    )
                    .await?;
                    ensure_file_downloaded(
                        &http,
                        &mdl_path,
                        &format!("{KOKORO_BASE}/onnx/model_quantized.onnx"),
                        &format!("{KOKORO_LEGACY_BASE}/onnx/model_quantized.onnx"),
                        "Kokoro 82M Studio HD (~88 MB)",
                        92_361_116,
                    )
                    .await
                })?;
                let vocab = load_tokenizer_vocab(&tok_path)?;
                let mut voices = HashMap::new();
                voices.insert("am_michael".to_string(), load_kokoro_voice_bin(&default_voice_path)?);
                (
                    mdl_path,
                    vocab,
                    LoadedBackend::Kokoro {
                        model_dir: dir,
                        voices,
                    },
                )
            }
            DjVoiceModel::FastLite => {
                let dir = cache_dir.join("kitten-nano");
                let tok_path = dir.join("tokenizer.json");
                let voices_path = dir.join("voices.npz");
                let mdl_path = dir.join("kitten_tts_nano_v0_8.onnx");
                rt.block_on(async {
                    ensure_file_downloaded(
                        &http,
                        &tok_path,
                        LITE_TOK_URL,
                        LITE_TOK_LEGACY_URL,
                        "Fast Lite tokenizer",
                        4_200,
                    )
                    .await?;
                    ensure_file_downloaded(
                        &http,
                        &voices_path,
                        LITE_VOICES_URL,
                        LITE_VOICES_LEGACY_URL,
                        "Fast Lite voices",
                        3_278_902,
                    )
                    .await?;
                    ensure_file_downloaded(
                        &http,
                        &mdl_path,
                        LITE_MODEL_URL,
                        LITE_MODEL_LEGACY_URL,
                        "KittenTTS Nano Fast Lite (~26 MB)",
                        24_369_971,
                    )
                    .await
                })?;
                let vocab = load_tokenizer_vocab(&tok_path)?;
                let voices = load_voices_npz(&voices_path)?;
                (mdl_path, vocab, LoadedBackend::Lite { voices })
            }
        };

        emit(&VoiceEvent::Status {
            status: "loading",
            progress: 100,
            detail: &format!("Loading {}...", model.label()),
        });

        let env = ort::init()
            .with_name("sc-dj-voice")
            .build()
            .context("failed to initialize ONNX Runtime")?;
        let session = match Session::builder(&env)
            .context("failed to create ONNX SessionBuilder")?
            .with_optimization_level(GraphOptimizationLevel::All)
            .map_err(|e| anyhow::anyhow!("failed to set ONNX optimization level: {e}"))?
            .with_memory_pattern(false)
            .map_err(|e| anyhow::anyhow!("failed to disable ONNX memory pattern: {e}"))?
            .with_execution_providers([ort::ep::CPU::default()
                .with_arena_allocator(false)
                .build()])
            .map_err(|e| anyhow::anyhow!("failed to configure ONNX CPU arena: {e}"))?
            .with_intra_threads(2)
            .map_err(|e| anyhow::anyhow!("failed to set ONNX intra threads: {e}"))?
            .commit_from_file(&model_path)
        {
            Ok(s) => s,
            Err(err) => {
                let _ = std::fs::remove_file(&model_path);
                return Err(err)
                    .with_context(|| format!("failed to load ONNX model {}", model_path.display()));
            }
        };

        emit(&VoiceEvent::Status {
            status: "ready",
            progress: 100,
            detail: &format!("{} ready on device", model.subtitle()),
        });

        Ok(Self {
            model,
            http,
            rt,
            phonemizer: VoicePhonemizer::new(),
            vocab,
            session,
            backend,
            cache: VecDeque::with_capacity(MAX_UTTERANCE_CACHE),
        })
    }

    fn synthesize(&mut self, text: &str, voice_id_str: &str, user_speed: f32) -> Result<(u32, String, f32)> {
        let cleaned_raw = text.trim();
        if cleaned_raw.is_empty() {
            bail!("empty speech text");
        }
        let cleaned: String = cleaned_raw.chars().take(1_000).collect();
        let cleaned = cleaned.as_str();
        let voice = DjVoiceId::from_id(voice_id_str);
        let speed_mul = if user_speed.is_finite() {
            user_speed.clamp(0.85, 1.25)
        } else {
            1.0
        };
        let cache_key = format!("{}|{}|{speed_mul:.2}|{cleaned}", self.model.cli_arg(), voice.id());
        if let Some(hit) = self.cache.iter().find(|c| c.key == cache_key) {
            return Ok((hit.sample_rate, hit.pcm_i16_b64.clone(), hit.duration_secs));
        }

        let is_lite = matches!(self.backend, LoadedBackend::Lite { .. });
        let mut combined_raw = Vec::new();
        let chunks = split_text_chunks(cleaned, 360);

        // Ensure Kokoro voice is loaded once before chunk loop.
        if let LoadedBackend::Kokoro { model_dir, voices } = &mut self.backend {
            let v_key = voice.id();
            if !voices.contains_key(v_key) {
                let v_path = model_dir.join("voices").join(format!("{v_key}.bin"));
                self.rt.block_on(ensure_file_downloaded(
                    &self.http,
                    &v_path,
                    &format!("{KOKORO_BASE}/voices/{v_key}.bin"),
                    &format!("{KOKORO_LEGACY_BASE}/voices/{v_key}.bin"),
                    &format!("{} voice", voice.host_name()),
                    522_240,
                ))?;
                voices.insert(v_key.to_string(), load_kokoro_voice_bin(&v_path)?);
                emit(&VoiceEvent::Status {
                    status: "ready",
                    progress: 100,
                    detail: &format!("{} ready on device", self.model.subtitle()),
                });
            }
        }

        let token_batches = match &self.backend {
            LoadedBackend::Kokoro { voices, .. } => {
                let v_key = voice.id();
                let v_f32 = voices
                    .get(v_key)
                    .context("missing Kokoro voice embedding")?;
                let max_row = (v_f32.len() / 256).saturating_sub(1);
                let mut batches = Vec::new();
                for chunk in &chunks {
                    let ipa = self.phonemizer.phonemize_for_kokoro(chunk, voice.is_british());
                    let all_tokens: Vec<i64> = ipa
                        .chars()
                        .filter_map(|ch| self.vocab.get(&ch).copied())
                        .collect();
                    for sub in all_tokens.chunks(510) {
                        if sub.is_empty() {
                            continue;
                        }
                        let ref_idx = sub.len().min(max_row);
                        let style = v_f32[ref_idx * 256..(ref_idx + 1) * 256].to_vec();
                        let mut ids = Vec::with_capacity(sub.len() + 2);
                        ids.push(0);
                        ids.extend_from_slice(sub);
                        ids.push(0);
                        batches.push((ids, style, 256usize, voice.kokoro_speed_prior() * speed_mul));
                    }
                }
                batches
            }
            LoadedBackend::Lite { voices } => {
                let v_entry = voices
                    .get(voice.lite_voice_key())
                    .or_else(|| voices.values().next())
                    .context("no Fast Lite voice available")?;
                let cols = v_entry.cols;
                let mut batches = Vec::new();
                for chunk in &chunks {
                    let clause = if chunk.ends_with('.') || chunk.ends_with('!') || chunk.ends_with('?') {
                        let trimmed = chunk.trim_end_matches(['.', '!', '?']);
                        format!("{trimmed},")
                    } else if chunk.ends_with(',') || chunk.ends_with(';') || chunk.ends_with(':') {
                        chunk.to_string()
                    } else {
                        format!("{chunk},")
                    };
                    let ipa = self.phonemizer.phonemize_for_lite(&clause, voice.is_british());
                    let all_tokens: Vec<i64> = ipa
                        .chars()
                        .filter_map(|ch| self.vocab.get(&ch).copied())
                        .collect();
                    let char_count = clause.chars().count();
                    for sub in all_tokens.chunks(510) {
                        if sub.is_empty() {
                            continue;
                        }
                        let ref_idx = char_count.min(v_entry.rows.saturating_sub(1));
                        let style = v_entry.data[ref_idx * cols..(ref_idx + 1) * cols].to_vec();
                        let mut ids = Vec::with_capacity(sub.len() + 2);
                        ids.push(0);
                        ids.extend_from_slice(sub);
                        ids.push(0);
                        batches.push((ids, style, cols, voice.lite_speed_prior() * speed_mul));
                    }
                }
                batches
            }
        };

        if token_batches.is_empty() {
            bail!("empty phonetic token sequence");
        }

        let batch_count = token_batches.len();
        for (idx, (input_ids, style_vec, style_cols, effective_speed)) in
            token_batches.into_iter().enumerate()
        {
            let id_len = input_ids.len();
            let t_ids = Tensor::from_array(([1usize, id_len], input_ids))
                .context("failed to build input_ids tensor")?;
            let t_style = Tensor::from_array(([1usize, style_cols], style_vec))
                .context("failed to build style tensor")?;
            let t_speed = Tensor::from_array(([1usize], vec![effective_speed]))
                .context("failed to build speed tensor")?;

            let outputs = self
                .session
                .run(ort::inputs![
                    "input_ids" => t_ids,
                    "style" => t_style,
                    "speed" => t_speed,
                ])
                .context("ONNX inference failed")?;
            let (_name, out_val) = outputs
                .into_iter()
                .next()
                .context("model returned no outputs")?;
            let (_shape, raw) = out_val
                .try_extract_tensor::<f32>()
                .context("failed to extract audio tensor")?;
            if raw.is_empty() {
                continue;
            }
            let slice = if is_lite && raw.len() > 12_000 {
                &raw[..raw.len() - 5_000]
            } else if is_lite && raw.len() > 6_000 {
                &raw[..raw.len() - (raw.len() / 4).min(5_000)]
            } else {
                raw
            };
            combined_raw.extend_from_slice(slice);
            if idx + 1 < batch_count {
                combined_raw.resize(combined_raw.len() + 1_200, 0.0); // 50 ms pause at 24 kHz
            }
        }

        if combined_raw.is_empty() {
            bail!("model returned empty audio");
        }
        let (processed, out_sr) =
            prepare_dj_voice_samples(&combined_raw, 24_000).context("synthesized audio was silent")?;
        let duration_secs = processed.len() as f32 / out_sr as f32;
        let pcm_i16_b64 = encode_i16_b64(&processed);

        if self.cache.len() >= MAX_UTTERANCE_CACHE {
            self.cache.pop_front();
        }
        self.cache.push_back(CachedClip {
            key: cache_key,
            sample_rate: out_sr,
            pcm_i16_b64: pcm_i16_b64.clone(),
            duration_secs,
        });

        Ok((out_sr, pcm_i16_b64, duration_secs))
    }
}

fn split_text_chunks(text: &str, max_chars: usize) -> Vec<String> {
    if text.chars().count() <= max_chars {
        return vec![text.to_string()];
    }
    let mut chunks = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let word_len = word.chars().count();
        let cur_len = current.chars().count();
        if !current.is_empty() && cur_len + 1 + word_len > max_chars {
            chunks.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

fn load_tokenizer_vocab(path: &Path) -> Result<HashMap<char, i64>> {
    let bytes = std::fs::read(path)
        .with_context(|| format!("failed to read tokenizer {}", path.display()))?;
    match parse_tokenizer_vocab(&bytes) {
        Ok(vocab) => Ok(vocab),
        Err(err) => {
            let _ = std::fs::remove_file(path);
            Err(err).with_context(|| format!("invalid tokenizer {}", path.display()))
        }
    }
}

fn load_voices_npz(path: &Path) -> Result<HashMap<String, VoiceMatrix>> {
    let bytes = std::fs::read(path)
        .with_context(|| format!("failed to read voices archive {}", path.display()))?;
    match parse_voices_npz(&bytes) {
        Ok(voices) => Ok(voices),
        Err(err) => {
            let _ = std::fs::remove_file(path);
            Err(err).with_context(|| format!("invalid voices archive {}", path.display()))
        }
    }
}

fn load_kokoro_voice_bin(path: &Path) -> Result<Vec<f32>> {
    let bytes = std::fs::read(path)
        .with_context(|| format!("failed to read voice file {}", path.display()))?;
    if bytes.is_empty() || bytes.len() % (256 * 4) != 0 {
        let _ = std::fs::remove_file(path);
        bail!(
            "voice file {} has invalid size ({} bytes; expected non-zero multiple of {})",
            path.display(),
            bytes.len(),
            256 * 4
        );
    }
    let mut out = Vec::with_capacity(bytes.len() / 4);
    for chunk in bytes.chunks_exact(4) {
        out.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    Ok(out)
}

pub fn run() {
    let args = Args::parse();
    let model = parse_model(&args.model);

    emit(&VoiceEvent::Status {
        status: "starting",
        progress: 0,
        detail: "Initializing AI DJ Voice engine...",
    });

    let mut engine = match VoiceEngine::boot(&args.cache_dir, model) {
        Ok(eng) => eng,
        Err(err) => {
            let msg = format!("{err:#}");
            emit(&VoiceEvent::Error {
                id: 0,
                message: &msg,
            });
            std::process::exit(1);
        }
    };

    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            break;
        };
        let trimmed = line.trim().trim_start_matches('\u{feff}');
        if trimmed.is_empty() {
            continue;
        }
        match serde_json::from_str::<VoiceCmd>(trimmed) {
            Ok(VoiceCmd::Quit) => break,
            Ok(VoiceCmd::Synthesize {
                id,
                text,
                voice,
                speed,
            }) => match engine.synthesize(&text, &voice, speed) {
                Ok((sample_rate, pcm_i16_b64, duration_secs)) => {
                    emit(&VoiceEvent::Audio {
                        id,
                        sample_rate,
                        pcm_i16_b64: &pcm_i16_b64,
                        duration_secs,
                    });
                }
                Err(err) => {
                    let msg = format!("{err:#}");
                    emit(&VoiceEvent::Error { id, message: &msg });
                }
            },
            Err(err) => {
                let msg = format!("invalid command: {err}");
                emit(&VoiceEvent::Error {
                    id: 0,
                    message: &msg,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    fn temp_test_dir(tag: &str) -> PathBuf {
        let n = TMP_NONCE.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "sc-dj-voice-test-{tag}-{}-{n}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn corrupt_cached_assets_are_deleted_on_parse_failure() {
        let dir = temp_test_dir("corrupt");
        let tok = dir.join("tokenizer.json");
        let npz = dir.join("voices.npz");
        let bin = dir.join("am_michael.bin");
        std::fs::write(&tok, b"{not valid json").unwrap();
        std::fs::write(&npz, b"not a zip archive at all").unwrap();
        std::fs::write(&bin, vec![0u8; 300]).unwrap();

        assert!(load_tokenizer_vocab(&tok).is_err());
        assert!(!tok.exists(), "corrupt tokenizer.json must be deleted");

        assert!(load_voices_npz(&npz).is_err());
        assert!(!npz.exists(), "corrupt voices.npz must be deleted");

        assert!(load_kokoro_voice_bin(&bin).is_err());
        assert!(!bin.exists(), "corrupt voice bin must be deleted");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_once_rejects_truncated_content_length_body() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let dir = temp_test_dir("truncated");
        let dest = dir.join("asset.bin");
        let res = rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let srv = tokio::spawn(async move {
                if let Ok((mut sock, _)) = listener.accept().await {
                    let hdr = "HTTP/1.1 200 OK\r\nContent-Length: 1024\r\nConnection: close\r\n\r\n";
                    let _ = sock.write_all(hdr.as_bytes()).await;
                    let _ = sock.write_all(&vec![0xABu8; 256]).await;
                    let _ = sock.shutdown().await;
                }
            });
            let http = reqwest::Client::new();
            let r = download_once(
                &http,
                &dest,
                &format!("http://{addr}/asset.bin"),
                "test asset",
                1024,
            )
            .await;
            let _ = srv.await;
            r
        });
        assert!(res.is_err(), "expected truncated download to fail");
        assert!(!dest.exists(), "truncated asset must not be committed");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
