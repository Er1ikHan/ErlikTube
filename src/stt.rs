//! Local Whisper (`whisper.cpp`) speech-to-text fallback for YouTube videos that
//! lack Turkish or auto-generated subtitles. Downloads the prebuilt `whisper-cli`
//! binary and `ggml-base.bin` model on demand into `<data_dir>/whisper/` and
//! decodes the stream to 16 kHz mono WAV chunks in pure Rust.

use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rodio::Source;
use rusty_opus::OpusDecoder;
use serde_json::Value;
use symphonia::core::codecs::CODEC_TYPE_OPUS;
use symphonia::core::formats::{FormatOptions, FormatReader};
use symphonia::core::io::MediaSourceStream;
use symphonia::default::formats::{MkvReader, OggReader};

use crate::innertube::{self, Want};
use crate::translate::Client as TranslateClient;
use crate::ytweb::YtCaptionCue;

const WHISPER_RELEASES_API: &str = "https://api.github.com/repos/ggml-org/whisper.cpp/releases?per_page=8";
const WHISPER_FALLBACK_ZIP: &str = "https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-x64.zip";
const MODEL_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.bin";
const MODEL_FILE: &str = "ggml-base.bin";
const CHUNK_SECS: usize = 45;
const TARGET_RATE: u32 = 16_000;
const RANGE_CHUNK_BYTES: u64 = 1_048_576; // 1 MiB ranged reads for googlevideo.com

#[cfg(windows)]
const CLI_EXE: &str = "whisper-cli.exe";
#[cfg(not(windows))]
const CLI_EXE: &str = "whisper-cli";

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn whisper_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("whisper")
}

fn cache_path(data_dir: &Path, video_id: &str) -> PathBuf {
    let safe: String = video_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') { c } else { '_' })
        .collect();
    data_dir.join("yt_captions").join(format!("{safe}_ai_tr.json"))
}

pub fn load_cached(data_dir: &Path, video_id: &str) -> Option<Vec<YtCaptionCue>> {
    let bytes = std::fs::read(cache_path(data_dir, video_id)).ok()?;
    let cues: Vec<YtCaptionCue> = serde_json::from_slice(&bytes).ok()?;
    (!cues.is_empty()).then_some(cues)
}

fn save_cached(data_dir: &Path, video_id: &str, cues: &[YtCaptionCue]) {
    if cues.is_empty() {
        return;
    }
    let path = cache_path(data_dir, video_id);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, serde_json::to_vec(cues).unwrap_or_default());
}

async fn resolve_zip_url(http: &reqwest::Client) -> String {
    if let Ok(resp) = http
        .get(WHISPER_RELEASES_API)
        .header("User-Agent", "ytm-rs")
        .timeout(Duration::from_secs(12))
        .send()
        .await
        && resp.status().is_success()
        && let Ok(list) = resp.json::<Vec<Value>>().await
    {
        for rel in list {
            if let Some(assets) = rel["assets"].as_array() {
                if let Some(url) = assets.iter().find_map(|a| {
                    let name = a["name"].as_str()?;
                    (name.eq_ignore_ascii_case("whisper-bin-x64.zip"))
                        .then(|| a["browser_download_url"].as_str().map(str::to_owned))
                        .flatten()
                }) {
                    return url;
                }
            }
        }
    }
    WHISPER_FALLBACK_ZIP.to_owned()
}

async fn download_bytes_cancellable(
    http: &reqwest::Client,
    url: &str,
    ua: &str,
    cancel: &AtomicBool,
) -> anyhow::Result<Vec<u8>> {
    let mut resp = tokio::time::timeout(
        Duration::from_secs(30),
        http.get(url).header("User-Agent", ua).send(),
    )
    .await
    .map_err(|_| anyhow::anyhow!("bağlantı zaman aşımı"))??
    .error_for_status()?;
    let mut buf = Vec::new();
    while let Some(chunk) = tokio::time::timeout(Duration::from_secs(30), resp.chunk())
        .await
        .map_err(|_| anyhow::anyhow!("veri akışı zaman aşımı"))??
    {
        anyhow::ensure!(!cancel.load(Ordering::Relaxed), "cancelled");
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

pub(crate) fn append_range_param(url: &str, start: u64, end: u64) -> String {
    let sep = if url.contains('?') { '&' } else { '?' };
    format!("{url}{sep}range={start}-{end}")
}

async fn download_yt_stream_ranged(
    http: &reqwest::Client,
    url: &str,
    total_size: u64,
    cancel: &AtomicBool,
    on_pct: &mut (dyn FnMut(u64) + Send),
) -> anyhow::Result<Vec<u8>> {
    if total_size == 0 {
        return download_bytes_cancellable(http, url, innertube::UA, cancel).await;
    }
    let mut cur_url = url.to_owned();
    let mut out = Vec::with_capacity(total_size.min(64 * 1024 * 1024) as usize);
    let mut pos: u64 = 0;
    let mut last_pct: u64 = 0;
    let mut switched_host = false;

    while pos < total_size {
        anyhow::ensure!(!cancel.load(Ordering::Relaxed), "cancelled");
        let end = (pos + RANGE_CHUNK_BYTES - 1).min(total_size - 1);
        let mut tries = 0u32;
        loop {
            anyhow::ensure!(!cancel.load(Ordering::Relaxed), "cancelled");
            let ranged = append_range_param(&cur_url, pos, end);
            let res: anyhow::Result<Vec<u8>> = async {
                let mut resp = tokio::time::timeout(
                    Duration::from_secs(20),
                    http.get(&ranged).header("User-Agent", innertube::UA).send(),
                )
                .await
                .map_err(|_| anyhow::anyhow!("ses parçası bağlantı zaman aşımı"))??
                .error_for_status()?;
                let mut part = Vec::with_capacity((end - pos + 1) as usize);
                while let Some(chunk) = tokio::time::timeout(Duration::from_secs(25), resp.chunk())
                    .await
                    .map_err(|_| anyhow::anyhow!("ses parçası okuma zaman aşımı"))??
                {
                    anyhow::ensure!(!cancel.load(Ordering::Relaxed), "cancelled");
                    part.extend_from_slice(&chunk);
                }
                Ok(part)
            }
            .await;

            match res {
                Ok(part) if !part.is_empty() => {
                    pos += part.len() as u64;
                    out.extend_from_slice(&part);
                    let pct = (pos * 100 / total_size.max(1)).min(99);
                    if pct >= last_pct + 10 {
                        last_pct = pct;
                        on_pct(pct);
                    }
                    break;
                }
                Ok(_) => {
                    tries += 1;
                    if tries >= 3 {
                        anyhow::bail!("ses parçası boş döndü");
                    }
                }
                Err(e) => {
                    let msg = format!("{e:#}");
                    if msg.contains("cancelled") {
                        return Err(e);
                    }
                    if !switched_host && let Some(next_host) = crate::stream::second_host(&cur_url) {
                        log::warn!("stt audio: host failed ({msg}), trying second host");
                        cur_url = next_host;
                        switched_host = true;
                        continue;
                    }
                    tries += 1;
                    if tries >= 3 {
                        return Err(e);
                    }
                }
            }
        }
    }
    Ok(out)
}

async fn ensure_whisper_ready(
    http: &reqwest::Client,
    data_dir: &Path,
    cancel: &AtomicBool,
    on_status: &mut (dyn FnMut(&str) + Send),
) -> anyhow::Result<(PathBuf, PathBuf)> {
    let dir = whisper_dir(data_dir);
    std::fs::create_dir_all(&dir)?;
    let cli = dir.join(CLI_EXE);
    let model = dir.join(MODEL_FILE);

    if !cli.is_file() {
        anyhow::ensure!(cfg!(all(windows, target_arch = "x86_64")), "Otomatik Whisper kurulumu şu an Windows x64 için destekleniyor.");
        on_status("AI altyazı motoru indiriliyor (whisper-cli)...");
        let zip_url = resolve_zip_url(http).await;
        let zip_bytes = download_bytes_cancellable(http, &zip_url, "ytm-rs", cancel).await?;
        let mut archive = zip::ZipArchive::new(Cursor::new(zip_bytes))?;
        for i in 0..archive.len() {
            let mut file = archive.by_index(i)?;
            if file.is_dir() {
                continue;
            }
            let Some(name) = file.enclosed_name().and_then(|p| p.file_name().and_then(|s| s.to_str()).map(str::to_owned)) else {
                continue;
            };
            let lower = name.to_ascii_lowercase();
            if lower.ends_with(".exe") || lower.ends_with(".dll") {
                let target = if lower == "main.exe" { dir.join(CLI_EXE) } else { dir.join(&name) };
                let tmp = target.with_extension("part");
                let mut out = std::fs::File::create(&tmp)?;
                std::io::copy(&mut file, &mut out)?;
                out.flush()?;
                drop(out);
                let _ = std::fs::rename(&tmp, &target);
            }
        }
        anyhow::ensure!(cli.is_file(), "whisper-cli.exe arşivden çıkarılamadı");
    }

    if !model.is_file() {
        on_status("Whisper Türkçe/Çoklu Dil modeli indiriliyor (~142 MB)...");
        let mut resp = tokio::time::timeout(
            Duration::from_secs(30),
            http.get(MODEL_URL).header("User-Agent", "ytm-rs").send(),
        )
        .await
        .map_err(|_| anyhow::anyhow!("model bağlantı zaman aşımı"))??
        .error_for_status()?;
        let tmp = model.with_extension("part");
        let mut out = std::fs::File::create(&tmp)?;
        let mut total: u64 = 0;
        let expected = resp.content_length().unwrap_or(148_000_000);
        let mut last_pct = 0u64;
        while let Some(chunk) = tokio::time::timeout(Duration::from_secs(30), resp.chunk())
            .await
            .map_err(|_| anyhow::anyhow!("model indirme zaman aşımı"))??
        {
            if cancel.load(Ordering::Relaxed) {
                drop(out);
                let _ = std::fs::remove_file(&tmp);
                anyhow::bail!("cancelled");
            }
            out.write_all(&chunk)?;
            total += chunk.len() as u64;
            let pct = (total * 100 / expected.max(1)).min(99);
            if pct >= last_pct + 10 {
                last_pct = pct;
                on_status(&format!("Whisper modeli indiriliyor (%{pct})..."));
            }
        }
        out.flush()?;
        drop(out);
        std::fs::rename(&tmp, &model)?;
    }

    Ok((cli, model))
}

/// Resample interleaved `f32` audio (`channels`, `src_rate`) down to 16 kHz mono `i16`.
pub(crate) fn resample_mono_16k(samples: &[f32], channels: u16, src_rate: u32) -> Vec<i16> {
    let ch = (channels as usize).max(1);
    let frames = samples.len() / ch;
    if frames == 0 || src_rate == 0 {
        return Vec::new();
    }
    let mut mono = Vec::with_capacity(frames);
    for f in 0..frames {
        let mut sum = 0.0f32;
        for c in 0..ch {
            sum += samples[f * ch + c];
        }
        mono.push(sum / ch as f32);
    }
    if src_rate == TARGET_RATE {
        return mono
            .into_iter()
            .map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16)
            .collect();
    }
    let out_len = ((frames as u64 * TARGET_RATE as u64) / src_rate as u64).max(1) as usize;
    let step = src_rate as f64 / TARGET_RATE as f64;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * step;
        let idx = pos.floor() as usize;
        let frac = (pos - idx as f64) as f32;
        let a = mono.get(idx).copied().unwrap_or(0.0);
        let b = mono.get(idx + 1).copied().unwrap_or(a);
        let val = a + (b - a) * frac;
        out.push((val.clamp(-1.0, 1.0) * 32767.0) as i16);
    }
    out
}

pub(crate) fn write_wav_16k(path: &Path, samples: &[i16]) -> anyhow::Result<()> {
    let data_len = (samples.len() * 2) as u32;
    let mut hdr = [0u8; 44];
    hdr[0..4].copy_from_slice(b"RIFF");
    hdr[4..8].copy_from_slice(&(36u32 + data_len).to_le_bytes());
    hdr[8..12].copy_from_slice(b"WAVE");
    hdr[12..16].copy_from_slice(b"fmt ");
    hdr[16..20].copy_from_slice(&16u32.to_le_bytes());
    hdr[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    hdr[22..24].copy_from_slice(&1u16.to_le_bytes()); // mono
    hdr[24..28].copy_from_slice(&TARGET_RATE.to_le_bytes());
    hdr[28..32].copy_from_slice(&(TARGET_RATE * 2).to_le_bytes()); // byte rate
    hdr[32..34].copy_from_slice(&2u16.to_le_bytes()); // block align
    hdr[34..36].copy_from_slice(&16u16.to_le_bytes()); // bits
    hdr[36..40].copy_from_slice(b"data");
    hdr[40..44].copy_from_slice(&data_len.to_le_bytes());

    let mut f = std::fs::File::create(path)?;
    f.write_all(&hdr)?;
    let mut bytes = Vec::with_capacity(samples.len() * 2);
    for &s in samples {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    f.write_all(&bytes)?;
    f.flush()?;
    Ok(())
}

fn decode_bytes_to_16k(bytes: Vec<u8>, opus: bool) -> anyhow::Result<Vec<i16>> {
    if opus {
        let is_ogg = bytes.starts_with(b"OggS");
        let mss = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
        let mut format: Box<dyn FormatReader> = if is_ogg {
            Box::new(OggReader::try_new(mss, &FormatOptions { enable_gapless: true, ..Default::default() })?)
        } else {
            Box::new(MkvReader::try_new(mss, &FormatOptions::default())?)
        };
        let track = format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec == CODEC_TYPE_OPUS)
            .ok_or_else(|| anyhow::anyhow!("Opus ses izi bulunamadı"))?;
        let head = track.codec_params.extra_data.as_deref().unwrap_or_default();
        let channels = head.get(9).map_or(2, |&c| c as usize).clamp(1, 2);
        let track_id = track.id;
        let mut dec = OpusDecoder::new(48_000, channels).map_err(|e| anyhow::anyhow!("opus: {e:?}"))?;
        let mut pcm_48k: Vec<f32> = Vec::new();
        let mut pkt_buf = vec![0.0f32; 5760 * channels];
        while let Ok(pkt) = format.next_packet() {
            if pkt.track_id() != track_id {
                continue;
            }
            if let Ok(frames) = dec.decode(&pkt.data, 5760, &mut pkt_buf) {
                pcm_48k.extend_from_slice(&pkt_buf[..frames * channels]);
            }
        }
        return Ok(resample_mono_16k(&pcm_48k, channels as u16, 48_000));
    }

    let len = bytes.len() as u64;
    let dec = rodio::Decoder::builder()
        .with_data(Cursor::new(bytes))
        .with_byte_len(len)
        .with_mime_type("audio/mp4")
        .build()?;
    let ch = dec.channels().get();
    let rate = dec.sample_rate().get();
    let samples: Vec<f32> = dec.collect();
    Ok(resample_mono_16k(&samples, ch, rate))
}

pub(crate) fn parse_whisper_json(body: &str, offset_ms: u64) -> (Option<String>, Vec<YtCaptionCue>) {
    let Ok(v) = serde_json::from_str::<Value>(body) else {
        return (None, Vec::new());
    };
    let lang = v["result"]["language"].as_str().map(str::to_owned);
    let mut cues = Vec::new();
    let list = v["transcription"].as_array().or_else(|| v["segments"].as_array());
    if let Some(arr) = list {
        for seg in arr {
            let txt = seg["text"].as_str().unwrap_or_default().trim();
            if txt.is_empty() || txt.starts_with('[') && txt.ends_with(']') && txt.len() < 18 {
                continue;
            }
            let start = seg["offsets"]["from"]
                .as_u64()
                .or_else(|| seg["start"].as_f64().map(|s| (s * 1000.0) as u64))
                .unwrap_or(0);
            let mut end = seg["offsets"]["to"]
                .as_u64()
                .or_else(|| seg["end"].as_f64().map(|s| (s * 1000.0) as u64))
                .unwrap_or(start + 2500);
            if end <= start {
                end = start + 1500;
            }
            cues.push(YtCaptionCue {
                start_ms: offset_ms.saturating_add(start),
                end_ms: offset_ms.saturating_add(end),
                text: txt.to_owned(),
            });
        }
    }
    (lang, cues)
}

async fn translate_cues_if_needed(
    http: &reqwest::Client,
    data_dir: &Path,
    cache_key: &str,
    mut cues: Vec<YtCaptionCue>,
    source_lang: Option<&str>,
) -> Vec<YtCaptionCue> {
    if cues.is_empty() {
        return cues;
    }
    if source_lang.is_some_and(|l| l.eq_ignore_ascii_case("tr") || l.eq_ignore_ascii_case("turkish")) {
        return cues;
    }
    let lines: Vec<String> = cues.iter().map(|c| c.text.clone()).collect();
    let translator = TranslateClient::new(http.clone(), data_dir);
    if let Some(extras) = translator.extras(cache_key, &lines, source_lang, "tr").await {
        for (cue, tr) in cues.iter_mut().zip(extras.trans) {
            if let Some(t) = tr.filter(|s| !s.trim().is_empty()) {
                cue.text = t;
            }
        }
    }
    cues
}

pub async fn generate_ai_captions<F>(
    http: &reqwest::Client,
    data_dir: &Path,
    video_id: &str,
    visitor_data: &str,
    start_secs: u32,
    cancel: Arc<AtomicBool>,
    mut on_progress: F,
) -> anyhow::Result<Vec<YtCaptionCue>>
where
    F: FnMut(Option<String>, Option<Vec<YtCaptionCue>>) + Send,
{
    if let Some(cached) = load_cached(data_dir, video_id) {
        on_progress(Some("AI Türkçe altyazı (önbellekten yüklendi)".to_owned()), Some(cached.clone()));
        return Ok(cached);
    }

    let (cli, model) = ensure_whisper_ready(http, data_dir, &cancel, &mut |msg| {
        on_progress(Some(msg.to_owned()), None);
    })
    .await?;

    on_progress(Some("Video sesi indiriliyor...".to_owned()), None);
    let stream = match innertube::audio_stream(http, video_id, visitor_data, Want::Aac).await {
        Ok(s) => s,
        Err(_) => innertube::audio_stream(http, video_id, visitor_data, Want::Play).await?,
    };
    let bytes = download_yt_stream_ranged(http, &stream.url, stream.size, &cancel, &mut |pct| {
        on_progress(Some(format!("Video sesi indiriliyor (%{pct})...")), None);
    })
    .await?;
    anyhow::ensure!(!cancel.load(Ordering::Relaxed), "cancelled");

    on_progress(Some("Ses çözümleniyor...".to_owned()), None);
    let opus = stream.opus;
    let pcm = tokio::task::spawn_blocking(move || decode_bytes_to_16k(bytes, opus)).await??;
    anyhow::ensure!(!pcm.is_empty(), "Ses verisi boş");
    anyhow::ensure!(!cancel.load(Ordering::Relaxed), "cancelled");

    let chunk_len = CHUNK_SECS * TARGET_RATE as usize;
    let total_chunks = (pcm.len() + chunk_len - 1) / chunk_len;
    let start_chunk = ((start_secs as usize) / CHUNK_SECS).min(total_chunks.saturating_sub(1));
    let mut order: Vec<usize> = (start_chunk..total_chunks).chain(0..start_chunk).collect();
    if order.is_empty() {
        order.push(0);
    }

    let tmp_dir = data_dir.join("whisper").join("tmp");
    std::fs::create_dir_all(&tmp_dir)?;
    let mut all_cues: Vec<YtCaptionCue> = Vec::new();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().clamp(2, 6));

    for (done_idx, &chunk_idx) in order.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            anyhow::bail!("cancelled");
        }
        let s_idx = chunk_idx * chunk_len;
        let e_idx = (s_idx + chunk_len).min(pcm.len());
        let offset_ms = (chunk_idx as u64) * (CHUNK_SECS as u64) * 1000;
        let wav_path = tmp_dir.join(format!("{video_id}_{chunk_idx}.wav"));
        let out_prefix = tmp_dir.join(format!("{video_id}_{chunk_idx}"));
        let out_json = tmp_dir.join(format!("{video_id}_{chunk_idx}.json"));

        write_wav_16k(&wav_path, &pcm[s_idx..e_idx])?;
        let pct = ((done_idx + 1) * 100 / order.len().max(1)).min(99);
        on_progress(Some(format!("AI Türkçe altyazı oluşturuluyor (%{pct})...")), None);

        let cli_run = cli.clone();
        let model_run = model.clone();
        let wav_run = wav_path.clone();
        let pref_run = out_prefix.clone();
        let res = tokio::task::spawn_blocking(move || {
            let mut cmd = Command::new(&cli_run);
            cmd.args([
                "-m",
                &model_run.to_string_lossy(),
                "-l",
                "auto",
                "-t",
                &threads.to_string(),
                "-np",
                "-oj",
                "-of",
                &pref_run.to_string_lossy(),
                &wav_run.to_string_lossy(),
            ]);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }
            cmd.output()
        })
        .await??;

        let json_str = std::fs::read_to_string(&out_json).unwrap_or_default();
        let _ = std::fs::remove_file(&wav_path);
        let _ = std::fs::remove_file(&out_json);
        if !res.status.success() && json_str.is_empty() {
            log::warn!("whisper chunk {chunk_idx} exited with {}", res.status);
            continue;
        }
        let (lang, chunk_cues) = parse_whisper_json(&json_str, offset_ms);
        let translated = translate_cues_if_needed(
            http,
            data_dir,
            &format!("yt_ai_{video_id}_{chunk_idx}"),
            chunk_cues,
            lang.as_deref(),
        )
        .await;
        if !translated.is_empty() {
            all_cues.extend(translated);
            all_cues.sort_by_key(|c| c.start_ms);
            on_progress(Some(format!("AI Türkçe altyazı oluşturuluyor (%{pct})...")), Some(all_cues.clone()));
        }
    }

    save_cached(data_dir, video_id, &all_cues);
    Ok(all_cues)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resamples_48k_stereo_to_16k_mono() {
        let mut src = Vec::new();
        for _ in 0..480 {
            src.push(0.5);
            src.push(-0.5);
        }
        let out = resample_mono_16k(&src, 2, 48_000);
        assert_eq!(out.len(), 160);
        assert!(out.iter().all(|&s| s == 0));

        let mono_48k = vec![0.5f32; 480];
        let out2 = resample_mono_16k(&mono_48k, 1, 48_000);
        assert_eq!(out2.len(), 160);
        assert!((out2[80] - 16383).abs() <= 2);
    }

    #[test]
    fn parses_whisper_json_segments() {
        let sample = r#"{
            "result": { "language": "en" },
            "transcription": [
                { "offsets": { "from": 500, "to": 2500 }, "text": " Hello world " },
                { "offsets": { "from": 2600, "to": 3000 }, "text": "[BLANK_AUDIO]" }
            ]
        }"#;
        let (lang, cues) = parse_whisper_json(sample, 45_000);
        assert_eq!(lang.as_deref(), Some("en"));
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].start_ms, 45_500);
        assert_eq!(cues[0].end_ms, 47_500);
        assert_eq!(cues[0].text, "Hello world");
    }

    #[test]
    fn writes_valid_wav_header() {
        let tmp = std::env::temp_dir().join("ytm_rs_test_wav.wav");
        write_wav_16k(&tmp, &[100, -100, 200]).unwrap();
        let bytes = std::fs::read(&tmp).unwrap();
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(&bytes[36..40], b"data");
        assert_eq!(bytes.len(), 44 + 6);
    }

    #[test]
    fn appends_range_param_cleanly() {
        assert_eq!(
            append_range_param("https://rr1.googlevideo.com/videoplayback?itag=140", 0, 1023),
            "https://rr1.googlevideo.com/videoplayback?itag=140&range=0-1023"
        );
        assert_eq!(
            append_range_param("https://example.com/audio", 1024, 2047),
            "https://example.com/audio?range=1024-2047"
        );
    }
}
