//! Direct InnerTube `/player` call using the visionOS client.
//!
//! As of Oct 2026 this client returns plain (unciphered) stream URLs that need neither
//! signature deobfuscation nor a PO token, and googlevideo serves every byte range for
//! them; the web clients' streams need a PO token or get cut off after 1 MiB, so this
//! is the path for everyone except signed-in Premium accounts (see `webmusic.rs`).
//! Some networks get a YouTube experiment that cuts this client's file URLs off at
//! 1 MiB too (Nov 2026); its HLS segments still play there (`hls_audio`, `hls.rs`).
//! Mirrors yt-dlp's `visionos` client definition; update together if YouTube changes it.

use serde_json::{Value, json};

use crate::locale::ENGLISH;

pub const UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";
pub const IOS_PRODUCER_UA: &str = "com.google.ios.youtubeproducer/0.147.945 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)";
pub const ANDROID_VR_UA: &str = "com.google.android.apps.youtube.vr.oculus/1.61.48 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip";

/// The audio format a stream is picked in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Want {
    /// To play: whichever sounds best, Opus or AAC.
    Play,
    /// A download saved as .m4a: AAC only.
    Aac,
    /// A download saved as .opus: Opus first, AAC where the song has none.
    Opus,
}

pub struct Stream {
    pub url: String,
    pub size: u64,
    pub duration_ms: u64,
    /// dB above YouTube's -14 LUFS loudness target (positive = louder).
    pub loudness_db: Option<f32>,
    /// Opus in WebM; otherwise AAC in MP4.
    pub opus: bool,
}

/// A format's loudness relative to YouTube's target, falling back to the track-level
/// figure in `playerConfig.audioConfig`.
pub fn loudness(resp: &Value, format: &Value) -> Option<f32> {
    format["loudnessDb"].as_f64().map(|v| v as f32).or_else(|| {
        let a = &resp["playerConfig"]["audioConfig"];
        let track = a["trackAbsoluteLoudnessLkfs"].as_f64().or_else(|| a["perceptualLoudnessDb"].as_f64())?;
        Some((track - a["loudnessTargetLkfs"].as_f64().unwrap_or(-14.0)) as f32)
    })
}

/// The audio format with `itag`, in the video's own language. A video with dubbed audio
/// lists each itag once for every language, the dubs first (Arabic leads, alphabetically),
/// and YouTube marks the English auto-dub as `audioIsDefault: true` when the player
/// context uses `hl=en`. Prefer the explicit original track (`xtags`, `audioTrack.id`
/// ending in `.4`, or `"original"` in `displayName`), then any non-dubbed track, before
/// falling back to `audioIsDefault` or the first matching format.
pub fn audio_format(formats: &[Value], itag: u64) -> Option<&Value> {
    let same = || formats.iter().filter(move |f| f["itag"] == itag);
    same()
        .find(|f| f["xtags"].as_str().is_some_and(is_original))
        .or_else(|| same().find(|f| !is_dubbed_format(f) && is_original_audio_track(f)))
        .or_else(|| same().find(|f| !is_dubbed_format(f) && f["audioTrack"]["audioIsDefault"] == true))
        .or_else(|| same().find(|f| !is_dubbed_format(f)))
        .or_else(|| same().find(|f| f["audioTrack"]["audioIsDefault"] == true))
        .or_else(|| same().next())
}

/// Find a requested audio language without mistaking a different language for it.
/// IDs are YouTube language tags followed by a numeric rendition suffix, e.g. tr.4.
/// Prefers an original track in `language`, then an official/human dub, and avoids
/// forcing an English auto-dub over a non-English original video.
fn audio_format_in_language<'a>(formats: &'a [Value], itag: u64, language: &str) -> Option<&'a Value> {
    let language = language.split('.').next().unwrap_or(language);
    let primary = language.split(['-', '_']).next().unwrap_or(language);
    let track_language = |f: &'a Value| f["audioTrack"]["id"].as_str().and_then(|id| id.split('.').next());
    let matches_lang = |f: &'a Value, exact: bool| {
        if exact {
            track_language(f).is_some_and(|v| v.eq_ignore_ascii_case(language))
        } else {
            track_language(f).and_then(|v| v.split(['-', '_']).next()).is_some_and(|v| v.eq_ignore_ascii_case(primary))
        }
    };
    let is_auto_dub = |f: &Value| {
        f["xtags"].as_str().is_some_and(is_auto_dubbed_xtags)
            || f["audioTrack"]["displayName"].as_str().is_some_and(|n| {
                let lower = n.to_ascii_lowercase();
                lower.contains("auto-dub") || lower.contains("otomatik dublaj")
            })
    };
    let same = || formats.iter().filter(|f| f["itag"] == itag);
    let has_non_en_original = primary.eq_ignore_ascii_case("en")
        && same().any(|f| {
            let is_orig = f["xtags"].as_str().is_some_and(is_original)
                || (!is_dubbed_format(f) && is_original_audio_track(f));
            let track_prim = track_language(f).and_then(|v| v.split(['-', '_']).next());
            is_orig && track_prim.is_some_and(|p| !p.eq_ignore_ascii_case("en"))
        });
    let allow_auto_dub = !primary.eq_ignore_ascii_case("en");
    let pick = |exact: bool| {
        same()
            .find(|f| matches_lang(f, exact) && (f["xtags"].as_str().is_some_and(is_original) || is_original_audio_track(f)))
            .or_else(|| {
                if has_non_en_original {
                    None
                } else {
                    same().find(|f| matches_lang(f, exact) && !is_auto_dub(f))
                }
            })
            .or_else(|| allow_auto_dub.then(|| same().find(|f| matches_lang(f, exact))).flatten())
    };
    pick(true).or_else(|| pick(false))
}

/// A localized override is only needed when a distinct rendition exists. Otherwise
/// keep the ordinary playback path (including offline files and Premium quality).
fn has_alternate_audio_language(resp: &Value, language: &str, itags: &[u64]) -> bool {
    let formats = resp["streamingData"]["adaptiveFormats"].as_array().map(Vec::as_slice).unwrap_or_default();
    itags.iter().any(|&itag| {
        let preferred = audio_format_in_language(formats, itag, language);
        let original = audio_format(formats, itag);
        matches!((preferred, original), (Some(a), Some(b)) if !std::ptr::eq(a, b))
    })
}

/// `xtags` holds `acont=original` for a video's original audio track (either as a
/// URL-safe base64 protobuf of key/value pairs, or as plain `:`-separated `key=value`
/// pairs), whereas a dub has `acont=dubbed` or `acont=dubbed-auto`.
fn is_original(xtags: &str) -> bool {
    use base64::Engine;
    if xtags.split(':').any(|part| part.eq_ignore_ascii_case("acont=original")) {
        return true;
    }
    // The pair's key and value, each after its field tag and length.
    const PAIR: &[u8] = b"\x05acont\x12\x08original";
    base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(xtags.trim_end_matches('=')).is_ok_and(|b| b.windows(PAIR.len()).any(|w| w == PAIR))
}

fn is_auto_dubbed_xtags(xtags: &str) -> bool {
    use base64::Engine;
    if xtags.split(':').any(|part| part.eq_ignore_ascii_case("acont=dubbed-auto")) {
        return true;
    }
    const DUBBED_AUTO: &[u8] = b"\x05acont\x12\x0bdubbed-auto";
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(xtags.trim_end_matches('='))
        .is_ok_and(|b| b.windows(DUBBED_AUTO.len()).any(|w| w == DUBBED_AUTO))
}

fn is_dubbed_xtags(xtags: &str) -> bool {
    use base64::Engine;
    if is_auto_dubbed_xtags(xtags) || xtags.split(':').any(|part| part.eq_ignore_ascii_case("acont=dubbed")) {
        return true;
    }
    const DUBBED: &[u8] = b"\x05acont\x12\x06dubbed";
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(xtags.trim_end_matches('='))
        .is_ok_and(|b| b.windows(DUBBED.len()).any(|w| w == DUBBED))
}

fn is_original_audio_track(f: &Value) -> bool {
    let track = &f["audioTrack"];
    if track["id"].as_str().and_then(|id| id.rsplit_once('.')).is_some_and(|(_, kind)| kind == "4") {
        return true;
    }
    track["displayName"].as_str().is_some_and(|name| {
        let lower = name.to_ascii_lowercase();
        lower.contains("original") || lower.contains("orijinal")
    })
}

fn is_dubbed_format(f: &Value) -> bool {
    if f["xtags"].as_str().is_some_and(is_dubbed_xtags) {
        return true;
    }
    let track = &f["audioTrack"];
    if track["id"].as_str().and_then(|id| id.rsplit_once('.')).is_some_and(|(_, kind)| kind == "3") {
        return true;
    }
    track["displayName"].as_str().is_some_and(|name| {
        let lower = name.to_ascii_lowercase();
        lower.contains("dubbed") || lower.contains("dublaj")
    })
}

/// The Android VR client's queue for an album's playlist (`OLAK5uy_…`). Unlike the web
/// clients, which list a track's music video when it has one, it lists the album's songs.
/// Needs no sign-in or PO token. Mirrors Morphe's "Play albums songs" patch
/// (github.com/MorpheApp/morphe-patches, `PlaylistRequest.java`); update together.
pub async fn album_queue(http: &reqwest::Client, playlist_id: &str) -> anyhow::Result<Value> {
    const VERSION: &str = "1.73.21";
    let body = json!({
        "context": {"client": {
            "clientName": "ANDROID_VR",
            "clientVersion": VERSION,
            "deviceMake": "Pico",
            "deviceModel": "A8110",
            "osName": "Android",
            "osVersion": "10",
            "androidSdkVersion": 29,
            // English whatever Settings › Song info says, so the playlist's title says
            // "Album - …" (`album_songs` reads it).
            "hl": ENGLISH.hl,
            "gl": ENGLISH.gl,
        }},
        "playlistId": playlist_id,
        "contentCheckOk": true,
        "racyCheckOk": true,
    });
    Ok(http
        .post("https://youtubei.googleapis.com/youtubei/v1/next?prettyPrint=false")
        .header("User-Agent", format!("com.google.android.apps.youtube.vr.pico/{VERSION} (Linux; U; Android 10; A8110 Build/QKQ1) gzip"))
        .header("X-YouTube-Client-Name", "28")
        .header("X-YouTube-Client-Version", VERSION)
        .timeout(std::time::Duration::from_secs(8))
        .json(&body)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?)
}

/// Opus (itag 251, about 130-160 kbps) when the song has it and `want` takes it, else AAC.
pub async fn audio_stream(http: &reqwest::Client, video_id: &str, visitor_data: &str, want: Want) -> anyhow::Result<Stream> {
    let resp = player_with(http, video_id, visitor_data, &VISIONOS).await?;
    pick_audio(&resp, video_id, want, "visionOS")
}

pub async fn audio_stream_preferred(http: &reqwest::Client, video_id: &str, visitor_data: &str, want: Want, language: &str) -> anyhow::Result<Option<Stream>> {
    let resp = player_with(http, video_id, visitor_data, &VISIONOS).await?;
    if !has_alternate_audio_language(&resp, language, &[251, 140, 139]) { return Ok(None); }
    pick_audio_lang(&resp, video_id, want, "visionOS", Some(language)).map(Some)
}

/// [`audio_stream`] as iOS Producer, for a Made for Kids song (see [`IOS_PRODUCER`]).
pub async fn ios_producer_audio_stream(http: &reqwest::Client, video_id: &str, visitor_data: &str) -> anyhow::Result<Stream> {
    let resp = player_with(http, video_id, visitor_data, &IOS_PRODUCER).await?;
    pick_audio(&resp, video_id, Want::Aac, "iOS Producer")
}

pub async fn ios_producer_audio_stream_preferred(http: &reqwest::Client, video_id: &str, visitor_data: &str, language: &str) -> anyhow::Result<Option<Stream>> {
    let resp = player_with(http, video_id, visitor_data, &IOS_PRODUCER).await?;
    if !has_alternate_audio_language(&resp, language, &[140, 139]) { return Ok(None); }
    pick_audio_lang(&resp, video_id, Want::Aac, "iOS Producer", Some(language)).map(Some)
}

fn pick_audio(resp: &Value, video_id: &str, want: Want, client_label: &str) -> anyhow::Result<Stream> {
    pick_audio_lang(resp, video_id, want, client_label, None)
}

fn pick_audio_lang(resp: &Value, video_id: &str, want: Want, client_label: &str, language: Option<&str>) -> anyhow::Result<Stream> {
    let formats = resp["streamingData"]["adaptiveFormats"].as_array().map(Vec::as_slice).unwrap_or_default();
    let itags: &[u64] = if want == Want::Aac { &[140, 139] } else { &[251, 140, 139] };
    let make_stream = |itag: u64, f: &Value| -> Option<Stream> {
        Some(Stream {
            url: f["url"].as_str()?.to_owned(),
            size: f["contentLength"].as_str()?.parse().ok()?,
            duration_ms: f["approxDurationMs"].as_str().and_then(|d| d.parse().ok()).unwrap_or(0),
            loudness_db: loudness(resp, f),
            opus: itag == 251,
        })
    };
    // Try the desired language across every supported format first: a Turkish AAC
    // dub should win over an English Opus track, not the other way around.
    let preferred = language.and_then(|language| itags.iter().find_map(|&itag| {
        let f = audio_format_in_language(formats, itag, language)?;
        make_stream(itag, f)
    }));
    let selected = if language.is_some() { preferred } else { itags.iter().find_map(|&itag| make_stream(itag, audio_format(formats, itag)?)) };
    selected.ok_or_else(|| anyhow::anyhow!("no audio stream in {client_label} player response for {video_id}"))
}

/// The AAC stream as HLS segments: what plays where YouTube cuts the visionOS player's
/// progressive URLs off at 1 MiB without a PO token (see `hls.rs`).
pub struct HlsStream {
    /// Each segment's start (s) and URL.
    pub segments: Vec<(f64, String)>,
    pub duration_ms: u64,
    pub loudness_db: Option<f32>,
}

/// HLS audio: itag 234, the AAC-LC of itag 140. (233, HE-AAC, needs SBR, which
/// Symphonia's decoder doesn't do.)
pub async fn hls_audio(http: &reqwest::Client, video_id: &str, visitor_data: &str) -> anyhow::Result<HlsStream> {
    hls_audio_for_language(http, video_id, visitor_data, None).await?.ok_or_else(|| anyhow::anyhow!("no HLS audio"))
}

pub async fn hls_audio_preferred(http: &reqwest::Client, video_id: &str, visitor_data: &str, language: &str) -> anyhow::Result<Option<HlsStream>> {
    hls_audio_for_language(http, video_id, visitor_data, Some(language)).await
}

async fn hls_audio_for_language(http: &reqwest::Client, video_id: &str, visitor_data: &str, language: Option<&str>) -> anyhow::Result<Option<HlsStream>> {
    let resp = player(http, video_id, visitor_data).await?;
    if let Some(language) = language
        && !has_alternate_audio_language(&resp, language, &[140]) { return Ok(None); }
    let master_url = resp["streamingData"]["hlsManifestUrl"].as_str().ok_or_else(|| anyhow::anyhow!("no HLS manifest in visionOS player response"))?;
    let get = |url: String| async move {
        let r = http.get(url).header("User-Agent", UA).timeout(std::time::Duration::from_secs(8)).send().await?.error_for_status()?;
        anyhow::Ok(r.text().await?)
    };
    let formats = resp["streamingData"]["adaptiveFormats"].as_array().map(Vec::as_slice).unwrap_or_default();
    let preferred = language.and_then(|lang| audio_format_in_language(formats, 140, lang));
    let aac = preferred.or_else(|| audio_format(formats, 140));
    let track = aac.and_then(|f| f["audioTrack"]["id"].as_str());
    let master = get(master_url.to_owned()).await?;
    let media_url = if preferred.is_some() { hls_audio_playlist_for_track(&master, "234", track, true) } else { hls_audio_playlist(&master, "234", track) }
        .ok_or_else(|| anyhow::anyhow!("no matching AAC audio (234) in the HLS manifest"))?;
    let (segments, listed) = hls_segments(&get(media_url).await?);
    anyhow::ensure!(!segments.is_empty(), "empty HLS audio playlist");
    let duration_ms = aac.and_then(|f| f["approxDurationMs"].as_str()?.parse().ok()).unwrap_or((listed * 1000.0) as u64);
    log::info!("visionOS: {video_id} HLS itag 234 ({} segments)", segments.len());
    Ok(Some(HlsStream { segments, duration_ms, loudness_db: loudness(&resp, aac.unwrap_or(&Value::Null)) }))
}

/// The URI of an HLS master playlist's audio rendition in `group`: the one of `track`
/// (an `audioTrack` id, see [`audio_format`]) when the video has dubs, which the group
/// lists too, and none of them marked default.
fn hls_audio_playlist(master: &str, group: &str, track: Option<&str>) -> Option<String> {
    hls_audio_playlist_for_track(master, group, track, false)
}

fn hls_audio_playlist_for_track(master: &str, group: &str, track: Option<&str>, require_track: bool) -> Option<String> {
    let group = format!("GROUP-ID=\"{group}\"");
    // A rendition without a URI plays from the video variants: of no use here.
    let renditions = || master.lines().filter(|l| l.starts_with("#EXT-X-MEDIA:") && l.contains("TYPE=AUDIO") && l.contains(&group) && l.contains("URI=\""));
    let wanted = track.map(|t| format!("YT-EXT-AUDIO-CONTENT-ID=\"{t}\""));
    let matched = wanted.and_then(|w| renditions().find(|l| l.contains(&w)));
    let l = if require_track { matched? } else { matched.or_else(|| renditions().next())? };
    let uri = &l[l.find("URI=\"")? + 5..];
    Some(uri[..uri.find('"')?].to_owned())
}

/// A media playlist's segments, each one's start (s, the `#EXTINF` durations before it)
/// and URL, and their length in all.
fn hls_segments(media: &str) -> (Vec<(f64, String)>, f64) {
    let (mut out, mut at, mut dur) = (Vec::new(), 0.0, 0.0);
    for line in media.lines().map(str::trim) {
        if let Some(d) = line.strip_prefix("#EXTINF:") {
            dur = d.split(',').next().and_then(|d| d.trim().parse().ok()).unwrap_or(0.0);
        } else if !line.is_empty() && !line.starts_with('#') {
            out.push((at, line.to_owned()));
            at += dur;
            dur = 0.0;
        }
    }
    (out, at)
}

/// Which client resolved a video stream, used for 403/failure fallback ordering.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VideoSource {
    VisionOs,
    WebSignedIn,
    IosProducer,
    VisionOsFresh,
    AndroidVr,
    YtDlp,
}

/// A video's H.264/VP9/AV1 in fragmented MP4.
#[derive(Clone, Debug, PartialEq)]
pub struct VideoStream {
    pub url: String,
    /// User agent of the client that resolved this URL.
    pub user_agent: &'static str,
    pub source: VideoSource,
    pub width: u32,
    pub height: u32,
    /// Last byte of the header.
    pub init_end: u64,
    /// First and last byte of the fragment index (`(0, 0)` means discover `sidx` from header).
    pub index: (u64, u64),
    pub size: u64,
    /// Distinct supported heights offered by this video, descending (e.g. `[2160, 1440, 1080, 720, 480, 360]`).
    pub available_heights: Vec<u32>,
}

fn codec_rank_for_height(mime: &str, allow_av1: bool, allow_vp9: bool) -> Option<(u8, u8)> {
    if !mime.starts_with("video/mp4") {
        return None;
    }
    if mime.contains("avc1") {
        // Prefer H.264 for <=1080p (fastest decode), still supported at any height if present.
        Some((3, 1))
    } else if allow_vp9 && (mime.contains("vp09") || mime.contains("vp9")) {
        Some((2, 3))
    } else if allow_av1 && mime.contains("av01") {
        Some((1, 2))
    } else {
        None
    }
}

/// Pick the best MP4 video format object (allowing either direct `url` or `signatureCipher`),
/// returning the format JSON along with distinct available heights descending.
pub(crate) fn pick_video_value(formats: &[Value], max_height: u64, allow_av1: bool, allow_vp9: bool) -> Option<(&Value, Vec<u32>)> {
    let range = |v: &Value| Some((v["start"].as_str()?.parse::<u64>().ok()?, v["end"].as_str()?.parse::<u64>().ok()?));
    let usable: Vec<(&Value, u32, (u8, u8))> = formats
        .iter()
        .filter_map(|f| {
            let mime = f["mimeType"].as_str()?;
            let ranks = codec_rank_for_height(mime, allow_av1, allow_vp9)?;
            let h = f["height"].as_u64()? as u32;
            if !f["url"].is_string() && !f["signatureCipher"].is_string() {
                return None;
            }
            let _ = range(&f["initRange"])?;
            let _ = range(&f["indexRange"])?;
            Some((f, h, ranks))
        })
        .collect();
    if usable.is_empty() {
        return None;
    }
    let mut available_heights: Vec<u32> = usable.iter().map(|(_, h, _)| *h).collect();
    available_heights.sort_unstable_by(|a, b| b.cmp(a));
    available_heights.dedup();

    let (chosen, _, _) = usable
        .into_iter()
        .filter(|(_, h, _)| max_height == 0 || (*h as u64) <= max_height)
        .max_by_key(|(f, h, ranks)| {
            let crank = if *h <= 1080 { ranks.0 } else { ranks.1 };
            (*h as u64, crank, std::cmp::Reverse(f["fps"].as_u64()))
        })?;
    Some((chosen, available_heights))
}

/// The best of `formats` at most `max_height` tall (0 = uncapped), supporting H.264 plus
/// hardware/WMF AV1 & VP9 for 2K/4K/8K playback when available.
fn pick_video_with_codecs(formats: &[Value], max_height: u64, allow_av1: bool, allow_vp9: bool) -> Option<VideoStream> {
    let range = |v: &Value| Some((v["start"].as_str()?.parse().ok()?, v["end"].as_str()?.parse().ok()?));
    let direct: Vec<Value> = formats.iter().filter(|f| f["url"].is_string()).cloned().collect();
    let (chosen, available_heights) = pick_video_value(&direct, max_height, allow_av1, allow_vp9)?;
    let (_, init_end) = range(&chosen["initRange"])?;
    let size = chosen["contentLength"].as_str().and_then(|s| s.parse().ok()).unwrap_or(0);
    Some(VideoStream {
        url: chosen["url"].as_str()?.to_owned(),
        user_agent: UA,
        source: VideoSource::VisionOs,
        width: chosen["width"].as_u64()? as u32,
        height: chosen["height"].as_u64()? as u32,
        init_end,
        index: range(&chosen["indexRange"])?,
        size,
        available_heights,
    })
}

fn pick_video(formats: &[Value], max_height: u64) -> Option<VideoStream> {
    pick_video_with_codecs(formats, max_height, crate::video::supports_av1(), crate::video::supports_vp9())
}

pub async fn video_stream_from(http: &reqwest::Client, video_id: &str, visitor_data: &str, max_height: u64, source: VideoSource) -> anyhow::Result<VideoStream> {
    let client = match source {
        VideoSource::VisionOs | VideoSource::VisionOsFresh => &VISIONOS,
        VideoSource::IosProducer => &IOS_PRODUCER,
        VideoSource::AndroidVr => &ANDROID_VR,
        VideoSource::WebSignedIn | VideoSource::YtDlp => anyhow::bail!("{source:?} is not an innertube video client"),
    };
    let resp = player_with(http, video_id, visitor_data, client).await?;
    let formats = resp["streamingData"]["adaptiveFormats"].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut stream = pick_video(formats, max_height)
        .ok_or_else(|| anyhow::anyhow!("no supported MP4 video in {} player response", client.name))?;
    stream.user_agent = client.ua;
    stream.source = source;
    Ok(stream)
}

pub async fn video_stream(http: &reqwest::Client, video_id: &str, visitor_data: &str, max_height: u64) -> anyhow::Result<VideoStream> {
    let mut last_err = None;
    for source in [VideoSource::VisionOs, VideoSource::IosProducer, VideoSource::AndroidVr] {
        match video_stream_from(http, video_id, visitor_data, max_height, source).await {
            Ok(stream) => return Ok(stream),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("no supported video stream available")))
}

pub async fn progressive_mp4(http: &reqwest::Client, video_id: &str, visitor_data: &str) -> anyhow::Result<(String, u64)> {
    let resp = player(http, video_id, visitor_data).await?;
    let formats = resp["streamingData"]["formats"].as_array().map(Vec::as_slice).unwrap_or_default();
    formats
        .iter()
        .filter(|f| f["mimeType"].as_str().is_some_and(|m| m.starts_with("video/mp4")))
        .max_by_key(|f| f["height"].as_u64())
        .and_then(|f| {
            let url = f["url"].as_str()?.to_owned();
            let size = f["contentLength"].as_str().and_then(|s| s.parse().ok()).unwrap_or(0);
            Some((url, size))
        })
        .ok_or_else(|| anyhow::anyhow!("no progressive MP4 stream found"))
}

/// A client the player is asked as, with the profile yt-dlp uses for it
/// (`yt_dlp/extractor/youtube/_base.py`).
struct Client {
    name: &'static str,
    /// `X-YouTube-Client-Name`.
    id: &'static str,
    version: &'static str,
    ua: &'static str,
    make: &'static str,
    model: &'static str,
    os: &'static str,
    os_version: &'static str,
}

const VISIONOS: Client = Client { name: "VISIONOS", id: "101", version: "1.02", ua: UA, make: "Apple", model: "RealityDevice17,1", os: "visionOS", os_version: "26.5.23O471" };

/// What plays Made for Kids songs, which visionOS says aren't available (#497): direct
/// AAC files, with no PO token or cipher.
const IOS_PRODUCER: Client = Client { name: "IOS_PRODUCER", id: "92", version: "0.147.945", ua: IOS_PRODUCER_UA, make: "Apple", model: "iPhone16,2", os: "iPhone", os_version: "18.3.2.22D82" };

const ANDROID_VR: Client = Client { name: "ANDROID_VR", id: "28", version: "1.61.48", ua: ANDROID_VR_UA, make: "Oculus", model: "Quest 3", os: "Android", os_version: "12L" };

async fn player(http: &reqwest::Client, video_id: &str, visitor_data: &str) -> anyhow::Result<Value> {
    player_with(http, video_id, visitor_data, &VISIONOS).await
}

async fn player_with(http: &reqwest::Client, video_id: &str, visitor_data: &str, client: &Client) -> anyhow::Result<Value> {
    let body = json!({
        "context": {"client": {
            "clientName": client.name,
            "clientVersion": client.version,
            "deviceMake": client.make,
            "deviceModel": client.model,
            "userAgent": client.ua,
            "osName": client.os,
            "osVersion": client.os_version,
            // English: why a song can't play is matched as English text (`ui::responses`).
            "hl": ENGLISH.hl,
            "gl": ENGLISH.gl,
            "visitorData": visitor_data,
        }},
        "videoId": video_id,
        "contentCheckOk": true,
        "racyCheckOk": true,
    });
    let resp: Value = http
        .post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
        .header("User-Agent", client.ua)
        .header("X-YouTube-Client-Name", client.id)
        .header("X-YouTube-Client-Version", client.version)
        .header("X-Goog-Visitor-Id", visitor_data)
        .header("Origin", "https://www.youtube.com")
        .timeout(std::time::Duration::from_secs(8))
        .json(&body)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let status = &resp["playabilityStatus"];
    if status["status"] != "OK" {
        return Err(Refused {
            status: status["status"].as_str().unwrap_or("UNPLAYABLE").to_owned(),
            reason: status["reason"].as_str().unwrap_or("no reason given").to_owned(),
        }
        .into());
    }
    Ok(resp)
}

/// The player's `playabilityStatus` when it won't play the video: `status` is
/// LOGIN_REQUIRED, UNPLAYABLE, ERROR and so on, `reason` the words it gives.
#[derive(Debug)]
pub struct Refused {
    pub status: String,
    pub reason: String,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.status, self.reason)
    }
}

impl std::error::Error for Refused {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hls_audio_rendition_and_segments() {
        let master = "#EXTM3U\n\
            #EXT-X-MEDIA:URI=\"https://m/itag/233/index.m3u8\",TYPE=AUDIO,GROUP-ID=\"233\",NAME=\"Default\"\n\
            #EXT-X-MEDIA:URI=\"https://m/itag/234/index.m3u8\",TYPE=AUDIO,GROUP-ID=\"234\",NAME=\"Default\",DEFAULT=YES\n\
            #EXT-X-STREAM-INF:BANDWIDTH=149344,CODECS=\"avc1.4D400C,mp4a.40.2\",AUDIO=\"234\"\n\
            https://m/video.m3u8\n";
        assert_eq!(hls_audio_playlist(master, "234", None).as_deref(), Some("https://m/itag/234/index.m3u8"));
        // A track the manifest doesn't name: the group's first.
        assert_eq!(hls_audio_playlist(master, "234", Some("en.4")).as_deref(), Some("https://m/itag/234/index.m3u8"));
        assert_eq!(hls_audio_playlist(master, "140", None), None);
        let media = "#EXTM3U\n#EXT-X-TARGETDURATION:7\n#EXTINF:7.0,\nhttps://s/0\n#EXTINF:7.0,\nhttps://s/1\n#EXTINF:5.04,\nhttps://s/2\n#EXT-X-ENDLIST\n";
        assert_eq!(hls_segments(media), (vec![(0.0, "https://s/0".to_owned()), (7.0, "https://s/1".to_owned()), (14.0, "https://s/2".to_owned())], 19.04));
        // A duration that doesn't read counts as 0 s: the song still plays.
        let odd = "#EXTM3U\n#EXTINF:7.0,\nhttps://s/0\n#EXTINF:abc,\nhttps://s/1\n#EXTINF:5.0,\nhttps://s/2\n#EXT-X-ENDLIST\n";
        assert_eq!(hls_segments(odd), (vec![(0.0, "https://s/0".to_owned()), (7.0, "https://s/1".to_owned()), (7.0, "https://s/2".to_owned())], 12.0));
    }

    #[test]
    fn video_is_the_tallest_h264_within_the_limit() {
        let format = |itag: u64, mime: &str, height: u64| json!({"itag": itag, "mimeType": mime, "height": height, "width": height * 16 / 9, "url": format!("u{itag}"), "initRange": {"start": "0", "end": "740"}, "indexRange": {"start": "741", "end": "2000"}});
        let formats = [format(137, "video/mp4; codecs=\"avc1.640028\"", 1080), format(136, "video/mp4; codecs=\"avc1.4D401F\"", 720), format(135, "video/mp4; codecs=\"avc1.4D401E\"", 480), format(247, "video/webm; codecs=\"vp9\"", 720), format(398, "video/mp4; codecs=\"av01.0.05M.08\"", 720)];
        let v = pick_video_with_codecs(&formats, 720, false, false).unwrap();
        assert_eq!((v.url.as_str(), v.height, v.init_end, v.index), ("u136", 720, 740, (741, 2000)));
        assert_eq!(pick_video_with_codecs(&formats, 480, false, false).unwrap().url, "u135");
        assert_eq!(pick_video_with_codecs(&formats, 100, false, false), None);
        assert_eq!(pick_video_with_codecs(&formats[3..], 1080, false, false), None);
        // The 30 fps one of the same height, whichever comes first.
        let at = |itag: u64, fps: u64| {
            let mut f = format(itag, "video/mp4; codecs=\"avc1.4D401F\"", 720);
            f["fps"] = json!(fps);
            f
        };
        assert_eq!(pick_video_with_codecs(&[at(298, 60), at(136, 30)], 720, false, false).unwrap().url, "u136");
        assert_eq!(pick_video_with_codecs(&[at(136, 30), at(298, 60)], 720, false, false).unwrap().url, "u136");
    }

    #[test]
    fn pick_video_supports_4k_8k_av1_and_lists_all_heights() {
        let format = |itag: u64, mime: &str, height: u64| json!({"itag": itag, "mimeType": mime, "height": height, "width": height * 16 / 9, "url": format!("u{itag}"), "initRange": {"start": "0", "end": "740"}, "indexRange": {"start": "741", "end": "2000"}});
        let formats = [
            format(402, "video/mp4; codecs=\"av01.0.17M.08\"", 4320),
            format(401, "video/mp4; codecs=\"av01.0.12M.08\"", 2160),
            format(400, "video/mp4; codecs=\"av01.0.12M.08\"", 1440),
            format(137, "video/mp4; codecs=\"avc1.640028\"", 1080),
            format(398, "video/mp4; codecs=\"av01.0.05M.08\"", 720),
            format(136, "video/mp4; codecs=\"avc1.4D401F\"", 720),
        ];
        let v4k = pick_video_with_codecs(&formats, 2160, true, false).unwrap();
        assert_eq!(v4k.url, "u401");
        assert_eq!(v4k.height, 2160);
        assert_eq!(v4k.available_heights, vec![4320, 2160, 1440, 1080, 720]);

        // Uncapped (0) picks highest available (8K 4320p)
        let v8k = pick_video_with_codecs(&formats, 0, true, false).unwrap();
        assert_eq!(v8k.height, 4320);

        // At <=1080p, prefers H.264 over AV1 when both exist at 720p
        let v720 = pick_video_with_codecs(&formats, 720, true, false).unwrap();
        assert_eq!(v720.url, "u136");
    }

    #[test]
    fn a_dubbed_videos_hls_plays_its_own_track() {
        // Shaped as a dubbed video's manifest has it (0e3GPea1Tyg): the dubs first, none default.
        let master = "#EXTM3U\n\
            #EXT-X-MEDIA:URI=\"https://m/234/ar\",TYPE=AUDIO,GROUP-ID=\"234\",LANGUAGE=\"ar\",NAME=\"Arabic - dubbed\",YT-EXT-AUDIO-CONTENT-ID=\"ar.3\",DEFAULT=NO\n\
            #EXT-X-MEDIA:URI=\"https://m/234/en\",TYPE=AUDIO,GROUP-ID=\"234\",LANGUAGE=\"en-US\",NAME=\"American English - original\",YT-EXT-AUDIO-CONTENT-ID=\"en-US.4\",DEFAULT=NO\n";
        assert_eq!(hls_audio_playlist(master, "234", Some("en-US.4")).as_deref(), Some("https://m/234/en"));
        assert_eq!(hls_audio_playlist_for_track(master, "234", Some("tr.1"), true), None);
        assert_eq!(hls_audio_playlist(master, "234", None).as_deref(), Some("https://m/234/ar"));
        // One without a URI, first: skipped.
        let uriless = format!("#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"234\",NAME=\"Muxed\"\n{master}");
        assert_eq!(hls_audio_playlist(&uriless, "234", None).as_deref(), Some("https://m/234/ar"));
    }

    #[test]
    fn a_dubbed_video_plays_its_original_track() {
        // xtags as YouTube sends them for 0e3GPea1Tyg: acont=dubbed:lang=ar, acont=original:lang=en-US.
        let (dub, original) = ("Cg8KBWFjb250EgZkdWJiZWQKCgoEbGFuZxICYXI", "ChEKBWFjb250EghvcmlnaW5hbAoNCgRsYW5nEgVlbi1VUw");
        assert!(is_original(original) && !is_original(dub) && !is_original("not base64!"));
        let f = |itag: u64, xtags: Option<&str>, id: &str, default: bool| {
            let mut f = json!({"itag": itag, "url": format!("https://a/{itag}/{id}"), "audioTrack": {"id": id, "audioIsDefault": default}});
            if let Some(x) = xtags {
                f["xtags"] = json!(x);
            }
            f
        };
        let dubbed = [f(140, Some(dub), "ar.3", false), f(140, Some(original), "en-US.4", true), f(251, Some(dub), "ar.3", true), f(251, Some(original), "en-US.4", false)];
        assert_eq!(audio_format(&dubbed, 140).unwrap()["url"], "https://a/140/en-US.4");
        // The original even where a dub is marked default.
        assert_eq!(audio_format(&dubbed, 251).unwrap()["url"], "https://a/251/en-US.4");
        // Without xtags, the default track.
        let untagged = [f(140, None, "ar.3", false), f(140, None, "en.4", true)];
        assert_eq!(audio_format(&untagged, 140).unwrap()["url"], "https://a/140/en.4");
        // Plain-text xtags and English auto-dub marked default (hl=en) still pick the Turkish original.
        let plain_xtags = [
            f(251, Some("acont=dubbed-auto:lang=en"), "en-US.3", true),
            f(251, Some("acont=original:lang=tr"), "tr.4", false),
        ];
        assert_eq!(audio_format(&plain_xtags, 251).unwrap()["url"], "https://a/251/tr.4");
        // Untagged Turkish original (.4) beats English auto-dub (.3) even when English is audioIsDefault=true.
        let auto_dub_default = [
            json!({"itag": 140, "url": "https://a/140/en-US.3", "audioTrack": {"id": "en-US.3", "displayName": "English (US) auto-dubbed", "audioIsDefault": true}}),
            json!({"itag": 140, "url": "https://a/140/tr.4", "audioTrack": {"id": "tr.4", "displayName": "Turkish original", "audioIsDefault": false}}),
        ];
        assert_eq!(audio_format(&auto_dub_default, 140).unwrap()["url"], "https://a/140/tr.4");
        // A song with one track: its only format, as before.
        let song = [json!({"itag": 140, "url": "https://a/140"})];
        assert_eq!(audio_format(&song, 140).unwrap()["url"], "https://a/140");
        assert_eq!(audio_format(&song, 251), None);
    }

    #[test]
    fn preferred_video_audio_chooses_language_before_format_and_falls_back() {
        let fmt = |itag, id: &str| json!({"itag":itag, "url":format!("https://a/{id}"), "contentLength":"100", "audioTrack":{"id":id, "audioIsDefault":id.starts_with("en")}});
        let resp = json!({"streamingData":{"adaptiveFormats":[fmt(251,"en-US.4"),fmt(140,"tr-TR.3"),fmt(140,"en-US.4")]}});
        assert!(has_alternate_audio_language(&resp, "tr", &[251, 140]));
        assert!(!has_alternate_audio_language(&resp, "de", &[251, 140]));
        assert!(!has_alternate_audio_language(&resp, "en", &[251, 140]));
        let tr = pick_audio_lang(&resp, "test", Want::Play, "test", Some("tr")).unwrap();
        assert_eq!(tr.url, "https://a/tr-TR.3");
        assert!(!tr.opus);
        assert!(pick_audio_lang(&resp, "test", Want::Play, "test", Some("de")).is_err());
        let original = pick_audio(&resp, "test", Want::Play, "test").unwrap();
        assert!(original.opus);
    }

    #[test]
    fn english_locale_never_forces_english_dub_over_turkish_original() {
        let resp = json!({"streamingData":{"adaptiveFormats":[
            {"itag":140, "url":"https://a/140/en-US.3", "contentLength":"100", "xtags":"acont=dubbed:lang=en", "audioTrack":{"id":"en-US.3", "displayName":"English (US)", "audioIsDefault":true}},
            {"itag":140, "url":"https://a/140/en-auto.3", "contentLength":"100", "xtags":"acont=dubbed-auto:lang=en", "audioTrack":{"id":"en.3", "displayName":"English auto-dubbed", "audioIsDefault":false}},
            {"itag":140, "url":"https://a/140/tr.4", "contentLength":"100", "xtags":"acont=original:lang=tr", "audioTrack":{"id":"tr.4", "displayName":"Turkish original", "audioIsDefault":false}}
        ]}});
        assert!(!has_alternate_audio_language(&resp, "en", &[140]));
        assert!(pick_audio_lang(&resp, "test", Want::Play, "test", Some("en")).is_err());
        let tr = pick_audio_lang(&resp, "test", Want::Play, "test", Some("tr")).unwrap();
        assert_eq!(tr.url, "https://a/140/tr.4");
    }

    #[test]
    fn pick_audio_prefers_opus_then_aac() {
        let resp = json!({
            "streamingData": {
                "adaptiveFormats": [
                    {"itag": 139, "url": "https://a/139", "contentLength": "1126625", "approxDurationMs": "182000"},
                    {"itag": 251, "url": "https://a/251", "contentLength": "2200000", "approxDurationMs": "182000"}
                ]
            }
        });
        let opus = pick_audio(&resp, "seTbuUPzwFw", Want::Play, "visionOS").unwrap();
        assert_eq!((opus.url.as_str(), opus.size, opus.opus), ("https://a/251", 2_200_000, true));
        let aac = pick_audio(&resp, "seTbuUPzwFw", Want::Aac, "iOS Producer").unwrap();
        assert_eq!((aac.url.as_str(), aac.size, aac.opus), ("https://a/139", 1_126_625, false));
    }

    #[test]
    fn pick_video_value_selects_signature_cipher_format() {
        let formats = [
            json!({
                "mimeType": "video/mp4; codecs=\"avc1.640028\"",
                "width": 1920,
                "height": 1080,
                "fps": 60,
                "signatureCipher": "s=abc&sp=sig&url=https://example.com/1080",
                "initRange": {"start": "0", "end": "700"},
                "indexRange": {"start": "701", "end": "1200"}
            }),
            json!({
                "mimeType": "video/mp4; codecs=\"av01.0.12M.08\"",
                "width": 3840,
                "height": 2160,
                "fps": 60,
                "signatureCipher": "s=def&sp=sig&url=https://example.com/2160",
                "initRange": {"start": "0", "end": "700"},
                "indexRange": {"start": "701", "end": "1200"}
            }),
        ];
        let (picked, heights) = pick_video_value(&formats, 2160, true, false).unwrap();
        assert_eq!(picked["height"].as_u64(), Some(2160));
        assert_eq!(heights, vec![2160, 1080]);
    }
}
