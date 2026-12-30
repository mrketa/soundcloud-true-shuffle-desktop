use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::Tensor;
use sc_model::DjVoiceId;
use serde::Deserialize;
use unicode_normalization::UnicodeNormalization;

use crate::ort_runtime::{emit_ready_status, ensure_file_downloaded};

pub const SUPERTONIC_BASE: &str = "https://huggingface.co/Supertone/supertonic-3/resolve/3cadd1ee6394adea1bd021217a0e650ede09a323";
pub const SUPERTONIC_LEGACY_BASE: &str =
    "https://huggingface.co/Supertone/supertonic-3/resolve/main";
const SUPERTONIC_DENOISE_STEPS: usize = 8;

#[derive(Debug, Clone, Deserialize)]
struct SupertonicConfig {
    ae: AeConfig,
    ttl: TtlConfig,
}

#[derive(Debug, Clone, Deserialize)]
struct AeConfig {
    sample_rate: i32,
    base_chunk_size: i32,
}

#[derive(Debug, Clone, Deserialize)]
struct TtlConfig {
    chunk_compress_factor: i32,
    latent_dim: i32,
}

#[derive(Debug, Deserialize)]
struct VoiceStyleData {
    style_ttl: StyleComponent,
    style_dp: StyleComponent,
}

#[derive(Debug, Deserialize)]
struct StyleComponent {
    data: Vec<Vec<Vec<f32>>>,
    dims: Vec<usize>,
}

#[derive(Debug, Clone)]
struct SupertonicStyle {
    ttl_dims: [usize; 3],
    ttl_data: Vec<f32>,
    dp_dims: [usize; 3],
    dp_data: Vec<f32>,
}

fn flatten_style_component(comp: &StyleComponent, label: &str) -> Result<([usize; 3], Vec<f32>)> {
    if comp.dims.len() != 3 || comp.dims[0] != 1 {
        bail!("invalid {label} dims {:?} (expected [1, rows, cols])", comp.dims);
    }
    let dims = [comp.dims[0], comp.dims[1], comp.dims[2]];
    let expected = dims[0]
        .checked_mul(dims[1])
        .and_then(|v| v.checked_mul(dims[2]))
        .context("style tensor dimension overflow")?;
    let mut flat = Vec::with_capacity(expected);
    for b in &comp.data {
        for row in b {
            for &val in row {
                flat.push(if val.is_finite() { val } else { 0.0 });
            }
        }
    }
    if flat.len() != expected {
        bail!(
            "invalid {label} data length: got {}, expected {expected}",
            flat.len()
        );
    }
    Ok((dims, flat))
}

fn load_voice_style(path: &Path) -> Result<SupertonicStyle> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(err) => {
            return Err(err).with_context(|| format!("failed to read {}", path.display()));
        }
    };
    let parsed: VoiceStyleData = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(err) => {
            let _ = std::fs::remove_file(path);
            return Err(err).with_context(|| format!("invalid Supertonic style {}", path.display()));
        }
    };
    let (ttl_dims, ttl_data) = match flatten_style_component(&parsed.style_ttl, "style_ttl") {
        Ok(v) => v,
        Err(err) => {
            let _ = std::fs::remove_file(path);
            return Err(err);
        }
    };
    let (dp_dims, dp_data) = match flatten_style_component(&parsed.style_dp, "style_dp") {
        Ok(v) => v,
        Err(err) => {
            let _ = std::fs::remove_file(path);
            return Err(err);
        }
    };
    Ok(SupertonicStyle {
        ttl_dims,
        ttl_data,
        dp_dims,
        dp_data,
    })
}

fn blend_styles(components: &[(&SupertonicStyle, f32)]) -> Result<SupertonicStyle> {
    let first = components
        .first()
        .context("cannot blend empty Supertonic style list")?
        .0;
    let mut w_sum = 0.0_f32;
    for &(style, weight) in components {
        if style.ttl_dims != first.ttl_dims || style.dp_dims != first.dp_dims {
            bail!(
                "Supertonic style dimension mismatch: got ttl={:?}/dp={:?}, expected ttl={:?}/dp={:?}",
                style.ttl_dims,
                style.dp_dims,
                first.ttl_dims,
                first.dp_dims
            );
        }
        if weight.is_finite() && weight > 0.0 {
            w_sum += weight;
        }
    }
    if w_sum <= 0.0 || !w_sum.is_finite() {
        bail!("Supertonic style blend weights must sum to a positive value");
    }

    let mut ttl_data = vec![0.0_f32; first.ttl_data.len()];
    let mut dp_data = vec![0.0_f32; first.dp_data.len()];
    for &(style, weight) in components {
        if !weight.is_finite() || weight <= 0.0 {
            continue;
        }
        let scale = weight / w_sum;
        for (dst, &src) in ttl_data.iter_mut().zip(style.ttl_data.iter()) {
            let v = if src.is_finite() { src } else { 0.0 };
            *dst += v * scale;
        }
        for (dst, &src) in dp_data.iter_mut().zip(style.dp_data.iter()) {
            let v = if src.is_finite() { src } else { 0.0 };
            *dst += v * scale;
        }
    }
    for v in ttl_data.iter_mut().chain(dp_data.iter_mut()) {
        if !v.is_finite() {
            *v = 0.0;
        }
    }

    Ok(SupertonicStyle {
        ttl_dims: first.ttl_dims,
        ttl_data,
        dp_dims: first.dp_dims,
        dp_data,
    })
}

fn load_json_or_delete<T: serde::de::DeserializeOwned>(path: &Path, label: &str) -> Result<T> {
    let bytes =
        std::fs::read(path).with_context(|| format!("failed to read {label} {}", path.display()))?;
    match serde_json::from_slice::<T>(&bytes) {
        Ok(v) => Ok(v),
        Err(err) => {
            let _ = std::fs::remove_file(path);
            Err(err).with_context(|| format!("invalid {label} {}", path.display()))
        }
    }
}

fn load_session(env: &Environment, path: &Path, threads: usize) -> Result<Session> {
    match Session::builder(env)
        .context("failed to create ONNX SessionBuilder")?
        .with_optimization_level(GraphOptimizationLevel::All)
        .map_err(|e| anyhow::anyhow!("failed to set ONNX optimization level: {e}"))?
        .with_memory_pattern(false)
        .map_err(|e| anyhow::anyhow!("failed to disable ONNX memory pattern: {e}"))?
        .with_execution_providers([ort::ep::CPU::default()
            .with_arena_allocator(false)
            .build()])
        .map_err(|e| anyhow::anyhow!("failed to configure ONNX CPU arena: {e}"))?
        .with_intra_threads(threads)
        .map_err(|e| anyhow::anyhow!("failed to set ONNX intra threads: {e}"))?
        .commit_from_file(path)
    {
        Ok(s) => Ok(s),
        Err(err) => {
            let _ = std::fs::remove_file(path);
            Err(err).with_context(|| format!("failed to load ONNX model {}", path.display()))
        }
    }
}

fn is_emoji_char(c: char) -> bool {
    let cp = c as u32;
    matches!(
        cp,
        0x1F600..=0x1F64F
            | 0x1F300..=0x1F5FF
            | 0x1F680..=0x1F6FF
            | 0x1F700..=0x1F77F
            | 0x1F780..=0x1F7FF
            | 0x1F800..=0x1F8FF
            | 0x1F900..=0x1F9FF
            | 0x1FA00..=0x1FAFF
            | 0x2600..=0x26FF
            | 0x2700..=0x27BF
            | 0x1F1E6..=0x1F1FF
    )
}

pub fn preprocess_text(text: &str, lang: &str) -> String {
    let mut s = String::with_capacity(text.len() + 16);
    for ch in text.nfkd() {
        if is_emoji_char(ch) {
            continue;
        }
        match ch {
            '–' | '‑' | '—' => s.push('-'),
            '_' | '[' | ']' | '|' | '/' | '#' | '→' | '←' => s.push(' '),
            '\u{201C}' | '\u{201D}' => s.push('"'),
            '\u{2018}' | '\u{2019}' | '´' | '`' => s.push('\''),
            '♥' | '☆' | '♡' | '©' | '\\' => {}
            '@' => s.push_str(" at "),
            other => s.push(other),
        }
    }
    s = s
        .replace("e.g.,", "for example, ")
        .replace("i.e.,", "that is, ");

    // Collapse runs of whitespace.
    let mut collapsed = String::with_capacity(s.len());
    let mut prev_ws = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                collapsed.push(' ');
                prev_ws = true;
            }
        } else {
            if matches!(ch, ',' | '.' | '!' | '?' | ';' | ':' | '\'') && collapsed.ends_with(' ') {
                collapsed.pop();
            }
            collapsed.push(ch);
            prev_ws = false;
        }
    }
    let mut out = collapsed.trim().to_string();
    while out.contains("\"\"") {
        out = out.replace("\"\"", "\"");
    }
    while out.contains("''") {
        out = out.replace("''", "'");
    }
    while out.contains("``") {
        out = out.replace("``", "`");
    }
    let out = out.trim();
    if out.is_empty() {
        return format!("<{lang}></{lang}>");
    }
    let ends_with_punct = out.ends_with([
        '.', '!', '?', ';', ':', ',', '\'', '"', '\u{201C}', '\u{201D}', '\u{2018}', '\u{2019}',
        ')', ']', '}', '…', '。', '」', '』', '】', '〉', '》', '›', '»',
    ]);
    if ends_with_punct {
        format!("<{lang}>{out}</{lang}>")
    } else {
        format!("<{lang}>{out}.</{lang}>")
    }
}

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn next_uniform_open01(state: &mut u64) -> f64 {
    // Map upper 53 bits strictly into (0, 1).
    let bits = splitmix64(state) >> 11;
    ((bits as f64) + 0.5) / ((1u64 << 53) as f64)
}

fn next_normal_f32(state: &mut u64) -> f32 {
    let u1 = next_uniform_open01(state).max(1e-12);
    let u2 = next_uniform_open01(state);
    ((-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()) as f32
}

pub struct SupertonicBackend {
    model_dir: PathBuf,
    cfg: SupertonicConfig,
    indexer: Vec<i64>,
    dp_session: Session,
    text_enc_session: Session,
    vector_est_session: Session,
    vocoder_session: Session,
    styles: HashMap<String, SupertonicStyle>,
    rng_state: u64,
}

impl SupertonicBackend {
    pub fn boot(
        cache_dir: &Path,
        http: &reqwest::Client,
        rt: &tokio::runtime::Runtime,
        env: &Environment,
    ) -> Result<Self> {
        let dir = cache_dir.join("supertonic-3");
        let tts_json = dir.join("onnx").join("tts.json");
        let indexer_json = dir.join("onnx").join("unicode_indexer.json");
        let default_style = dir.join("voice_styles").join("M1.json");
        let dp_path = dir.join("onnx").join("duration_predictor.onnx");
        let te_path = dir.join("onnx").join("text_encoder.onnx");
        let voc_path = dir.join("onnx").join("vocoder.onnx");
        let ve_path = dir.join("onnx").join("vector_estimator.onnx");

        rt.block_on(async {
            ensure_file_downloaded(
                http,
                &tts_json,
                &format!("{SUPERTONIC_BASE}/onnx/tts.json"),
                &format!("{SUPERTONIC_LEGACY_BASE}/onnx/tts.json"),
                "Supertonic 3 config",
                8_253,
            )
            .await?;
            ensure_file_downloaded(
                http,
                &indexer_json,
                &format!("{SUPERTONIC_BASE}/onnx/unicode_indexer.json"),
                &format!("{SUPERTONIC_LEGACY_BASE}/onnx/unicode_indexer.json"),
                "Supertonic 3 tokenizer",
                277_676,
            )
            .await?;
            ensure_file_downloaded(
                http,
                &default_style,
                &format!("{SUPERTONIC_BASE}/voice_styles/M1.json"),
                &format!("{SUPERTONIC_LEGACY_BASE}/voice_styles/M1.json"),
                "Xavier Ultra voice",
                291_748,
            )
            .await?;
            ensure_file_downloaded(
                http,
                &dp_path,
                &format!("{SUPERTONIC_BASE}/onnx/duration_predictor.onnx"),
                &format!("{SUPERTONIC_LEGACY_BASE}/onnx/duration_predictor.onnx"),
                "Supertonic 3 duration predictor (~4 MB)",
                3_700_147,
            )
            .await?;
            ensure_file_downloaded(
                http,
                &te_path,
                &format!("{SUPERTONIC_BASE}/onnx/text_encoder.onnx"),
                &format!("{SUPERTONIC_LEGACY_BASE}/onnx/text_encoder.onnx"),
                "Supertonic 3 text encoder (~35 MB)",
                36_416_150,
            )
            .await?;
            ensure_file_downloaded(
                http,
                &voc_path,
                &format!("{SUPERTONIC_BASE}/onnx/vocoder.onnx"),
                &format!("{SUPERTONIC_LEGACY_BASE}/onnx/vocoder.onnx"),
                "Supertonic 3 44kHz vocoder (~97 MB)",
                101_424_195,
            )
            .await?;
            ensure_file_downloaded(
                http,
                &ve_path,
                &format!("{SUPERTONIC_BASE}/onnx/vector_estimator.onnx"),
                &format!("{SUPERTONIC_LEGACY_BASE}/onnx/vector_estimator.onnx"),
                "Supertonic 3 Ultra Engine (~245 MB)",
                256_534_781,
            )
            .await
        })?;

        let cfg: SupertonicConfig = load_json_or_delete(&tts_json, "Supertonic 3 tts.json")?;
        if cfg.ae.sample_rate <= 0
            || cfg.ae.base_chunk_size <= 0
            || cfg.ttl.chunk_compress_factor <= 0
            || cfg.ttl.latent_dim <= 0
        {
            let _ = std::fs::remove_file(&tts_json);
            bail!("invalid Supertonic 3 tts.json dimensions");
        }
        let indexer: Vec<i64> = load_json_or_delete(&indexer_json, "Supertonic 3 unicode_indexer.json")?;
        if indexer.is_empty() {
            let _ = std::fs::remove_file(&indexer_json);
            bail!("Supertonic 3 unicode_indexer.json is empty");
        }

        let mut styles = HashMap::new();
        styles.insert("M1".to_string(), load_voice_style(&default_style)?);

        let threads = std::thread::available_parallelism()
            .map(|n| n.get().clamp(2, 4))
            .unwrap_or(4);
        let dp_session = load_session(env, &dp_path, threads)?;
        let text_enc_session = load_session(env, &te_path, threads)?;
        let vector_est_session = load_session(env, &ve_path, threads)?;
        let vocoder_session = load_session(env, &voc_path, threads)?;

        let rng_state = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64 ^ (std::process::id() as u64).rotate_left(17))
            .unwrap_or(0xA5A5_5A5A_1234_5678);

        Ok(Self {
            model_dir: dir,
            cfg,
            indexer,
            dp_session,
            text_enc_session,
            vector_est_session,
            vocoder_session,
            styles,
            rng_state,
        })
    }

    fn encode_text(&self, text: &str, lang: &str) -> Result<Vec<i64>> {
        let pre = preprocess_text(text, lang);
        let mut ids = Vec::with_capacity(pre.chars().count());
        for ch in pre.chars() {
            let cp = ch as usize;
            if let Some(&mapped) = self.indexer.get(cp)
                && mapped >= 0
            {
                ids.push(mapped);
            }
        }
        if ids.is_empty() {
            bail!("empty Supertonic token sequence");
        }
        Ok(ids)
    }

    pub fn synthesize_chunks(
        &mut self,
        chunks: &[String],
        voice: DjVoiceId,
        speed_mul: f32,
        http: &reqwest::Client,
        rt: &tokio::runtime::Runtime,
    ) -> Result<(Vec<f32>, u32)> {
        let blend = voice.supertonic_voice_blend();
        let mut downloaded_any = false;
        for &(v_key, _) in blend {
            if !self.styles.contains_key(v_key) {
                let v_path = self.model_dir.join("voice_styles").join(format!("{v_key}.json"));
                rt.block_on(ensure_file_downloaded(
                    http,
                    &v_path,
                    &format!("{SUPERTONIC_BASE}/voice_styles/{v_key}.json"),
                    &format!("{SUPERTONIC_LEGACY_BASE}/voice_styles/{v_key}.json"),
                    &format!("{} Ultra voice ({v_key})", voice.host_name()),
                    292_000,
                ))?;
                self.styles.insert(v_key.to_string(), load_voice_style(&v_path)?);
                downloaded_any = true;
            }
        }
        if downloaded_any {
            emit_ready_status(sc_model::DjVoiceModel::UltraStudio);
        }
        let style = if blend.len() == 1 {
            self.styles
                .get(blend[0].0)
                .context("missing Supertonic voice style")?
                .clone()
        } else {
            let mut parts = Vec::with_capacity(blend.len());
            for &(v_key, w) in blend {
                let s = self
                    .styles
                    .get(v_key)
                    .context("missing Supertonic voice style")?;
                parts.push((s, w));
            }
            blend_styles(&parts)?
        };

        let effective_speed = (voice.supertonic_speed_prior() * speed_mul).clamp(0.75, 1.45);
        let sr = self.cfg.ae.sample_rate as u32;
        let chunk_size = (self.cfg.ae.base_chunk_size * self.cfg.ttl.chunk_compress_factor) as usize;
        let init_latent_dim = (self.cfg.ttl.latent_dim * self.cfg.ttl.chunk_compress_factor) as usize;
        let mut combined_raw = Vec::new();
        let pause_samples = (sr as usize * 120) / 1000;

        for (idx, chunk) in chunks.iter().enumerate() {
            let text_ids = self.encode_text(chunk, "en")?;
            let seq_len = text_ids.len();
            let text_mask = vec![1.0_f32; seq_len];

            let dp_outputs = self
                .dp_session
                .run(ort::inputs![
                    "text_ids" => Tensor::from_array(([1usize, seq_len], text_ids.clone()))
                        .context("failed to build dp text_ids tensor")?,
                    "style_dp" => Tensor::from_array((style.dp_dims, style.dp_data.clone()))
                        .context("failed to build style_dp tensor")?,
                    "text_mask" => Tensor::from_array(([1usize, 1, seq_len], text_mask.clone()))
                        .context("failed to build dp text_mask tensor")?,
                ])
                .context("Supertonic duration_predictor inference failed")?;
            let (_, dur_data) = dp_outputs
                .get("duration")
                .context("duration_predictor missing 'duration' output")?
                .try_extract_tensor::<f32>()
                .context("failed to extract duration tensor")?;
            let raw_dur = dur_data.first().copied().unwrap_or(1.0);
            let dur = (raw_dur.max(0.05) / effective_speed).clamp(0.1, 30.0);
            drop(dp_outputs);

            let te_outputs = self
                .text_enc_session
                .run(ort::inputs![
                    "text_ids" => Tensor::from_array(([1usize, seq_len], text_ids))
                        .context("failed to build te text_ids tensor")?,
                    "style_ttl" => Tensor::from_array((style.ttl_dims, style.ttl_data.clone()))
                        .context("failed to build te style_ttl tensor")?,
                    "text_mask" => Tensor::from_array(([1usize, 1, seq_len], text_mask.clone()))
                        .context("failed to build te text_mask tensor")?,
                ])
                .context("Supertonic text_encoder inference failed")?;
            let (te_shape, te_slice) = te_outputs
                .get("text_emb")
                .context("text_encoder missing 'text_emb' output")?
                .try_extract_tensor::<f32>()
                .context("failed to extract text_emb tensor")?;
            if te_shape.len() != 3 {
                bail!("unexpected text_emb rank: {:?}", te_shape);
            }
            let te_dims = [
                te_shape[0] as usize,
                te_shape[1] as usize,
                te_shape[2] as usize,
            ];
            let te_data = te_slice.to_vec();
            drop(te_outputs);

            let wav_len = (dur * sr as f32) as usize;
            let mut latent_dim = init_latent_dim;
            let mut latent_len = wav_len.div_ceil(chunk_size).max(1);
            let mut xt = Vec::with_capacity(latent_dim * latent_len);
            for _ in 0..(latent_dim * latent_len) {
                xt.push(next_normal_f32(&mut self.rng_state));
            }
            let latent_mask = vec![1.0_f32; latent_len];

            for step in 0..SUPERTONIC_DENOISE_STEPS {
                let ve_outputs = self
                    .vector_est_session
                    .run(ort::inputs![
                        "noisy_latent" => Tensor::from_array(([1usize, latent_dim, latent_len], xt))
                            .context("failed to build noisy_latent tensor")?,
                        "text_emb" => Tensor::from_array((te_dims, te_data.clone()))
                            .context("failed to build text_emb tensor")?,
                        "style_ttl" => Tensor::from_array((style.ttl_dims, style.ttl_data.clone()))
                            .context("failed to build ve style_ttl tensor")?,
                        "latent_mask" => Tensor::from_array(([1usize, 1, latent_len], latent_mask.clone()))
                            .context("failed to build latent_mask tensor")?,
                        "text_mask" => Tensor::from_array(([1usize, 1, seq_len], text_mask.clone()))
                            .context("failed to build ve text_mask tensor")?,
                        "current_step" => Tensor::from_array(([1usize], vec![step as f32]))
                            .context("failed to build current_step tensor")?,
                        "total_step" => Tensor::from_array(([1usize], vec![SUPERTONIC_DENOISE_STEPS as f32]))
                            .context("failed to build total_step tensor")?,
                    ])
                    .context("Supertonic vector_estimator inference failed")?;
                let (d_shape, d_slice) = ve_outputs
                    .get("denoised_latent")
                    .context("vector_estimator missing 'denoised_latent' output")?
                    .try_extract_tensor::<f32>()
                    .context("failed to extract denoised_latent tensor")?;
                if d_shape.len() != 3 {
                    bail!("unexpected denoised_latent rank: {:?}", d_shape);
                }
                latent_dim = d_shape[1] as usize;
                latent_len = d_shape[2] as usize;
                xt = d_slice.to_vec();
            }

            let voc_outputs = self
                .vocoder_session
                .run(ort::inputs![
                    "latent" => Tensor::from_array(([1usize, latent_dim, latent_len], xt))
                        .context("failed to build vocoder latent tensor")?,
                ])
                .context("Supertonic vocoder inference failed")?;
            let (_, wav_slice) = voc_outputs
                .get("wav_tts")
                .context("vocoder missing 'wav_tts' output")?
                .try_extract_tensor::<f32>()
                .context("failed to extract wav_tts tensor")?;
            let take_len = wav_len.min(wav_slice.len());
            combined_raw.extend_from_slice(&wav_slice[..take_len]);
            if idx + 1 < chunks.len() {
                combined_raw.resize(combined_raw.len() + pause_samples, 0.0);
            }
        }

        Ok((combined_raw, sr))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preprocess_text_normalizes_nfkd_strips_emoji_and_wraps_lang() {
        let raw = "  Next up ,  𝐱𝐧𝟖𝟖𝐚𝐱 — live @ night 🔥🎧 !  ";
        let out = preprocess_text(raw, "en");
        assert_eq!(out, "<en>Next up, xn88ax - live at night!</en>");

        let no_punct = preprocess_text("Good evening Xavier", "en");
        assert_eq!(no_punct, "<en>Good evening Xavier.</en>");
    }

    #[test]
    fn encode_text_filters_unmapped_codepoints() {
        let mut indexer = vec![-1i64; 128];
        indexer[b'<' as usize] = 1;
        indexer[b'>' as usize] = 2;
        indexer[b'/' as usize] = 3;
        indexer[b'e' as usize] = 4;
        indexer[b'n' as usize] = 5;
        indexer[b'H' as usize] = 6;
        indexer[b'i' as usize] = 7;
        indexer[b'.' as usize] = 8;

        // Verify filter logic directly without spinning up ONNX sessions.
        let pre = preprocess_text("Hi ☃", "en");
        let ids: Vec<i64> = pre
            .chars()
            .filter_map(|ch| indexer.get(ch as usize).copied().filter(|&v| v >= 0))
            .collect();
        assert_eq!(ids, vec![1, 4, 5, 2, 6, 7, 8, 1, 3, 4, 5, 2]);
    }

    #[test]
    fn load_voice_style_validates_3d_shape_and_deletes_corrupt() {
        let dir = std::env::temp_dir().join(format!("sc-st-style-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let good = dir.join("good.json");
        let bad = dir.join("bad.json");
        std::fs::write(
            &good,
            r#"{"style_ttl":{"dims":[1,2,2],"data":[[[1.0,2.0],[3.0,4.0]]]},"style_dp":{"dims":[1,1,2],"data":[[[0.5,-0.5]]]}}"#,
        )
        .unwrap();
        let parsed = load_voice_style(&good).unwrap();
        assert_eq!(parsed.ttl_dims, [1, 2, 2]);
        assert_eq!(parsed.ttl_data, vec![1.0, 2.0, 3.0, 4.0]);
        assert_eq!(parsed.dp_dims, [1, 1, 2]);
        assert_eq!(parsed.dp_data, vec![0.5, -0.5]);

        std::fs::write(
            &bad,
            r#"{"style_ttl":{"dims":[1,2,3],"data":[[[1.0,2.0]]]},"style_dp":{"dims":[1,1,2],"data":[[[0.5,-0.5]]]}}"#,
        )
        .unwrap();
        assert!(load_voice_style(&bad).is_err());
        assert!(!bad.exists(), "invalid style JSON must be deleted");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn box_muller_normal_sampler_is_finite_zero_mean_unit_var() {
        let mut seed = 0x1234_5678_9ABC_DEF0_u64;
        let n = 20_000usize;
        let mut sum = 0.0_f64;
        let mut sum_sq = 0.0_f64;
        for _ in 0..n {
            let x = next_normal_f32(&mut seed);
            assert!(x.is_finite());
            sum += x as f64;
            sum_sq += (x as f64) * (x as f64);
        }
        let mean = sum / n as f64;
        let var = sum_sq / n as f64 - mean * mean;
        assert!(mean.abs() < 0.05, "expected mean ~0, got {mean}");
        assert!((var - 1.0).abs() < 0.08, "expected var ~1, got {var}");
    }

    #[test]
    fn blend_styles_interpolates_weighted_tensors_and_validates_dims() {
        let s1 = SupertonicStyle {
            ttl_dims: [1, 1, 2],
            ttl_data: vec![10.0, 0.0],
            dp_dims: [1, 1, 1],
            dp_data: vec![2.0],
        };
        let s2 = SupertonicStyle {
            ttl_dims: [1, 1, 2],
            ttl_data: vec![0.0, 10.0],
            dp_dims: [1, 1, 1],
            dp_data: vec![6.0],
        };
        let s3 = SupertonicStyle {
            ttl_dims: [1, 1, 2],
            ttl_data: vec![5.0, 5.0],
            dp_dims: [1, 1, 1],
            dp_data: vec![10.0],
        };
        let blended = blend_styles(&[(&s1, 0.55), (&s2, 0.25), (&s3, 0.20)]).unwrap();
        assert!((blended.ttl_data[0] - 6.5).abs() < 1e-5);
        assert!((blended.ttl_data[1] - 3.5).abs() < 1e-5);
        assert!((blended.dp_data[0] - 4.6).abs() < 1e-5);

        let mismatched = SupertonicStyle {
            ttl_dims: [1, 2, 2],
            ttl_data: vec![0.0; 4],
            dp_dims: [1, 1, 1],
            dp_data: vec![0.0],
        };
        assert!(blend_styles(&[(&s1, 0.5), (&mismatched, 0.5)]).is_err());
        assert!(blend_styles(&[]).is_err());
    }
}
