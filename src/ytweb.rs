//! Native YouTube (`www.youtube.com`) InnerTube `WEB` client: Home, Subscriptions,
//! Library (History / Watch Later / Liked / Playlists), Full YouTube Search, Channel
//! pages, and Watch (`next`) metadata + Up Next recommendations.
//!
//! Reuses `ytmapi::Api`'s Google session (`webmusic::Session::sign(..., ORIGIN)`)
//! and `proxy::http()`. Parsed `YtVideo` items convert directly to `model::Track` so
//! existing audio, OpenH264 video (`video.rs`), Queue, and SponsorBlock pipelines work
//! unchanged.

use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::model::{Link, Thumb, Track};
use crate::translate::Client as TranslateClient;
use crate::webmusic;
use crate::ytmapi::Api;

const ORIGIN: &str = "https://www.youtube.com";
const CONSENT: &str = "SOCS=CAISAiAD";
const WEB_CLIENT_VERSION: &str = "2.20260401.00.00";

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, Default)]
pub enum YtSearchFilter {
    #[default]
    All,
    Videos,
    Channels,
    Playlists,
}

impl YtSearchFilter {
    pub const ALL: [Self; 4] = [Self::All, Self::Videos, Self::Channels, Self::Playlists];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => crate::tr!("yt-search-all"),
            Self::Videos => crate::tr!("nav-videos"),
            Self::Channels => crate::tr!("yt-channels"),
            Self::Playlists => crate::tr!("nav-playlists"),
        }
    }

    fn params(self) -> Option<&'static str> {
        match self {
            Self::All => None,
            Self::Videos => Some("EgIQAQ%3D%3D"),
            Self::Channels => Some("EgIQAg%3D%3D"),
            Self::Playlists => Some("EgIQAw%3D%3D"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum YtLibKind {
    History,
    WatchLater,
    Liked,
    Playlists,
}

#[derive(Clone, Debug, PartialEq)]
pub struct YtVideo {
    pub id: String,
    pub title: String,
    pub channel: String,
    pub channel_id: Option<String>,
    pub thumbs: Vec<Thumb>,
    pub duration: Option<String>,
    pub duration_secs: Option<u32>,
    pub views: Option<String>,
    pub published: Option<String>,
    pub is_live: bool,
    pub watched_ratio: Option<f32>,
}

impl YtVideo {
    pub fn into_track(&self) -> Track {
        let thumbs = if self.thumbs.is_empty() && !self.id.is_empty() {
            vec![Thumb {
                url: format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", self.id),
                width: 480,
                height: 360,
            }]
        } else {
            self.thumbs.clone()
        };
        Track {
            id: self.id.clone(),
            title: self.title.clone(),
            artists: if self.channel.is_empty() {
                Vec::new()
            } else {
                vec![Link {
                    name: self.channel.clone(),
                    id: self.channel_id.clone(),
                }]
            },
            album: None,
            duration: self.duration_secs,
            thumbs,
            track_nr: None,
            plays: None,
            music_video: false,
            video: true,
            explicit: false,
            stands_for: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct YtChannelItem {
    pub id: String,
    pub name: String,
    pub thumb: Option<String>,
    pub subs: Option<String>,
    pub handle: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct YtPlaylistItem {
    pub id: String,
    pub title: String,
    pub channel: Option<String>,
    pub thumb: Option<String>,
    pub count: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct YtHomeChip {
    pub label: String,
    pub params: Option<String>,
    pub selected: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct YtFeedPage {
    pub videos: Vec<YtVideo>,
    pub shorts: Vec<YtVideo>,
    pub channels: Vec<YtChannelItem>,
    pub chips: Vec<YtHomeChip>,
    pub continuation: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct YtShortsPage {
    pub shorts: Vec<YtVideo>,
    pub continuation: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct YtSearchPage {
    pub videos: Vec<YtVideo>,
    pub channels: Vec<YtChannelItem>,
    pub playlists: Vec<YtPlaylistItem>,
    pub continuation: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, Default)]
pub enum YtChannelTab {
    #[default]
    Videos,
    Shorts,
    Live,
    Playlists,
}

impl YtChannelTab {
    pub const ALL: [Self; 4] = [Self::Videos, Self::Shorts, Self::Live, Self::Playlists];

    pub fn label(self) -> &'static str {
        match self {
            Self::Videos => crate::tr!("nav-videos"),
            Self::Shorts => "Shorts",
            Self::Live => crate::tr!("yt-live"),
            Self::Playlists => crate::tr!("nav-playlists"),
        }
    }

    pub fn params(self) -> &'static str {
        match self {
            Self::Videos => "EgZ2aWRlb3PyBgQKAjoA",
            Self::Shorts => "EgZzaG9ydHPyBgUKA5oBAA%3D%3D",
            Self::Live => "EgdzdHJlYW1z8gYECgJ6AA%3D%3D",
            Self::Playlists => "EglwbGF5bGlzdHPyBgQKAkIA",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct YtChannelPage {
    pub id: String,
    pub tab: YtChannelTab,
    pub name: String,
    pub handle: Option<String>,
    pub subs: Option<String>,
    pub subscribed: Option<bool>,
    pub description: Option<String>,
    pub avatar: Option<String>,
    pub banner: Option<String>,
    pub videos: Vec<YtVideo>,
    pub shorts: Vec<YtVideo>,
    pub playlists: Vec<YtPlaylistItem>,
    pub continuation: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct YtChapter {
    pub start_secs: u32,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct YtCaptionTrack {
    pub base_url: String,
    pub language_code: String,
    pub name: String,
    pub is_auto: bool,
    pub is_translatable: bool,
    pub vss_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct YtTranslationLang {
    pub code: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct YtCaptionsInfo {
    pub tracks: Vec<YtCaptionTrack>,
    pub translation_langs: Vec<YtTranslationLang>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct YtCaptionCue {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct YtAskCommand {
    pub continuation: String,
    pub click_tracking_params: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct YtAskSuggestion {
    pub label: String,
    pub continuation: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct YtAskMessage {
    pub is_user: bool,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct YtAskBootstrap {
    pub panel_continuation: Option<String>,
    pub free_text_cmd: Option<YtAskCommand>,
    pub suggestions: Vec<YtAskSuggestion>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct YtAskResponse {
    pub messages: Vec<String>,
    pub suggestions: Vec<YtAskSuggestion>,
    pub free_text_cmd: Option<YtAskCommand>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct YtWatchData {
    pub video: Option<YtVideo>,
    pub description: String,
    pub likes: Option<String>,
    pub views: Option<String>,
    pub date: Option<String>,
    pub subs: Option<String>,
    pub subscribed: Option<bool>,
    pub channel_avatar: Option<String>,
    pub chapters: Vec<YtChapter>,
    pub related: Vec<YtVideo>,
    pub ask: Option<YtAskBootstrap>,
}

async fn post(api: &Api, endpoint: &str, mut body: Value, use_auth: bool) -> anyhow::Result<Value> {
    let loc = api.locale();
    let (tz_name, tz_offset) = api.timezone();
    body["context"] = json!({
        "client": {
            "clientName": "WEB",
            "clientVersion": WEB_CLIENT_VERSION,
            "hl": loc.hl,
            "gl": loc.gl,
            "timeZone": tz_name,
            "utcOffsetMinutes": tz_offset,
        }
    });
    let accept_lang = if loc.hl.eq_ignore_ascii_case("en") {
        "en-US,en;q=0.9".to_owned()
    } else {
        format!("{}-{}, {};q=0.9", loc.hl, loc.gl, loc.hl)
    };
    let url = format!("{ORIGIN}/youtubei/v1/{endpoint}?prettyPrint=false");
    let http = crate::proxy::http();
    let mut req = http
        .post(&url)
        .query(&[("hl", loc.hl), ("gl", loc.gl)])
        .header(reqwest::header::ACCEPT_LANGUAGE, accept_lang)
        .header("User-Agent", webmusic::UA)
        .header("Origin", ORIGIN)
        .header("Referer", format!("{ORIGIN}/"))
        .header("X-YouTube-Client-Name", "1")
        .header("X-YouTube-Client-Version", WEB_CLIENT_VERSION)
        .timeout(Duration::from_secs(12))
        .json(&body);

    let session = if use_auth { api.account() } else { None };
    if let Some(ref s) = session {
        req = s.sign_with_locale(req, ORIGIN, loc.hl, loc.gl)?;
    } else {
        req = req.header("Cookie", format!("{CONSENT}; PREF=hl={}&gl={}", loc.hl, loc.gl));
    }

    let resp = req.send().await?;
    let status = resp.status();
    if let Some(ref s) = session {
        let set_cookies: Vec<String> = resp
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok().map(str::to_owned))
            .collect();
        if !set_cookies.is_empty() {
            api.keep(s, set_cookies.iter().map(String::as_str));
        }
    }
    if !status.is_success() {
        let text = resp.text().await.unwrap_or_default();
        anyhow::bail!("youtube {endpoint} HTTP {}: {}", status.as_u16(), &text[..text.len().min(200)]);
    }
    Ok(resp.json().await?)
}

pub async fn home(api: &Api, params: Option<&str>, continuation: Option<&str>, prev_ids: &[String]) -> anyhow::Result<YtFeedPage> {
    let body = match (continuation, params) {
        (Some(c), _) => json!({ "continuation": c }),
        (None, Some(p)) if !p.is_empty() => json!({ "browseId": "FEwhat_to_watch", "params": p }),
        (None, _) => json!({ "browseId": "FEwhat_to_watch" }),
    };
    let v = post(api, "browse", body, true).await?;
    let mut feed = parse_feed(&v);
    if continuation.is_none() && !prev_ids.is_empty() {
        let top: Vec<&str> = feed.videos.iter().take(4).map(|x| x.id.as_str()).collect();
        let same_top = !top.is_empty() && top.iter().all(|id| prev_ids.iter().any(|p| p == id));
        if same_top && let Some(next_tok) = feed.continuation.take() {
            if let Ok(v2) = post(api, "browse", json!({ "continuation": next_tok }), true).await {
                let mut f2 = parse_feed(&v2);
                if !f2.videos.is_empty() {
                    if f2.chips.is_empty() {
                        f2.chips = feed.chips;
                    }
                    if f2.shorts.is_empty() {
                        f2.shorts = feed.shorts;
                    }
                    feed = f2;
                } else {
                    feed.continuation = f2.continuation;
                }
            }
        }
    }
    // Anonymous FEwhat_to_watch has no watch history and returns empty: fall back to popular videos.
    if continuation.is_none() && feed.videos.is_empty() && params.is_none() {
        let q = if api.locale().gl.eq_ignore_ascii_case("TR") { "trend videolar" } else { "popular videos" };
        if let Ok(sr) = search(api, q, YtSearchFilter::Videos, None).await {
            feed.videos = sr.videos;
            feed.continuation = sr.continuation;
        }
    }
    Ok(feed)
}

pub async fn subscriptions(api: &Api, continuation: Option<&str>) -> anyhow::Result<YtFeedPage> {
    anyhow::ensure!(api.account().is_some(), crate::tr!("yt-err-subs-sign-in"));
    if let Some(c) = continuation {
        let v = post(api, "browse", json!({ "continuation": c }), true).await?;
        return Ok(parse_feed(&v));
    }
    let (subs_res, channels_res, guide_res) = tokio::join!(
        post(api, "browse", json!({ "browseId": "FEsubscriptions" }), true),
        post(api, "browse", json!({ "browseId": "FEchannels" }), true),
        post(api, "guide", json!({}), true),
    );
    let subs_v = subs_res?;
    let mut feed = parse_feed(&subs_v);
    let mut channels = Vec::new();
    let mut seen = HashSet::new();
    if let Ok(ch_v) = channels_res {
        collect_subscribed_channels(&ch_v, &mut channels, &mut seen);
    }
    if let Ok(g_v) = guide_res {
        collect_subscribed_channels(&g_v, &mut channels, &mut seen);
    }
    collect_subscribed_channels(&subs_v, &mut channels, &mut seen);
    feed.channels = channels;
    Ok(feed)
}

pub async fn history(api: &Api, continuation: Option<&str>) -> anyhow::Result<YtFeedPage> {
    anyhow::ensure!(api.account().is_some(), crate::tr!("yt-err-history-sign-in"));
    let body = match continuation {
        Some(c) => json!({ "continuation": c }),
        None => json!({ "browseId": "FEhistory" }),
    };
    let v = post(api, "browse", body, true).await?;
    Ok(parse_feed(&v))
}

pub async fn playlist_videos(api: &Api, browse_id: &str, continuation: Option<&str>) -> anyhow::Result<YtFeedPage> {
    let normalized = if browse_id.starts_with("VL") || browse_id.starts_with("FE") {
        browse_id.to_owned()
    } else {
        format!("VL{browse_id}")
    };
    let body = match continuation {
        Some(c) => json!({ "continuation": c }),
        None => json!({ "browseId": normalized }),
    };
    let v = post(api, "browse", body, true).await?;
    Ok(parse_feed(&v))
}

pub async fn playlist_collection(api: &Api, playlist_id: &str) -> anyhow::Result<crate::backend::Collection> {
    let clean_id = playlist_id.strip_prefix("VL").unwrap_or(playlist_id);
    let normalized = if playlist_id.starts_with("VL") || playlist_id.starts_with("FE") {
        playlist_id.to_owned()
    } else {
        format!("VL{playlist_id}")
    };
    let v = post(api, "browse", json!({ "browseId": normalized }), true).await?;
    let mut page = parse_feed(&v);
    let mut tracks: Vec<Track> = page.videos.iter().map(YtVideo::into_track).collect();
    // Follow up to 3 continuation pages so large playlists load more than the first page.
    for _ in 0..3 {
        let Some(cont) = page.continuation.take() else { break };
        let Ok(next_v) = post(api, "browse", json!({ "continuation": cont }), true).await else { break };
        page = parse_feed(&next_v);
        if page.videos.is_empty() {
            break;
        }
        for vid in &page.videos {
            if !tracks.iter().any(|t| t.id == vid.id) {
                tracks.push(vid.into_track());
            }
        }
    }
    let meta = &v["metadata"]["playlistMetadataRenderer"];
    let hdr = &v["header"]["playlistHeaderRenderer"];
    let page_hdr = &v["header"]["pageHeaderRenderer"];
    let title = meta["title"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| non_empty_text(&hdr["title"]))
        .or_else(|| page_hdr["pageTitle"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned))
        .unwrap_or_else(|| clean_id.to_owned());
    let subtitle = non_empty_text(&hdr["ownerText"]).unwrap_or_default();
    let description = meta["description"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| non_empty_text(&hdr["descriptionText"]));
    let mut thumbs = thumbs_of(&hdr["playlistHeaderBanner"]["heroPlaylistThumbnailRenderer"]["thumbnail"]);
    if thumbs.is_empty() {
        thumbs = tracks.first().map(|t| t.thumbs.clone()).unwrap_or_default();
    }
    let count = hdr["numVideosText"]
        .as_object()
        .and_then(|_| non_empty_text(&hdr["numVideosText"]))
        .and_then(|s| s.chars().filter(|c| c.is_ascii_digit()).collect::<String>().parse::<u64>().ok())
        .or_else(|| Some(tracks.len() as u64));
    let set_ids = vec![None; tracks.len()];
    Ok(crate::backend::Collection {
        id: clean_id.to_owned(),
        is_album: false,
        save_id: None,
        mix: None,
        title,
        subtitle,
        artists: Vec::new(),
        description,
        thumbs,
        tracks,
        album_credit_videos: Vec::new(),
        set_ids,
        count,
        owned: false,
        sorts: Vec::new(),
    })
}

pub async fn user_playlists(api: &Api) -> anyhow::Result<Vec<YtPlaylistItem>> {
    anyhow::ensure!(api.account().is_some(), crate::tr!("yt-err-playlists-sign-in"));
    let mut playlists = Vec::new();
    let mut seen = HashSet::new();
    let mut last_err = None;
    for browse_id in ["FEplaylist_aggregation", "FElibrary"] {
        match post(api, "browse", json!({ "browseId": browse_id }), true).await {
            Ok(v) => {
                collect_playlists(&v, &mut playlists, &mut seen);
                if !playlists.is_empty() {
                    return Ok(playlists);
                }
            }
            Err(e) => last_err = Some(e),
        }
    }
    // Final fallback: YouTube's sidebar guide lists the user's created/saved playlists.
    match post(api, "guide", json!({}), true).await {
        Ok(v) => collect_playlists(&v, &mut playlists, &mut seen),
        Err(e) => last_err = Some(e),
    }
    if playlists.is_empty() {
        if let Some(e) = last_err {
            return Err(e);
        }
    }
    Ok(playlists)
}

pub async fn search(api: &Api, query: &str, filter: YtSearchFilter, continuation: Option<&str>) -> anyhow::Result<YtSearchPage> {
    let body = match continuation {
        Some(c) => json!({ "continuation": c }),
        None => match filter.params() {
            Some(p) => json!({ "query": query, "params": p }),
            None => json!({ "query": query }),
        },
    };
    let v = post(api, "search", body, true).await?;
    Ok(parse_search(&v))
}

pub(crate) fn parse_suggestions(v: &Value) -> Vec<crate::ytm::Suggestion> {
    let Some(items) = v.get(1).and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        let Some(raw) = item.as_str() else { continue };
        let text = raw.trim();
        if text.is_empty() {
            continue;
        }
        if seen.insert(text.to_lowercase()) {
            out.push(crate::ytm::Suggestion {
                text: text.to_owned(),
                forget: None,
            });
            if out.len() >= 8 {
                break;
            }
        }
    }
    out
}

pub async fn suggestions(api: &Api, query: &str) -> anyhow::Result<Vec<crate::ytm::Suggestion>> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(Vec::new());
    }
    let loc = api.locale();
    let url = url::Url::parse_with_params(
        "https://suggestqueries.google.com/complete/search",
        &[
            ("client", "firefox"),
            ("ds", "yt"),
            ("hl", loc.hl),
            ("gl", loc.gl),
            ("q", q),
        ],
    )?;
    let resp = crate::proxy::http()
        .get(url)
        .header("User-Agent", webmusic::UA)
        .timeout(Duration::from_secs(5))
        .send()
        .await?;
    anyhow::ensure!(resp.status().is_success(), "youtube suggest {}", resp.status());
    let v: Value = resp.json().await?;
    Ok(parse_suggestions(&v))
}

pub async fn channel(api: &Api, channel_id: &str, tab: YtChannelTab, continuation: Option<&str>) -> anyhow::Result<YtChannelPage> {
    let body = match continuation {
        Some(c) => json!({ "continuation": c }),
        None => json!({ "browseId": channel_id, "params": tab.params() }),
    };
    let v = post(api, "browse", body, true).await?;
    let mut page = parse_channel(channel_id, tab, &v);
    if continuation.is_none() && tab == YtChannelTab::Videos && page.videos.is_empty() {
        if let Ok(v2) = post(api, "browse", json!({ "browseId": channel_id }), true).await {
            let alt = parse_channel(channel_id, tab, &v2);
            if !alt.videos.is_empty() {
                page.videos = alt.videos;
                if page.continuation.is_none() {
                    page.continuation = alt.continuation;
                }
            }
            if page.shorts.is_empty() && !alt.shorts.is_empty() {
                page.shorts = alt.shorts;
            }
            if page.subs.is_none() {
                page.subs = alt.subs;
            }
            if page.avatar.is_none() {
                page.avatar = alt.avatar;
            }
            if page.banner.is_none() {
                page.banner = alt.banner;
            }
        }
    }
    Ok(page)
}

fn valid_channel_id(s: &str) -> bool {
    s.starts_with("UC") && s.len() >= 18 && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub(crate) fn parse_my_channel_id(v: &Value) -> Option<String> {
    fn walk(v: &Value, exact: &mut Option<String>, fallback: &mut Option<String>) {
        match v {
            Value::Object(m) => {
                if let Some(icon) = m.get("icon").and_then(|i| i["iconType"].as_str())
                    && matches!(icon, "ACCOUNT_BOX" | "ACCOUNT_CIRCLE" | "YOUR_VIDEOS")
                    && let Some(id) = m
                        .get("navigationEndpoint")
                        .and_then(|n| n["browseEndpoint"]["browseId"].as_str())
                        .filter(|s| valid_channel_id(s))
                {
                    *exact = Some(id.to_owned());
                    return;
                }
                if fallback.is_none()
                    && let Some(id) = m
                        .get("browseEndpoint")
                        .and_then(|b| b["browseId"].as_str())
                        .filter(|s| valid_channel_id(s))
                {
                    *fallback = Some(id.to_owned());
                }
                for (k, x) in m {
                    // Never mistake a subscription guide entry for the user's own channel.
                    if k == "guideSubscriptionsSectionRenderer" {
                        continue;
                    }
                    walk(x, exact, fallback);
                    if exact.is_some() {
                        return;
                    }
                }
            }
            Value::Array(a) => {
                for x in a {
                    walk(x, exact, fallback);
                    if exact.is_some() {
                        return;
                    }
                }
            }
            _ => {}
        }
    }
    let mut exact = None;
    let mut fallback = None;
    walk(v, &mut exact, &mut fallback);
    exact.or(fallback)
}

pub async fn my_channel_id(api: &Api) -> anyhow::Result<Option<String>> {
    if api.account().is_none() {
        return Ok(None);
    }
    if let Ok(v) = post(api, "account/account_menu", json!({}), true).await
        && let Some(id) = parse_my_channel_id(&v)
    {
        return Ok(Some(id));
    }
    if let Ok(v) = post(api, "guide", json!({}), true).await
        && let Some(id) = parse_my_channel_id(&v)
    {
        return Ok(Some(id));
    }
    Ok(None)
}

async fn get_signed_in(api: &Api, url: &str, referer: &str, query: &[(&str, &str)]) -> anyhow::Result<()> {
    let account = api.account().ok_or_else(|| anyhow::anyhow!("sign in first"))?;
    let req = crate::proxy::http()
        .get(url)
        .query(query)
        .header("User-Agent", webmusic::UA)
        .header("Origin", ORIGIN)
        .header("X-Origin", ORIGIN)
        .header("Referer", referer)
        .timeout(Duration::from_secs(15));
    let resp = account.sign(req, ORIGIN)?.send().await?;
    let set_cookies: Vec<String> = resp
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok().map(str::to_owned))
        .collect();
    if !set_cookies.is_empty() {
        api.keep(&account, set_cookies.iter().map(String::as_str));
    }
    resp.error_for_status()?;
    Ok(())
}

pub async fn report_play(api: &Api, video_id: &str, sts: Option<u32>) -> anyhow::Result<crate::ytm::Watchtime> {
    let mut body = json!({
        "videoId": video_id,
        "contentCheckOk": true,
        "racyCheckOk": true,
    });
    if let Some(sts) = sts {
        body["playbackContext"] = json!({"contentPlaybackContext": {"signatureTimestamp": sts}});
    }
    let player = post(api, "player", body, true).await?;
    let tracking = &player["playbackTracking"];
    let url = tracking["videostatsPlaybackUrl"]["baseUrl"]
        .as_str()
        .ok_or_else(|| {
            anyhow::anyhow!(
                "no youtube playback tracking URL ({})",
                player["playabilityStatus"]["status"].as_str().unwrap_or("?")
            )
        })?;
    let length_secs = player["videoDetails"]["lengthSeconds"].as_str().map(str::to_owned);
    let cpn = crate::ytm::new_cpn();
    let loc = api.locale();
    let referer = format!("{ORIGIN}/watch?v={video_id}");
    let mut query = vec![
        ("ver", "2"),
        ("c", "WEB"),
        ("cver", WEB_CLIENT_VERSION),
        ("cpn", cpn.as_str()),
        ("el", "detailpage"),
        ("hl", loc.hl),
        ("cr", loc.gl),
    ];
    if let Some(len) = length_secs.as_deref() {
        query.push(("len", len));
    }
    get_signed_in(api, url, &referer, &query).await?;
    Ok(crate::ytm::Watchtime {
        url: tracking["videostatsWatchtimeUrl"]["baseUrl"].as_str().map(str::to_owned),
        cpn,
        flush_at: tracking["videostatsScheduledFlushWalltimeSeconds"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_u64).collect())
            .unwrap_or_default(),
        flush_every: tracking["videostatsDefaultFlushIntervalSeconds"]
            .as_u64()
            .filter(|&s| s > 0)
            .unwrap_or(40),
        youtube: true,
        video_id: video_id.to_owned(),
        length_secs,
    })
}

pub async fn report_watchtime(
    api: &Api,
    w: &crate::ytm::Watchtime,
    from: f64,
    to: f64,
    elapsed: f64,
    last: bool,
) -> anyhow::Result<()> {
    let Some(url) = &w.url else { return Ok(()) };
    let (st, et, rt) = (format!("{from:.3}"), format!("{to:.3}"), format!("{elapsed:.3}"));
    let referer = format!("{ORIGIN}/watch?v={}", w.video_id);
    let mut query = vec![
        ("ver", "2"),
        ("c", "WEB"),
        ("cver", WEB_CLIENT_VERSION),
        ("cpn", w.cpn.as_str()),
        ("el", "detailpage"),
        ("cmt", et.as_str()),
        ("st", st.as_str()),
        ("et", et.as_str()),
        ("rt", rt.as_str()),
        ("state", if last { "paused" } else { "playing" }),
    ];
    if let Some(len) = w.length_secs.as_deref() {
        query.push(("len", len));
    }
    if last {
        query.push(("final", "1"));
    }
    get_signed_in(api, url, &referer, &query).await
}

pub async fn watch_next(api: &Api, video_id: &str) -> anyhow::Result<YtWatchData> {
    let v = post(api, "next", json!({ "videoId": video_id }), true).await?;
    Ok(parse_watch_next(video_id, &v))
}

const ASK_PANEL_REQ: &str = "CONTINUATION_REQUEST_TYPE_GET_PANEL";
const ASK_PANEL_MARKER_KEYS: [&str; 4] = ["identifier", "panelId", "panelIdentifier", "targetId"];
const ASK_PANEL_MARKER_VALUES: [&str; 2] = ["PAyouchat", "engagement-panel-youchat"];

async fn post_get_panel(api: &Api, mut body: Value, click_tracking: Option<&str>) -> anyhow::Result<YtAskResponse> {
    let session = api.account().ok_or_else(|| anyhow::anyhow!("sign in to use Ask"))?;
    let loc = api.locale();
    let (tz_name, tz_offset) = api.timezone();
    let mut client_ctx = json!({
        "client": {
            "clientName": "WEB",
            "clientVersion": WEB_CLIENT_VERSION,
            "hl": loc.hl,
            "gl": loc.gl,
            "timeZone": tz_name,
            "utcOffsetMinutes": tz_offset,
        }
    });
    if let Some(params) = click_tracking.filter(|s| !s.is_empty()) {
        client_ctx["clickTracking"] = json!({ "clickTrackingParams": params });
    }
    body["context"] = client_ctx;

    let accept_lang = if loc.hl.eq_ignore_ascii_case("en") {
        "en-US,en;q=0.9".to_owned()
    } else {
        format!("{}-{}, {};q=0.9", loc.hl, loc.gl, loc.hl)
    };
    let url = format!("{ORIGIN}/youtubei/v1/get_panel?prettyPrint=false");
    let http = crate::proxy::http();
    let req = http
        .post(&url)
        .query(&[("hl", loc.hl), ("gl", loc.gl)])
        .header(reqwest::header::ACCEPT_LANGUAGE, accept_lang)
        .header("User-Agent", webmusic::UA)
        .header("Origin", ORIGIN)
        .header("Referer", format!("{ORIGIN}/"))
        .header("X-YouTube-Client-Name", "1")
        .header("X-YouTube-Client-Version", WEB_CLIENT_VERSION)
        .timeout(Duration::from_secs(30))
        .json(&body);
    let req = session.sign_with_locale(req, ORIGIN, loc.hl, loc.gl)?;
    let resp = req.send().await?;
    let status = resp.status();
    let set_cookies: Vec<String> = resp
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok().map(str::to_owned))
        .collect();
    if !set_cookies.is_empty() {
        api.keep(&session, set_cookies.iter().map(String::as_str));
    }
    let bytes = resp.bytes().await?;
    if !status.is_success() {
        let preview = String::from_utf8_lossy(&bytes[..bytes.len().min(200)]);
        anyhow::bail!("youtube get_panel HTTP {}: {}", status.as_u16(), preview);
    }
    let frames = decode_ask_wire_frames(&bytes)?;
    Ok(parse_ask_panel_response(&frames))
}

pub async fn ask_bootstrap(api: &Api, continuation: &str) -> anyhow::Result<YtAskResponse> {
    post_get_panel(api, json!({ "continuation": continuation }), None).await
}

pub async fn ask_chip(api: &Api, continuation: &str, client_msg_id: &str) -> anyhow::Result<YtAskResponse> {
    post_get_panel(
        api,
        json!({
            "continuation": continuation,
            "formData": {
                "inputComposerFormData": {
                    "clientMessageId": client_msg_id
                }
            }
        }),
        None,
    )
    .await
}

pub async fn ask_query(
    api: &Api,
    cmd: &YtAskCommand,
    client_msg_id: &str,
    user_text: &str,
    player_offset_ms: u64,
) -> anyhow::Result<YtAskResponse> {
    let input = user_text.trim();
    anyhow::ensure!(!input.is_empty(), "empty question");
    post_get_panel(
        api,
        json!({
            "continuation": cmd.continuation,
            "formData": {
                "inputComposerFormData": {
                    "clientMessageId": client_msg_id,
                    "playerOffsetMs": player_offset_ms.to_string(),
                    "userInputText": input
                }
            }
        }),
        cmd.click_tracking_params.as_deref(),
    )
    .await
}

pub(crate) fn decode_ask_wire_frames(bytes: &[u8]) -> anyhow::Result<Vec<Value>> {
    let mut s = bytes;
    if s.starts_with(&[0xEF, 0xBB, 0xBF]) {
        s = &s[3..];
    }
    fn trim_start(b: &[u8]) -> &[u8] {
        let i = b.iter().position(|c| !c.is_ascii_whitespace()).unwrap_or(b.len());
        &b[i..]
    }
    fn trim(b: &[u8]) -> &[u8] {
        let a = trim_start(b);
        let e = a.iter().rposition(|c| !c.is_ascii_whitespace()).map_or(0, |i| i + 1);
        &a[..e]
    }
    s = trim_start(s);
    for prefix in [b")]}'".as_slice(), b"for(;;);", b"while(1);"] {
        if s.starts_with(prefix) {
            s = &s[prefix.len()..];
            if s.first() == Some(&b',') {
                s = &s[1..];
            }
            s = trim_start(s);
            break;
        }
    }
    let plain = trim(s);
    anyhow::ensure!(!plain.is_empty(), "empty get_panel response");

    // Try length-prefixed frames first: "<digits>\r?\n<json bytes>"
    if plain[0].is_ascii_digit() {
        let mut rest = plain;
        let mut frames = Vec::new();
        let mut ok = true;
        while !rest.is_empty() {
            rest = trim_start(rest);
            if rest.is_empty() {
                break;
            }
            let Some(nl) = rest.iter().position(|&b| b == b'\n' || b == b'\r') else {
                ok = false;
                break;
            };
            let len_slice = trim(&rest[..nl]);
            let Ok(len_str) = std::str::from_utf8(len_slice) else {
                ok = false;
                break;
            };
            let Ok(len) = len_str.parse::<usize>() else {
                ok = false;
                break;
            };
            if len == 0 {
                ok = false;
                break;
            }
            let mut after = &rest[nl..];
            if after.starts_with(b"\r\n") {
                after = &after[2..];
            } else {
                after = &after[1..];
            }
            if len > after.len() {
                ok = false;
                break;
            }
            let Ok(val) = serde_json::from_slice::<Value>(&after[..len]) else {
                ok = false;
                break;
            };
            if !val.is_object() && !val.is_array() {
                ok = false;
                break;
            }
            frames.push(val);
            rest = &after[len..];
        }
        if ok && !frames.is_empty() {
            return Ok(frames);
        }
    }

    // Standard single JSON object or array
    if let Ok(val) = serde_json::from_slice::<Value>(plain) {
        if val.is_object() || val.is_array() {
            return Ok(vec![val]);
        }
        anyhow::bail!("unexpected JSON root in get_panel response");
    }

    // Newline-delimited JSON (NDJSON)
    if plain.contains(&b'\n') {
        let mut frames = Vec::new();
        for line in plain.split(|&b| b == b'\n') {
            let line = trim(line);
            if line.is_empty() {
                continue;
            }
            let val: Value = serde_json::from_slice(line)?;
            if val.is_object() || val.is_array() {
                frames.push(val);
            }
        }
        if !frames.is_empty() {
            return Ok(frames);
        }
    }
    anyhow::bail!("malformed get_panel response")
}

fn collect_ask_panels<'a>(v: &'a Value, out: &mut Vec<&'a Value>) {
    match v {
        Value::Object(map) => {
            let is_panel = ASK_PANEL_MARKER_KEYS.iter().any(|k| {
                map.get(*k)
                    .and_then(Value::as_str)
                    .is_some_and(|s| ASK_PANEL_MARKER_VALUES.contains(&s))
            });
            if is_panel {
                out.push(v);
                return;
            }
            for (k, child) in map {
                if k == "PAyouchat" {
                    out.push(child);
                } else {
                    collect_ask_panels(child, out);
                }
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_ask_panels(item, out);
            }
        }
        _ => {}
    }
}

fn extract_ask_command(v: &Value) -> Option<YtAskCommand> {
    let inner = v.get("innertubeCommand")?;
    let cont = inner.get("continuationCommand")?;
    if cont.get("request").and_then(Value::as_str) != Some(ASK_PANEL_REQ) {
        return None;
    }
    let token = cont.get("token").and_then(Value::as_str)?.trim();
    if token.is_empty() {
        return None;
    }
    let click_tracking_params = inner
        .get("clickTrackingParams")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Some(YtAskCommand {
        continuation: token.to_owned(),
        click_tracking_params,
    })
}

fn extract_ask_chips(chips_data: &Value, out: &mut Vec<YtAskSuggestion>) {
    let Some(arr) = chips_data.get("chipData").and_then(Value::as_array) else { return };
    for chip in arr {
        let Some(cont) = chip.get("continuation").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let label = chip.get("text").map(text_of).unwrap_or_default();
        let label = label.trim();
        if label.is_empty() {
            continue;
        }
        if !out.iter().any(|s| s.label == label) {
            out.push(YtAskSuggestion {
                label: label.to_owned(),
                continuation: cont.to_owned(),
            });
        }
    }
}

fn walk_ask_bootstrap(
    v: &Value,
    inside_user_query: bool,
    continuations: &mut Vec<String>,
    suggestions: &mut Vec<YtAskSuggestion>,
    free_text: &mut Option<YtAskCommand>,
) {
    match v {
        Value::Array(arr) => {
            for item in arr {
                walk_ask_bootstrap(item, inside_user_query, continuations, suggestions, free_text);
            }
        }
        Value::Object(map) => {
            if !inside_user_query
                && map.get("request").and_then(Value::as_str) == Some(ASK_PANEL_REQ)
                && let Some(tok) = map.get("token").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
            {
                continuations.push(tok.to_owned());
            }
            for (k, child) in map {
                if k == "youChatItemViewModel" {
                    if let Some(chips) = child.get("chipsData") {
                        extract_ask_chips(chips, suggestions);
                    }
                    if free_text.is_none()
                        && let Some(cmd) = child.get("sendUserQueryCommand").and_then(extract_ask_command)
                    {
                        *free_text = Some(cmd);
                    }
                } else if k == "chatInputViewModel"
                    && free_text.is_none()
                    && let Some(cmd) = child.get("sendUserQueryCommand").and_then(extract_ask_command)
                {
                    *free_text = Some(cmd);
                }
                walk_ask_bootstrap(
                    child,
                    inside_user_query || k == "sendUserQueryCommand",
                    continuations,
                    suggestions,
                    free_text,
                );
            }
        }
        _ => {}
    }
}

pub(crate) fn parse_ask_bootstrap(v: &Value) -> Option<YtAskBootstrap> {
    let mut panels = Vec::new();
    collect_ask_panels(v, &mut panels);
    if panels.is_empty() {
        return None;
    }
    let mut continuations = Vec::new();
    let mut suggestions = Vec::new();
    let mut free_text_cmd = None;
    for panel in panels {
        walk_ask_bootstrap(panel, false, &mut continuations, &mut suggestions, &mut free_text_cmd);
    }
    let panel_continuation = continuations.into_iter().next();
    if panel_continuation.is_none() && free_text_cmd.is_none() && suggestions.is_empty() {
        return None;
    }
    Some(YtAskBootstrap {
        panel_continuation,
        free_text_cmd,
        suggestions,
    })
}

fn collect_ask_item(item: &Value, out: &mut YtAskResponse) {
    if let Some(text_vm) = item.get("youChatTextMessageViewModel")
        && let Some(txt) = text_vm.get("text").and_then(non_empty_text)
    {
        out.messages.push(txt);
    }
    if let Some(chat_vm) = item.get("youChatItemViewModel") {
        if let Some(chips) = chat_vm.get("chipsData") {
            extract_ask_chips(chips, &mut out.suggestions);
        } else if let Some(txt) = chat_vm.get("text").and_then(non_empty_text) {
            out.messages.push(txt);
        }
        if out.free_text_cmd.is_none()
            && let Some(cmd) = chat_vm.get("sendUserQueryCommand").and_then(extract_ask_command)
        {
            out.free_text_cmd = Some(cmd);
        }
    }
    if let Some(input_vm) = item.get("chatInputViewModel")
        && out.free_text_cmd.is_none()
        && let Some(cmd) = input_vm.get("sendUserQueryCommand").and_then(extract_ask_command)
    {
        out.free_text_cmd = Some(cmd);
    }
}

fn walk_ask_fallback(v: &Value, out: &mut YtAskResponse) {
    match v {
        Value::Object(map) => {
            if map.contains_key("youChatTextMessageViewModel")
                || map.contains_key("youChatItemViewModel")
                || map.contains_key("chatInputViewModel")
            {
                collect_ask_item(v, out);
            }
            for (k, child) in map {
                if !matches!(k.as_str(), "youChatTextMessageViewModel" | "youChatItemViewModel" | "chatInputViewModel") {
                    walk_ask_fallback(child, out);
                }
            }
        }
        Value::Array(arr) => {
            for item in arr {
                walk_ask_fallback(item, out);
            }
        }
        _ => {}
    }
}

pub(crate) fn parse_ask_panel_response(frames: &[Value]) -> YtAskResponse {
    let mut out = YtAskResponse::default();
    let mut saw_structured = false;
    for root in frames {
        let responses: Vec<&Value> = match root {
            Value::Array(arr) => arr.iter().collect(),
            Value::Object(_) => vec![root],
            _ => continue,
        };
        for resp in responses {
            if let Some(cmds) = resp.get("onResponseReceivedCommands").and_then(Value::as_array) {
                saw_structured = true;
                for cmd in cmds {
                    if let Some(items) = cmd
                        .get("appendContinuationItemsAction")
                        .and_then(|a| a.get("continuationItems"))
                        .and_then(Value::as_array)
                    {
                        for item in items {
                            collect_ask_item(item, &mut out);
                        }
                    }
                }
            }
            if let Some(ops) = resp
                .get("onResponseReceivedCommand")
                .and_then(|c| c.get("listMutationCommand"))
                .and_then(|m| m.get("operations"))
                .and_then(|o| o.get("operations"))
                .and_then(Value::as_array)
            {
                saw_structured = true;
                for op in ops {
                    if let Some(items) = op
                        .get("insertItemSectionContent")
                        .and_then(|s| s.get("contents"))
                        .and_then(Value::as_array)
                    {
                        for item in items {
                            collect_ask_item(item, &mut out);
                        }
                    }
                }
            }
        }
    }
    if !saw_structured || (out.messages.is_empty() && out.suggestions.is_empty() && out.free_text_cmd.is_none()) {
        for root in frames {
            walk_ask_fallback(root, &mut out);
        }
    }
    out
}

pub async fn add_to_watch_later(api: &Api, video_id: &str) -> anyhow::Result<()> {
    anyhow::ensure!(api.account().is_some(), crate::tr!("yt-watch-later-sign-in"));
    post(
        api,
        "browse/edit_playlist",
        json!({
            "playlistId": "WL",
            "actions": [{
                "addedVideoId": video_id,
                "action": "ACTION_ADD_VIDEO",
            }]
        }),
        true,
    )
    .await?;
    Ok(())
}

pub async fn remove_from_watch_later(api: &Api, video_id: &str) -> anyhow::Result<()> {
    anyhow::ensure!(api.account().is_some(), crate::tr!("yt-watch-later-sign-in"));
    post(
        api,
        "browse/edit_playlist",
        json!({
            "playlistId": "WL",
            "actions": [{
                "removedVideoId": video_id,
                "action": "ACTION_REMOVE_VIDEO_BY_VIDEO_ID",
            }]
        }),
        true,
    )
    .await?;
    Ok(())
}

pub async fn caption_tracks(api: &Api, video_id: &str) -> anyhow::Result<YtCaptionsInfo> {
    let loc = api.locale();
    let http = crate::proxy::http();
    let android_body = json!({
        "context": {
            "client": {
                "clientName": "ANDROID",
                "clientVersion": "20.10.38",
                "androidSdkVersion": 35,
                "hl": loc.hl,
                "gl": loc.gl,
            }
        },
        "videoId": video_id,
        "contentCheckOk": true,
        "racyCheckOk": true,
    });
    let resp = http
        .post(format!("{ORIGIN}/youtubei/v1/player?prettyPrint=false"))
        .header("User-Agent", "com.google.android.youtube/20.10.38 (Linux; U; Android 15) gzip")
        .header("X-YouTube-Client-Name", "3")
        .header("X-YouTube-Client-Version", "20.10.38")
        .header("Origin", ORIGIN)
        .timeout(Duration::from_secs(10))
        .json(&android_body)
        .send()
        .await;

    let mut info = if let Ok(r) = resp && r.status().is_success() {
        let v: Value = r.json().await.unwrap_or(Value::Null);
        parse_captions_info(&v)
    } else {
        YtCaptionsInfo::default()
    };

    if info.tracks.is_empty() {
        if let Ok(v) = post(api, "player", json!({ "videoId": video_id, "contentCheckOk": true, "racyCheckOk": true }), true).await {
            let fallback = parse_captions_info(&v);
            if !fallback.tracks.is_empty() {
                info = fallback;
            }
        }
    }

    if info.tracks.is_empty() {
        let watch_url = format!("{ORIGIN}/watch?v={video_id}&hl={}", loc.hl);
        let mut req = http
            .get(&watch_url)
            .header("User-Agent", webmusic::UA)
            .timeout(Duration::from_secs(10));
        if let Some(s) = api.account() {
            if let Ok(signed) = s.sign_with_locale(req.try_clone().unwrap_or_else(|| http.get(&watch_url)), ORIGIN, loc.hl, loc.gl) {
                req = signed;
            }
        } else {
            req = req.header("Cookie", format!("{CONSENT}; PREF=hl={}&gl={}", loc.hl, loc.gl));
        }
        if let Ok(r) = req.send().await && r.status().is_success() {
            if let Ok(html) = r.text().await {
                if let Some(v) = extract_initial_player_response(&html) {
                    let web_html = parse_captions_info(&v);
                    if !web_html.tracks.is_empty() {
                        info = web_html;
                    }
                }
            }
        }
    }

    if info.translation_langs.is_empty() && !info.tracks.is_empty() {
        info.translation_langs = default_translation_langs();
    }
    Ok(info)
}

fn extract_initial_player_response(html: &str) -> Option<Value> {
    let marker = "ytInitialPlayerResponse = ";
    let idx = html.find(marker)? + marker.len();
    let tail = &html[idx..];
    let mut de = serde_json::Deserializer::from_str(tail);
    Value::deserialize(&mut de).ok()
}

pub async fn translate_cues_to_tr(
    http: &reqwest::Client,
    data_dir: &Path,
    cache_key: &str,
    mut cues: Vec<YtCaptionCue>,
    source_lang: Option<&str>,
) -> Vec<YtCaptionCue> {
    if cues.is_empty() || source_lang.is_some_and(|l| l.eq_ignore_ascii_case("tr")) {
        return cues;
    }
    let client = TranslateClient::new(http.clone(), data_dir);
    let mut i = 0;
    while i < cues.len() {
        let end = (i + 80).min(cues.len());
        let slice = &mut cues[i..end];
        let lines: Vec<String> = slice.iter().map(|c| c.text.clone()).collect();
        if let Some(extras) = client.extras(&format!("{cache_key}_{i}"), &lines, source_lang, "tr").await {
            for (cue, tr) in slice.iter_mut().zip(extras.trans) {
                if let Some(t) = tr.filter(|s| !s.trim().is_empty()) {
                    cue.text = t;
                }
            }
        }
        i = end;
    }
    cues
}

pub async fn fetch_caption_cues(base_url: &str, tlang: Option<&str>) -> anyhow::Result<Vec<YtCaptionCue>> {
    let url = build_timedtext_url(base_url, tlang);
    let body = crate::proxy::http()
        .get(&url)
        .header("User-Agent", webmusic::UA)
        .timeout(Duration::from_secs(10))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;

    let mut cues = parse_json3_captions(&body);
    if cues.is_empty() && body.trim_start().starts_with('<') {
        cues = parse_xml_captions(&body);
    }
    Ok(cues)
}

// ------------------------------------------------------------------ JSON helpers

fn text_of(v: &Value) -> String {
    if let Some(s) = v.as_str() {
        return s.to_owned();
    }
    if let Some(s) = v["simpleText"].as_str() {
        return s.to_owned();
    }
    if let Some(s) = v["content"].as_str() {
        return s.to_owned();
    }
    if let Some(arr) = v["runs"].as_array() {
        return arr.iter().filter_map(|r| r["text"].as_str()).collect::<Vec<_>>().join("");
    }
    String::new()
}

fn non_empty_text(v: &Value) -> Option<String> {
    let s = text_of(v);
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_owned())
}

fn thumbs_of(v: &Value) -> Vec<Thumb> {
    v["thumbnails"]
        .as_array()
        .or_else(|| v["sources"].as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|t| {
                    let url = t["url"].as_str()?;
                    let url = if url.starts_with("//") { format!("https:{url}") } else { url.to_owned() };
                    Some(Thumb {
                        url,
                        width: t["width"].as_u64().unwrap_or(480) as u32,
                        height: t["height"].as_u64().unwrap_or(360) as u32,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn parse_duration_secs(text: &str) -> Option<u32> {
    let t = text.trim();
    if t.is_empty() || !t.contains(':') {
        return None;
    }
    let parts: Vec<u32> = t.split(':').map(|p| p.trim().parse::<u32>().ok()).collect::<Option<_>>()?;
    match parts.as_slice() {
        [m, s] => Some(m * 60 + s),
        [h, m, s] => Some(h * 3600 + m * 60 + s),
        _ => None,
    }
}

fn first_browse_id(v: &Value) -> Option<String> {
    if let Some(arr) = v["runs"].as_array() {
        for r in arr {
            if let Some(id) = r["navigationEndpoint"]["browseEndpoint"]["browseId"].as_str() {
                if id.starts_with("UC") {
                    return Some(id.to_owned());
                }
            }
        }
    }
    v["navigationEndpoint"]["browseEndpoint"]["browseId"]
        .as_str()
        .filter(|id| id.starts_with("UC"))
        .map(str::to_owned)
}

fn video_from_renderer(r: &Value) -> Option<YtVideo> {
    let id = r["videoId"].as_str()?.trim();
    if id.len() != 11 {
        return None;
    }
    let title = non_empty_text(&r["title"])
        .or_else(|| non_empty_text(&r["headline"]))
        .unwrap_or_else(|| id.to_owned());

    let channel_val = if !r["ownerText"].is_null() {
        &r["ownerText"]
    } else if !r["longBylineText"].is_null() {
        &r["longBylineText"]
    } else {
        &r["shortBylineText"]
    };
    let channel = text_of(channel_val).trim().to_owned();
    let channel_id = first_browse_id(channel_val);
    let thumbs = thumbs_of(&r["thumbnail"]);

    let mut duration = non_empty_text(&r["lengthText"]);
    let mut watched_ratio = None;
    if let Some(overlays) = r["thumbnailOverlays"].as_array() {
        for ov in overlays {
            if duration.is_none()
                && let Some(t) = non_empty_text(&ov["thumbnailOverlayTimeStatusRenderer"]["text"])
            {
                duration = Some(t);
            }
            if watched_ratio.is_none()
                && let Some(pct) = ov["thumbnailOverlayResumePlaybackRenderer"]["percentDurationWatched"].as_f64()
                && pct > 0.0
            {
                watched_ratio = Some((pct as f32 / 100.0).clamp(0.0, 1.0));
            }
        }
    }
    let is_live = duration
        .as_deref()
        .is_some_and(|d| d.eq_ignore_ascii_case("LIVE") || d.eq_ignore_ascii_case("CANLI"));
    let duration_secs = duration.as_deref().and_then(parse_duration_secs).or_else(|| {
        r["lengthSeconds"].as_str().and_then(|s| s.parse::<u32>().ok())
    });

    let views = non_empty_text(&r["shortViewCountText"]).or_else(|| non_empty_text(&r["viewCountText"]));
    let published = non_empty_text(&r["publishedTimeText"]);

    Some(YtVideo {
        id: id.to_owned(),
        title,
        channel,
        channel_id,
        thumbs,
        duration,
        duration_secs,
        views,
        published,
        is_live,
        watched_ratio,
    })
}

fn video_from_lockup(l: &Value) -> Option<YtVideo> {
    if l["contentType"].as_str() == Some("LOCKUP_CONTENT_TYPE_PLAYLIST") {
        return None;
    }
    let id = l["contentId"].as_str()?.trim();
    if id.len() != 11 {
        return None;
    }
    let meta = &l["metadata"]["lockupMetadataViewModel"];
    let title = non_empty_text(&meta["title"]).unwrap_or_else(|| id.to_owned());

    let mut channel = String::new();
    let mut views = None;
    let mut published = None;
    if let Some(rows) = meta["metadata"]["contentMetadataViewModel"]["metadataRows"].as_array() {
        let single_meta_row = rows.len() == 1 && (rows[0]["metadataParts"].as_array().is_some_and(|p| p.len() >= 2) || meta["image"].is_null());
        for (idx, row) in rows.iter().enumerate() {
            let parts: Vec<String> = row["metadataParts"]
                .as_array()
                .map(|p| p.iter().filter_map(|x| non_empty_text(&x["text"])).collect())
                .unwrap_or_default();
            if idx == 0 && !single_meta_row && channel.is_empty() {
                if let Some(first) = parts.first() {
                    channel = first.clone();
                }
            } else {
                for part in parts {
                    if views.is_none() {
                        views = Some(part);
                    } else if published.is_none() {
                        published = Some(part);
                    }
                }
            }
        }
    }

    let thumb_vm = &l["contentImage"]["thumbnailViewModel"];
    let thumbs = thumbs_of(&thumb_vm["image"]);
    let mut duration = None;
    let mut watched_ratio = None;
    if let Some(overlays) = thumb_vm["overlays"].as_array() {
        for ov in overlays {
            if duration.is_none()
                && let Some(badges) = ov["thumbnailBottomOverlayViewModel"]["badges"].as_array()
            {
                for b in badges {
                    if let Some(t) = non_empty_text(&b["thumbnailBadgeViewModel"]["text"]) {
                        duration = Some(t);
                        break;
                    }
                }
            }
            if watched_ratio.is_none()
                && let Some(pct) = ov["thumbnailBottomOverlayViewModel"]["progressBar"]["thumbnailOverlayProgressBarViewModel"]["startPercent"]
                    .as_f64()
                    .or_else(|| ov["thumbnailOverlayProgressBarViewModel"]["startPercent"].as_f64())
                && pct > 0.0
            {
                watched_ratio = Some((pct as f32 / 100.0).clamp(0.0, 1.0));
            }
        }
    }
    let is_live = duration
        .as_deref()
        .is_some_and(|d| d.eq_ignore_ascii_case("LIVE") || d.eq_ignore_ascii_case("CANLI"));
    let duration_secs = duration.as_deref().and_then(parse_duration_secs);

    let channel_id = meta["image"]["decoratedAvatarViewModel"]["rendererContext"]["commandContext"]["onTap"]["innertubeCommand"]["browseEndpoint"]["browseId"]
        .as_str()
        .filter(|s| s.starts_with("UC"))
        .map(str::to_owned);

    Some(YtVideo {
        id: id.to_owned(),
        title,
        channel,
        channel_id,
        thumbs,
        duration,
        duration_secs,
        views,
        published,
        is_live,
        watched_ratio,
    })
}

fn channel_from_renderer(c: &Value) -> Option<YtChannelItem> {
    let id = c["channelId"].as_str()?.trim();
    if id.is_empty() {
        return None;
    }
    let name = non_empty_text(&c["title"]).unwrap_or_else(|| id.to_owned());
    let thumb = thumbs_of(&c["thumbnail"]).into_iter().last().map(|t| t.url);
    let subs = non_empty_text(&c["subscriberCountText"]);
    let handle = non_empty_text(&c["videoCountText"]);
    Some(YtChannelItem {
        id: id.to_owned(),
        name,
        thumb,
        subs,
        handle,
    })
}

pub(crate) fn collect_subscribed_channels(v: &Value, out: &mut Vec<YtChannelItem>, seen: &mut HashSet<String>) {
    match v {
        Value::Object(map) => {
            for key in ["channelRenderer", "gridChannelRenderer"] {
                if let Some(c) = map.get(key)
                    && let Some(ch) = channel_from_renderer(c)
                    && ch.id.starts_with("UC")
                    && seen.insert(ch.id.clone())
                {
                    out.push(ch);
                }
            }
            if let Some(c) = map.get("channelListItemRenderer")
                && let Some(id) = c["channelId"].as_str().map(str::trim).filter(|id| id.starts_with("UC"))
                && seen.insert(id.to_owned())
            {
                let name = non_empty_text(&c["title"]).unwrap_or_else(|| id.to_owned());
                let thumb = thumbs_of(&c["thumbnail"]).into_iter().last().map(|t| t.url);
                out.push(YtChannelItem {
                    id: id.to_owned(),
                    name,
                    thumb,
                    subs: None,
                    handle: None,
                });
            }
            if let Some(g) = map.get("guideEntryRenderer")
                && let Some(id) = g["navigationEndpoint"]["browseEndpoint"]["browseId"]
                    .as_str()
                    .map(str::trim)
                    .filter(|id| id.starts_with("UC"))
                && seen.insert(id.to_owned())
            {
                let name = non_empty_text(&g["formattedTitle"]).unwrap_or_else(|| id.to_owned());
                let thumb = thumbs_of(&g["thumbnail"]).into_iter().last().map(|t| t.url);
                out.push(YtChannelItem {
                    id: id.to_owned(),
                    name,
                    thumb,
                    subs: None,
                    handle: None,
                });
            }
            for child in map.values() {
                collect_subscribed_channels(child, out, seen);
            }
        }
        Value::Array(arr) => {
            for child in arr {
                collect_subscribed_channels(child, out, seen);
            }
        }
        _ => {}
    }
}

fn playlist_from_renderer(p: &Value) -> Option<YtPlaylistItem> {
    let id = p["playlistId"].as_str()?.trim();
    if id.is_empty() {
        return None;
    }
    let title = non_empty_text(&p["title"]).unwrap_or_else(|| id.to_owned());
    let channel = non_empty_text(&p["longBylineText"]).or_else(|| non_empty_text(&p["shortBylineText"]));
    let thumb = thumbs_of(&p["thumbnail"])
        .into_iter()
        .last()
        .or_else(|| {
            p["thumbnails"]
                .as_array()
                .and_then(|a| a.first())
                .and_then(|v| thumbs_of(v).into_iter().last())
        })
        .map(|t| t.url);
    let count = p["videoCount"]
        .as_str()
        .map(|s| format!("{s} video"))
        .or_else(|| non_empty_text(&p["videoCountText"]));
    Some(YtPlaylistItem {
        id: id.to_owned(),
        title,
        channel,
        thumb,
        count,
    })
}

fn video_from_shorts_lockup(s: &Value) -> Option<YtVideo> {
    let id = s["onTap"]["innertubeCommand"]["reelWatchEndpoint"]["videoId"]
        .as_str()
        .or_else(|| s["entityId"].as_str().and_then(|e| e.strip_prefix("shorts-shelf-item-")))
        .map(str::trim)?;
    if id.len() != 11 {
        return None;
    }
    let title = non_empty_text(&s["overlayMetadata"]["primaryText"])
        .or_else(|| non_empty_text(&s["accessibilityText"]))
        .unwrap_or_else(|| id.to_owned());
    let views = non_empty_text(&s["overlayMetadata"]["secondaryText"]);
    let thumbs = [
        &s["thumbnail"],
        &s["thumbnailViewModel"]["thumbnailViewModel"]["image"],
        &s["onTap"]["innertubeCommand"]["reelWatchEndpoint"]["thumbnail"],
        &s["overlayMetadata"]["thumbnail"],
    ]
    .into_iter()
    .map(thumbs_of)
    .find(|t| !t.is_empty())
    .unwrap_or_default();
    Some(YtVideo {
        id: id.to_owned(),
        title,
        channel: String::new(),
        channel_id: None,
        thumbs,
        duration: Some("Shorts".to_owned()),
        duration_secs: None,
        views,
        published: None,
        is_live: false,
        watched_ratio: None,
    })
}

fn is_shorts_renderer(v: &Value) -> bool {
    if !v["navigationEndpoint"]["reelWatchEndpoint"].is_null() {
        return true;
    }
    if let Some(style) = v["overlayTimeStatus"]["style"].as_str()
        && style.eq_ignore_ascii_case("SHORTS")
    {
        return true;
    }
    if let Some(dur) = non_empty_text(&v["lengthText"])
        && dur.eq_ignore_ascii_case("SHORTS")
    {
        return true;
    }
    false
}

fn is_shorts_lockup(l: &Value) -> bool {
    !l["rendererContext"]["commandContext"]["onTap"]["innertubeCommand"]["reelWatchEndpoint"].is_null()
        || l["contentImage"]["thumbnailViewModel"]["overlays"]
            .as_array()
            .is_some_and(|arr| {
                arr.iter().any(|ov| {
                    ov["thumbnailBottomOverlayViewModel"]["badges"]
                        .as_array()
                        .is_some_and(|b| b.iter().any(|x| text_of(&x["thumbnailBadgeViewModel"]["text"]).eq_ignore_ascii_case("SHORTS")))
                })
            })
}

fn walk_feed(v: &Value, videos: &mut Vec<YtVideo>, shorts: &mut Vec<YtVideo>, seen: &mut HashSet<String>, cont: &mut Option<String>) {
    match v {
        Value::Object(map) => {
            if let Some(r) = map.get("reelItemRenderer") {
                if let Some(mut vid) = video_from_renderer(r) {
                    if vid.duration.is_none() {
                        vid.duration = Some("Shorts".to_owned());
                    }
                    if seen.insert(vid.id.clone()) {
                        shorts.push(vid);
                    }
                }
                return;
            }
            for key in ["videoRenderer", "gridVideoRenderer", "compactVideoRenderer", "playlistVideoRenderer"] {
                if let Some(r) = map.get(key) {
                    if let Some(vid) = video_from_renderer(r) {
                        if seen.insert(vid.id.clone()) {
                            if is_shorts_renderer(r) {
                                shorts.push(vid);
                            } else {
                                videos.push(vid);
                            }
                        }
                    }
                    return;
                }
            }
            if let Some(s) = map.get("shortsLockupViewModel") {
                if let Some(vid) = video_from_shorts_lockup(s) {
                    if seen.insert(vid.id.clone()) {
                        shorts.push(vid);
                    }
                }
                return;
            }
            if let Some(l) = map.get("lockupViewModel") {
                if let Some(vid) = video_from_lockup(l) {
                    if seen.insert(vid.id.clone()) {
                        if is_shorts_lockup(l) {
                            shorts.push(vid);
                        } else {
                            videos.push(vid);
                        }
                    }
                }
            }
            if cont.is_none() {
                if let Some(c) = map.get("continuationItemRenderer") {
                    if let Some(tok) = c["continuationEndpoint"]["continuationCommand"]["token"].as_str() {
                        if !tok.is_empty() {
                            *cont = Some(tok.to_owned());
                        }
                    }
                } else if let Some(tok) = map.get("nextContinuationData").and_then(|d| d["continuation"].as_str()) {
                    if !tok.is_empty() {
                        *cont = Some(tok.to_owned());
                    }
                }
            }
            for child in map.values() {
                walk_feed(child, videos, shorts, seen, cont);
            }
        }
        Value::Array(arr) => {
            for child in arr {
                walk_feed(child, videos, shorts, seen, cont);
            }
        }
        _ => {}
    }
}

fn collect_chips(v: &Value, chips: &mut Vec<YtHomeChip>) {
    match v {
        Value::Object(map) => {
            if let Some(bar) = map.get("feedFilterChipBarRenderer") {
                if let Some(arr) = bar["contents"].as_array() {
                    for item in arr {
                        let c = &item["chipCloudChipRenderer"];
                        if c.is_null() {
                            continue;
                        }
                        let Some(label) = non_empty_text(&c["text"]) else { continue };
                        let params = c["navigationEndpoint"]["continuationCommand"]["token"]
                            .as_str()
                            .or_else(|| c["navigationEndpoint"]["browseEndpoint"]["params"].as_str())
                            .map(str::to_owned);
                        let selected = c["isSelected"].as_bool().unwrap_or(false);
                        chips.push(YtHomeChip { label, params, selected });
                    }
                }
                return;
            }
            for child in map.values() {
                collect_chips(child, chips);
            }
        }
        Value::Array(arr) => {
            for child in arr {
                collect_chips(child, chips);
            }
        }
        _ => {}
    }
}

fn parse_feed(v: &Value) -> YtFeedPage {
    let mut out = YtFeedPage::default();
    let mut seen = HashSet::new();
    walk_feed(v, &mut out.videos, &mut out.shorts, &mut seen, &mut out.continuation);
    collect_chips(v, &mut out.chips);
    out
}

fn collect_playlists(v: &Value, out: &mut Vec<YtPlaylistItem>, seen: &mut HashSet<String>) {
    match v {
        Value::Object(map) => {
            for key in ["playlistRenderer", "gridPlaylistRenderer", "compactPlaylistRenderer"] {
                if let Some(p) = map.get(key) {
                    if let Some(pl) = playlist_from_renderer(p) {
                        if seen.insert(pl.id.clone()) {
                            out.push(pl);
                        }
                    }
                }
            }
            if let Some(l) = map.get("lockupViewModel") {
                let ctype = l["contentType"].as_str().unwrap_or_default();
                let browse_pl = l["rendererContext"]["commandContext"]["onTap"]["innertubeCommand"]["browseEndpoint"]["browseId"]
                    .as_str()
                    .and_then(|b| b.strip_prefix("VL"))
                    .filter(|s| !s.is_empty());
                let is_pl = matches!(ctype, "LOCKUP_CONTENT_TYPE_PLAYLIST" | "LOCKUP_CONTENT_TYPE_PODCAST") || browse_pl.is_some();
                if is_pl {
                    let id = l["contentId"]
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .or(browse_pl);
                    if let Some(id) = id {
                        let clean_id = id.strip_prefix("VL").unwrap_or(id);
                        let meta = &l["metadata"]["lockupMetadataViewModel"];
                        let title = non_empty_text(&meta["title"]).unwrap_or_else(|| clean_id.to_owned());
                        let thumb = thumbs_of(&l["contentImage"]["collectionThumbnailViewModel"]["primaryThumbnail"]["thumbnailViewModel"]["image"])
                            .into_iter()
                            .last()
                            .or_else(|| thumbs_of(&l["contentImage"]["thumbnailViewModel"]["image"]).into_iter().last())
                            .map(|t| t.url);
                        let count = l["contentImage"]["collectionThumbnailViewModel"]["primaryThumbnail"]["thumbnailViewModel"]["overlays"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .find_map(|o| {
                                o["thumbnailOverlayBadgeViewModel"]["thumbnailBadges"]
                                    .as_array()? 
                                    .iter()
                                    .find_map(|b| b["thumbnailBadgeViewModel"]["text"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned))
                            });
                        if seen.insert(clean_id.to_owned()) {
                            out.push(YtPlaylistItem {
                                id: clean_id.to_owned(),
                                title,
                                channel: None,
                                thumb,
                                count,
                            });
                        }
                    }
                }
            }
            if let Some(g) = map.get("guideEntryRenderer") {
                if let Some(pl_id) = g["navigationEndpoint"]["browseEndpoint"]["browseId"]
                    .as_str()
                    .and_then(|b| b.strip_prefix("VL"))
                    .filter(|id| !id.is_empty() && !matches!(*id, "WL" | "LL"))
                {
                    let title = non_empty_text(&g["formattedTitle"]).unwrap_or_else(|| pl_id.to_owned());
                    if seen.insert(pl_id.to_owned()) {
                        out.push(YtPlaylistItem {
                            id: pl_id.to_owned(),
                            title,
                            channel: None,
                            thumb: None,
                            count: None,
                        });
                    }
                }
            }
            for child in map.values() {
                collect_playlists(child, out, seen);
            }
        }
        Value::Array(arr) => {
            for child in arr {
                collect_playlists(child, out, seen);
            }
        }
        _ => {}
    }
}

fn walk_search(v: &Value, out: &mut YtSearchPage, seen_v: &mut HashSet<String>, seen_c: &mut HashSet<String>, seen_p: &mut HashSet<String>) {
    match v {
        Value::Object(map) => {
            if let Some(r) = map.get("reelItemRenderer") {
                if let Some(mut vid) = video_from_renderer(r) {
                    if vid.duration.is_none() {
                        vid.duration = Some("Shorts".to_owned());
                    }
                    if seen_v.insert(vid.id.clone()) {
                        out.videos.push(vid);
                    }
                }
                return;
            }
            if let Some(r) = map.get("videoRenderer") {
                if let Some(vid) = video_from_renderer(r) {
                    if seen_v.insert(vid.id.clone()) {
                        out.videos.push(vid);
                    }
                }
                return;
            }
            if let Some(s) = map.get("shortsLockupViewModel") {
                if let Some(vid) = video_from_shorts_lockup(s) {
                    if seen_v.insert(vid.id.clone()) {
                        out.videos.push(vid);
                    }
                }
                return;
            }
            if let Some(c) = map.get("channelRenderer") {
                if let Some(ch) = channel_from_renderer(c) {
                    if seen_c.insert(ch.id.clone()) {
                        out.channels.push(ch);
                    }
                }
                return;
            }
            if let Some(p) = map.get("playlistRenderer") {
                if let Some(pl) = playlist_from_renderer(p) {
                    if seen_p.insert(pl.id.clone()) {
                        out.playlists.push(pl);
                    }
                }
                return;
            }
            if let Some(l) = map.get("lockupViewModel") {
                if let Some(vid) = video_from_lockup(l) {
                    if seen_v.insert(vid.id.clone()) {
                        out.videos.push(vid);
                    }
                }
            }
            if out.continuation.is_none() {
                if let Some(tok) = map.get("continuationItemRenderer").and_then(|c| c["continuationEndpoint"]["continuationCommand"]["token"].as_str()) {
                    if !tok.is_empty() {
                        out.continuation = Some(tok.to_owned());
                    }
                }
            }
            for child in map.values() {
                walk_search(child, out, seen_v, seen_c, seen_p);
            }
        }
        Value::Array(arr) => {
            for child in arr {
                walk_search(child, out, seen_v, seen_c, seen_p);
            }
        }
        _ => {}
    }
}

fn parse_search(v: &Value) -> YtSearchPage {
    let mut out = YtSearchPage::default();
    let (mut sv, mut sc, mut sp) = (HashSet::new(), HashSet::new(), HashSet::new());
    walk_search(v, &mut out, &mut sv, &mut sc, &mut sp);
    out
}

fn find_continuation_token(v: &Value) -> Option<String> {
    match v {
        Value::Object(map) => {
            if let Some(tok) = map
                .get("continuationCommand")
                .and_then(|c| c["token"].as_str())
                .filter(|t| t.len() >= 20)
            {
                return Some(tok.to_owned());
            }
            for child in map.values() {
                if let Some(tok) = find_continuation_token(child) {
                    return Some(tok);
                }
            }
            None
        }
        Value::Array(arr) => arr.iter().find_map(find_continuation_token),
        _ => None,
    }
}

pub(crate) fn parse_reel_sequence_page(v: &Value) -> YtShortsPage {
    let mut shorts = Vec::new();
    let mut seen = HashSet::new();
    if let Some(entries) = v["entries"].as_array() {
        for entry in entries {
            let ep = &entry["command"]["reelWatchEndpoint"];
            let Some(id) = ep["videoId"].as_str().map(str::trim).filter(|s| s.len() == 11) else {
                continue;
            };
            if !seen.insert(id.to_owned()) {
                continue;
            }
            let thumbs = thumbs_of(&ep["thumbnail"]);
            let vd = &ep["unserializedPrefetchData"]["playerResponse"]["videoDetails"];
            let title = vd["title"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(id)
                .to_owned();
            let channel = vd["author"].as_str().map(str::trim).unwrap_or("").to_owned();
            let channel_id = vd["channelId"].as_str().filter(|s| s.starts_with("UC")).map(str::to_owned);
            let views = vd["viewCount"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| crate::tr!("yt-views-count", count = s));
            shorts.push(YtVideo {
                id: id.to_owned(),
                title,
                channel,
                channel_id,
                thumbs,
                duration: Some("Shorts".to_owned()),
                duration_secs: None,
                views,
                published: None,
                is_live: false,
                watched_ratio: None,
            });
        }
    }
    let continuation = v["continuationEndpoint"]["continuationCommand"]["token"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| find_continuation_token(v));
    YtShortsPage { shorts, continuation }
}

/// Load more YouTube Shorts infinitely using `reel/reel_item_watch` + `reel/reel_watch_sequence`.
pub async fn shorts_more(api: &Api, seed_video_id: &str, continuation: Option<&str>) -> anyhow::Result<YtShortsPage> {
    let authed = api.account().is_some();
    let mut token = match continuation {
        Some(t) if !t.is_empty() => t.to_owned(),
        _ => {
            let body = json!({
                "playerRequest": { "videoId": seed_video_id },
                "disablePlayerResponse": true,
            });
            let riw = match post(api, "reel/reel_item_watch", body.clone(), authed).await {
                Ok(v) => v,
                Err(_) if authed => post(api, "reel/reel_item_watch", body, false).await?,
                Err(e) => return Err(e),
            };
            find_continuation_token(&riw)
                .ok_or_else(|| anyhow::anyhow!(crate::tr!("yt-err-shorts-token")))?
        }
    };

    let mut page = {
        let body = json!({ "sequenceParams": token });
        let seq = match post(api, "reel/reel_watch_sequence", body.clone(), authed).await {
            Ok(v) => v,
            Err(_) if authed => post(api, "reel/reel_watch_sequence", body, false).await?,
            Err(e) => return Err(e),
        };
        parse_reel_sequence_page(&seq)
    };

    // Initial seed sequence often returns only 1 entry + a continuation for ~10 more; follow it once.
    if page.shorts.len() < 5
        && let Some(next_tok) = page.continuation.clone()
        && next_tok != token
    {
        token = next_tok;
        let body = json!({ "sequenceParams": token });
        if let Ok(seq2) = post(api, "reel/reel_watch_sequence", body, authed).await {
            let page2 = parse_reel_sequence_page(&seq2);
            let mut seen: HashSet<String> = page.shorts.iter().map(|v| v.id.clone()).collect();
            page.shorts.extend(page2.shorts.into_iter().filter(|v| seen.insert(v.id.clone())));
            page.continuation = page2.continuation;
        }
    }

    Ok(page)
}

fn find_subscribed_bool(v: &Value) -> Option<bool> {
    match v {
        Value::Object(map) => {
            if let Some(sub) = map.get("subscribeButtonRenderer").and_then(|b| b["subscribed"].as_bool()) {
                return Some(sub);
            }
            if let Some(sub) = map.get("subscribeButtonViewModel").and_then(|b| b["isSubscribed"].as_bool()) {
                return Some(sub);
            }
            for child in map.values() {
                if let Some(found) = find_subscribed_bool(child) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(arr) => arr.iter().find_map(find_subscribed_bool),
        _ => None,
    }
}

fn parse_channel(channel_id: &str, tab: YtChannelTab, v: &Value) -> YtChannelPage {
    let mut feed = parse_feed(v);
    let mut playlists = Vec::new();
    let mut seen_p = HashSet::new();
    if tab == YtChannelTab::Playlists {
        collect_playlists(v, &mut playlists, &mut seen_p);
    }
    let hdr = &v["header"]["pageHeaderRenderer"];
    let c4 = &v["header"]["c4TabbedHeaderRenderer"];
    let meta = &v["metadata"]["channelMetadataRenderer"];

    let name = non_empty_text(&hdr["pageTitle"])
        .or_else(|| non_empty_text(&c4["title"]))
        .or_else(|| meta["title"].as_str().map(str::to_owned))
        .unwrap_or_else(|| channel_id.to_owned());
    let description = meta["description"].as_str().map(str::to_owned);
    let avatar = thumbs_of(&hdr["content"]["pageHeaderViewModel"]["image"]["decoratedAvatarViewModel"]["avatar"]["avatarViewModel"]["image"])
        .into_iter()
        .last()
        .or_else(|| thumbs_of(&c4["avatar"]).into_iter().last())
        .or_else(|| thumbs_of(&meta["avatar"]).into_iter().last())
        .map(|t| t.url);
    let banner = thumbs_of(&hdr["content"]["pageHeaderViewModel"]["banner"]["imageBannerViewModel"]["image"])
        .into_iter()
        .last()
        .or_else(|| thumbs_of(&c4["banner"]).into_iter().last())
        .map(|t| t.url);
    let mut subs = non_empty_text(&c4["subscriberCountText"]);
    if subs.is_none()
        && let Some(rows) = hdr["content"]["pageHeaderViewModel"]["metadata"]["contentMetadataViewModel"]["metadataRows"].as_array()
    {
        for row in rows {
            if let Some(parts) = row["metadataParts"].as_array() {
                for part in parts {
                    if let Some(t) = non_empty_text(&part["text"]) {
                        let low = t.to_lowercase();
                        if low.contains("abone") || low.contains("subscriber") {
                            subs = Some(t);
                            break;
                        }
                    }
                }
            }
            if subs.is_some() {
                break;
            }
        }
    }
    let subscribed = find_subscribed_bool(&v["header"]);
    let handle = meta["vanityChannelUrl"]
        .as_str()
        .and_then(|u| u.rsplit('/').next())
        .map(str::to_owned);

    for vid in feed.videos.iter_mut().chain(feed.shorts.iter_mut()) {
        if vid.channel.is_empty() {
            vid.channel = name.clone();
        }
        if vid.channel_id.is_none() {
            vid.channel_id = Some(channel_id.to_owned());
        }
    }

    YtChannelPage {
        id: channel_id.to_owned(),
        tab,
        name,
        handle,
        subs,
        subscribed,
        description,
        avatar,
        banner,
        videos: feed.videos,
        shorts: feed.shorts,
        playlists,
        continuation: feed.continuation,
    }
}

fn parse_watch_next(video_id: &str, v: &Value) -> YtWatchData {
    let mut data = YtWatchData::default();
    let results = &v["contents"]["twoColumnWatchNextResults"];

    let mut title = String::new();
    let mut channel = String::new();
    let mut channel_id = None;
    let mut likes = None;
    let mut views = None;
    let mut date = None;
    let mut description = String::new();
    let mut subs = None;
    let mut subscribed = None;
    let mut channel_avatar = None;

    if let Some(items) = results["results"]["results"]["contents"].as_array() {
        for item in items {
            let p = &item["videoPrimaryInfoRenderer"];
            if !p.is_null() {
                title = text_of(&p["title"]).trim().to_owned();
                views = non_empty_text(&p["viewCount"]["videoViewCountRenderer"]["viewCount"])
                    .or_else(|| non_empty_text(&p["viewCount"]["videoViewCountRenderer"]["shortViewCount"]));
                date = non_empty_text(&p["dateText"]);
                if let Some(btns) = p["videoActions"]["menuRenderer"]["topLevelButtons"].as_array() {
                    for b in btns {
                        if let Some(t) = b["segmentedLikeDislikeButtonViewModel"]["likeButtonViewModel"]["likeButtonViewModel"]["toggleButtonViewModel"]["toggleButtonViewModel"]["defaultButtonViewModel"]["buttonViewModel"]["title"].as_str() {
                            if !t.is_empty() {
                                likes = Some(t.to_owned());
                            }
                        }
                    }
                }
            }
            let s = &item["videoSecondaryInfoRenderer"];
            if !s.is_null() {
                let owner = &s["owner"]["videoOwnerRenderer"];
                if !owner.is_null() {
                    if let Some(ch) = non_empty_text(&owner["title"]) {
                        channel = ch;
                    }
                    channel_id = first_browse_id(&owner["title"]).or_else(|| {
                        owner["navigationEndpoint"]["browseEndpoint"]["browseId"].as_str().map(str::to_owned)
                    });
                    subs = non_empty_text(&owner["subscriberCountText"]);
                    subscribed = find_subscribed_bool(s);
                    channel_avatar = thumbs_of(&owner["thumbnail"]).into_iter().last().map(|t| t.url);
                }
                let desc = text_of(&s["attributedDescription"]);
                if !desc.trim().is_empty() {
                    description = desc;
                } else {
                    let alt = text_of(&s["description"]);
                    if !alt.trim().is_empty() {
                        description = alt;
                    }
                }
            }
        }
    }

    if !title.is_empty() || !channel.is_empty() {
        data.video = Some(YtVideo {
            id: video_id.to_owned(),
            title: if title.is_empty() { video_id.to_owned() } else { title },
            channel,
            channel_id,
            thumbs: vec![
                Thumb { url: format!("https://i.ytimg.com/vi/{video_id}/hqdefault.jpg"), width: 480, height: 360 },
                Thumb { url: format!("https://i.ytimg.com/vi/{video_id}/maxresdefault.jpg"), width: 1280, height: 720 },
            ],
            duration: None,
            duration_secs: None,
            views: views.clone(),
            published: date.clone(),
            is_live: false,
            watched_ratio: None,
        });
    }
    data.description = description;
    data.chapters = parse_chapters(&data.description);
    data.likes = likes;
    data.views = views;
    data.date = date;
    data.subs = subs;
    data.subscribed = subscribed;
    data.channel_avatar = channel_avatar;
    data.ask = parse_ask_bootstrap(v);

    let mut seen = HashSet::new();
    seen.insert(video_id.to_owned());
    let mut cont = None;
    let mut ignored_shorts = Vec::new();
    walk_feed(&results["secondaryResults"]["secondaryResults"], &mut data.related, &mut ignored_shorts, &mut seen, &mut cont);
    data
}

pub(crate) fn parse_chapters(description: &str) -> Vec<YtChapter> {
    let clean_title = |s: &str| -> String {
        s.trim()
            .trim_matches(|c: char| matches!(c, '-' | '–' | '—' | '|' | ':' | '•' | '·'))
            .trim()
            .to_owned()
    };
    let extract_ts = |tok: &str| -> Option<u32> {
        let stripped = tok.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | ',' | '.' | ';'));
        parse_duration_secs(stripped)
    };
    let mut found = Vec::new();
    for raw in description.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() < 2 {
            continue;
        }
        if let Some(secs) = extract_ts(tokens[0]) {
            let title = clean_title(&tokens[1..].join(" "));
            if !title.is_empty() {
                found.push(YtChapter { start_secs: secs, title });
            }
        } else if let Some(secs) = extract_ts(tokens[tokens.len() - 1]) {
            let title = clean_title(&tokens[..tokens.len() - 1].join(" "));
            if !title.is_empty() {
                found.push(YtChapter { start_secs: secs, title });
            }
        }
    }
    let mut strictly_inc = Vec::with_capacity(found.len());
    for ch in found {
        if strictly_inc.last().is_some_and(|prev: &YtChapter| ch.start_secs <= prev.start_secs) {
            continue;
        }
        strictly_inc.push(ch);
    }
    if strictly_inc.len() >= 2 { strictly_inc } else { Vec::new() }
}

fn parse_captions_info(v: &Value) -> YtCaptionsInfo {
    let r = &v["captions"]["playerCaptionsTracklistRenderer"];
    let tracks = r["captionTracks"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|t| {
                    let base_url = t["baseUrl"].as_str()?.to_owned();
                    let language_code = t["languageCode"].as_str().unwrap_or("und").to_owned();
                    let is_auto = t["kind"].as_str() == Some("asr");
                    let name = non_empty_text(&t["name"]).unwrap_or_else(|| language_code.clone());
                    let is_translatable = t["isTranslatable"].as_bool().unwrap_or(false);
                    let vss_id = t["vssId"].as_str().unwrap_or(&language_code).to_owned();
                    Some(YtCaptionTrack { base_url, language_code, name, is_auto, is_translatable, vss_id })
                })
                .collect()
        })
        .unwrap_or_default();

    let translation_langs = r["translationLanguages"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|l| {
                    let code = l["languageCode"].as_str()?.to_owned();
                    let name = non_empty_text(&l["languageName"]).unwrap_or_else(|| code.clone());
                    Some(YtTranslationLang { code, name })
                })
                .collect()
        })
        .unwrap_or_default();

    YtCaptionsInfo { tracks, translation_langs }
}

fn default_translation_langs() -> Vec<YtTranslationLang> {
    [
        ("tr", "Türkçe"),
        ("en", "English"),
        ("de", "Deutsch"),
        ("fr", "Français"),
        ("es", "Español"),
        ("it", "Italiano"),
        ("pt", "Português"),
        ("ru", "Русский"),
        ("ja", "日本語"),
        ("ko", "한국어"),
        ("ar", "العربية"),
        ("zh-Hans", "中文 (简体)"),
    ]
    .into_iter()
    .map(|(code, name)| YtTranslationLang { code: code.to_owned(), name: name.to_owned() })
    .collect()
}

pub(crate) fn build_timedtext_url(base_url: &str, tlang: Option<&str>) -> String {
    let (base, query) = match base_url.split_once('?') {
        Some((b, q)) => (b, q),
        None => (base_url, ""),
    };
    let mut params: Vec<&str> = query
        .split('&')
        .filter(|p| !p.is_empty() && !p.starts_with("fmt=") && !p.starts_with("tlang="))
        .collect();
    params.push("fmt=json3");
    let tlang_pair;
    if let Some(code) = tlang.filter(|c| !c.is_empty()) {
        tlang_pair = format!("tlang={code}");
        params.push(&tlang_pair);
    }
    format!("{base}?{}", params.join("&"))
}

pub(crate) fn parse_json3_captions(body: &str) -> Vec<YtCaptionCue> {
    let Ok(v) = serde_json::from_str::<Value>(body) else { return Vec::new() };
    let Some(events) = v["events"].as_array() else { return Vec::new() };
    let mut cues: Vec<YtCaptionCue> = Vec::new();
    for ev in events {
        let Some(start_ms) = ev["tStartMs"].as_u64() else { continue };
        let Some(segs) = ev["segs"].as_array() else { continue };
        let mut raw = String::new();
        for s in segs {
            if let Some(txt) = s["utf8"].as_str() {
                raw.push_str(txt);
            }
        }
        let cleaned = raw
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        if cleaned.is_empty() {
            continue;
        }
        let dur_ms = ev["dDurationMs"].as_u64().unwrap_or(0);
        cues.push(YtCaptionCue {
            start_ms,
            end_ms: if dur_ms > 0 { start_ms.saturating_add(dur_ms) } else { start_ms },
            text: cleaned,
        });
    }
    for i in 0..cues.len() {
        if cues[i].end_ms <= cues[i].start_ms {
            let next_start = cues.get(i + 1).map(|c| c.start_ms).unwrap_or(cues[i].start_ms + 4000);
            cues[i].end_ms = next_start.min(cues[i].start_ms + 5000).max(cues[i].start_ms + 800);
        }
    }
    cues
}

fn unescape_xml(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&apos;", "'")
}

pub(crate) fn parse_xml_captions(body: &str) -> Vec<YtCaptionCue> {
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(pos) = rest.find("<text ") {
        rest = &rest[pos + 6..];
        let Some(tag_end) = rest.find('>') else { break };
        let attrs = &rest[..tag_end];
        rest = &rest[tag_end + 1..];
        let Some(close) = rest.find("</text>") else { break };
        let inner = &rest[..close];
        rest = &rest[close + 7..];

        let attr_f64 = |key: &str| -> Option<f64> {
            let pat = format!("{key}=\"");
            let idx = attrs.find(&pat)? + pat.len();
            let end = attrs[idx..].find('"')?;
            attrs[idx..idx + end].parse::<f64>().ok()
        };
        let Some(start_s) = attr_f64("start") else { continue };
        let dur_s = attr_f64("dur").unwrap_or(3.0).max(0.5);
        let text = unescape_xml(inner)
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        if text.is_empty() {
            continue;
        }
        let start_ms = (start_s.max(0.0) * 1000.0) as u64;
        let end_ms = start_ms.saturating_add((dur_s * 1000.0) as u64);
        out.push(YtCaptionCue { start_ms, end_ms, text });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_duration_formats() {
        assert_eq!(parse_duration_secs("3:45"), Some(225));
        assert_eq!(parse_duration_secs("1:02:03"), Some(3723));
        assert_eq!(parse_duration_secs("LIVE"), None);
    }

    #[test]
    fn parses_video_renderer_and_search() {
        let sample = json!({
            "contents": {
                "twoColumnSearchResultsRenderer": {
                    "primaryContents": {
                        "sectionListRenderer": {
                            "contents": [{
                                "itemSectionRenderer": {
                                    "contents": [
                                        {
                                            "videoRenderer": {
                                                "videoId": "dQw4w9WgXcQ",
                                                "title": { "runs": [{ "text": "Sample Video" }] },
                                                "ownerText": { "runs": [{ "text": "Sample Channel", "navigationEndpoint": { "browseEndpoint": { "browseId": "UCuAXFkgsw1L7xaCfnd5JJOw" } } }] },
                                                "lengthText": { "simpleText": "3:33" },
                                                "shortViewCountText": { "simpleText": "1.5B views" },
                                                "publishedTimeText": { "simpleText": "15 years ago" },
                                                "thumbnail": { "thumbnails": [{ "url": "https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg", "width": 480, "height": 360 }] }
                                            }
                                        },
                                        {
                                            "continuationItemRenderer": {
                                                "continuationEndpoint": {
                                                    "continuationCommand": { "token": "CONT_TOKEN_1" }
                                                }
                                            }
                                        }
                                    ]
                                }
                            }]
                        }
                    }
                }
            }
        });
        let page = parse_search(&sample);
        assert_eq!(page.videos.len(), 1);
        assert_eq!(page.videos[0].id, "dQw4w9WgXcQ");
        assert_eq!(page.videos[0].duration_secs, Some(213));
        assert_eq!(page.videos[0].channel_id.as_deref(), Some("UCuAXFkgsw1L7xaCfnd5JJOw"));
        assert_eq!(page.continuation.as_deref(), Some("CONT_TOKEN_1"));
        let tr = page.videos[0].into_track();
        assert!(tr.video);
        assert_eq!(tr.duration, Some(213));
    }

    #[test]
    fn parses_lockup_and_watch_next() {
        let sample = json!({
            "contents": {
                "twoColumnWatchNextResults": {
                    "results": {
                        "results": {
                            "contents": [
                                {
                                    "videoPrimaryInfoRenderer": {
                                        "title": { "runs": [{ "text": "Watched Title" }] },
                                        "viewCount": { "videoViewCountRenderer": { "viewCount": { "simpleText": "420K views" } } },
                                        "dateText": { "simpleText": "Jan 1, 2026" }
                                    }
                                },
                                {
                                    "videoSecondaryInfoRenderer": {
                                        "owner": {
                                            "videoOwnerRenderer": {
                                                "title": { "runs": [{ "text": "Creator", "navigationEndpoint": { "browseEndpoint": { "browseId": "UC1234567890" } } }] },
                                                "subscriberCountText": { "simpleText": "100K subscribers" }
                                            }
                                        },
                                        "attributedDescription": { "content": "Video description text" }
                                    }
                                }
                            ]
                        }
                    },
                    "secondaryResults": {
                        "secondaryResults": {
                            "results": [
                                {
                                    "lockupViewModel": {
                                        "contentId": "9bZkp7q19f0",
                                        "metadata": {
                                            "lockupMetadataViewModel": {
                                                "title": { "content": "Related Video" },
                                                "metadata": {
                                                    "contentMetadataViewModel": {
                                                        "metadataRows": [
                                                            { "metadataParts": [{ "text": { "content": "Other Channel" } }] },
                                                            { "metadataParts": [{ "text": { "content": "50M views" } }, { "text": { "content": "1 year ago" } }] }
                                                        ]
                                                    }
                                                }
                                            }
                                        },
                                        "contentImage": {
                                            "thumbnailViewModel": {
                                                "image": { "thumbnails": [{ "url": "//i.ytimg.com/vi/9bZkp7q19f0/hqdefault.jpg", "width": 480, "height": 360 }] },
                                                "overlays": [{
                                                    "thumbnailBottomOverlayViewModel": {
                                                        "badges": [{ "thumbnailBadgeViewModel": { "text": "4:12" } }]
                                                    }
                                                }]
                                            }
                                        }
                                    }
                                }
                            ]
                        }
                    }
                }
            }
        });
        let w = parse_watch_next("dQw4w9WgXcQ", &sample);
        assert_eq!(w.video.as_ref().map(|v| v.title.as_str()), Some("Watched Title"));
        assert_eq!(w.description, "Video description text");
        assert_eq!(w.related.len(), 1);
        assert_eq!(w.related[0].id, "9bZkp7q19f0");
        assert_eq!(w.related[0].duration_secs, Some(252));
        assert_eq!(w.related[0].thumbs[0].url, "https://i.ytimg.com/vi/9bZkp7q19f0/hqdefault.jpg");
    }

    #[test]
    fn parses_json3_captions() {
        let json3 = r#"{
            "events": [
                { "tStartMs": 1000, "dDurationMs": 2500, "segs": [{ "utf8": "Merhaba " }, { "utf8": "dünya\n" }] },
                { "tStartMs": 3500, "segs": [{ "utf8": "  \n" }] },
                { "tStartMs": 4000, "segs": [{ "utf8": "İkinci satır" }] }
            ]
        }"#;
        let cues = parse_json3_captions(json3);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].start_ms, 1000);
        assert_eq!(cues[0].end_ms, 3500);
        assert_eq!(cues[0].text, "Merhaba dünya");
        assert_eq!(cues[1].start_ms, 4000);
        assert_eq!(cues[1].end_ms, 8000);
        assert_eq!(cues[1].text, "İkinci satır");
    }

    #[test]
    fn parses_xml_captions_and_urls() {
        let xml = r#"<transcript><text start="1.5" dur="2.25">Hello &amp; &#39;YouTube&#39;</text></transcript>"#;
        let cues = parse_xml_captions(xml);
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].start_ms, 1500);
        assert_eq!(cues[0].end_ms, 3750);
        assert_eq!(cues[0].text, "Hello & 'YouTube'");

        assert_eq!(
            build_timedtext_url("https://www.youtube.com/api/timedtext?v=abc&lang=en&fmt=srv1", Some("tr")),
            "https://www.youtube.com/api/timedtext?v=abc&lang=en&fmt=json3&tlang=tr"
        );
    }

    #[test]
    fn parses_chapters_from_description() {
        let desc = "Açıklama metni\n0:00 Giriş\n01:25 - Ana Bölüm\n[1:02:03] Final";
        let chapters = parse_chapters(desc);
        assert_eq!(chapters.len(), 3);
        assert_eq!(chapters[0], YtChapter { start_secs: 0, title: "Giriş".into() });
        assert_eq!(chapters[1], YtChapter { start_secs: 85, title: "Ana Bölüm".into() });
        assert_eq!(chapters[2], YtChapter { start_secs: 3723, title: "Final".into() });
        assert!(parse_chapters("Yalnızca tek zaman 1:20 burada").is_empty());
    }

    #[test]
    fn separates_shorts_and_parses_home_chips() {
        let sample = json!({
            "header": {
                "feedFilterChipBarRenderer": {
                    "contents": [
                        { "chipCloudChipRenderer": { "text": { "simpleText": "Tümü" }, "isSelected": true } },
                        { "chipCloudChipRenderer": { "text": { "simpleText": "Oyun" }, "navigationEndpoint": { "browseEndpoint": { "params": "EG_OYUN" } } } }
                    ]
                }
            },
            "contents": {
                "richGridRenderer": {
                    "contents": [
                        {
                            "richItemRenderer": {
                                "content": {
                                    "videoRenderer": {
                                        "videoId": "dQw4w9WgXcQ",
                                        "title": { "runs": [{ "text": "Normal Video" }] },
                                        "lengthText": { "simpleText": "3:33" }
                                    }
                                }
                            }
                        },
                        {
                            "richItemRenderer": {
                                "content": {
                                    "shortsLockupViewModel": {
                                        "entityId": "shorts-shelf-item-9bZkp7q19f0",
                                        "overlayMetadata": { "primaryText": { "content": "Short Clip" }, "secondaryText": { "content": "1.2M" } }
                                    }
                                }
                            }
                        }
                    ]
                }
            }
        });
        let feed = parse_feed(&sample);
        assert_eq!(feed.videos.len(), 1);
        assert_eq!(feed.videos[0].id, "dQw4w9WgXcQ");
        assert_eq!(feed.shorts.len(), 1);
        assert_eq!(feed.shorts[0].id, "9bZkp7q19f0");
        assert_eq!(feed.chips.len(), 2);
        assert_eq!(feed.chips[0].label, "Tümü");
        assert!(feed.chips[0].selected);
        assert_eq!(feed.chips[1].params.as_deref(), Some("EG_OYUN"));
    }

    #[test]
    fn shorts_lockup_extracts_thumbnail_from_sources_and_reel_endpoint() {
        let with_sources = json!({
            "entityId": "shorts-shelf-item-abcdefghijk",
            "thumbnail": { "sources": [{ "url": "https://i.ytimg.com/vi/abcdefghijk/frame0.jpg", "width": 405, "height": 720 }] },
            "overlayMetadata": { "primaryText": { "content": "One" } }
        });
        let v1 = video_from_shorts_lockup(&with_sources).expect("lockup with thumbnail.sources");
        assert_eq!(v1.thumbs.len(), 1);
        assert_eq!(v1.thumbs[0].url, "https://i.ytimg.com/vi/abcdefghijk/frame0.jpg");

        let with_reel = json!({
            "onTap": {
                "innertubeCommand": {
                    "reelWatchEndpoint": {
                        "videoId": "lmnopqrstuv",
                        "thumbnail": { "thumbnails": [{ "url": "//i.ytimg.com/vi/lmnopqrstuv/hq2.jpg", "width": 480, "height": 360 }] }
                    }
                }
            },
            "overlayMetadata": { "primaryText": { "content": "Two" } }
        });
        let v2 = video_from_shorts_lockup(&with_reel).expect("lockup with reelWatchEndpoint thumbnail");
        assert_eq!(v2.thumbs.len(), 1);
        assert_eq!(v2.thumbs[0].url, "https://i.ytimg.com/vi/lmnopqrstuv/hq2.jpg");
    }

    #[test]
    fn parses_reel_watch_sequence_entries_and_continuation() {
        let seq = json!({
            "entries": [
                {
                    "command": {
                        "reelWatchEndpoint": {
                            "videoId": "K4NfNTzMMyw",
                            "thumbnail": { "thumbnails": [{ "url": "https://i.ytimg.com/vi/K4NfNTzMMyw/frame0.jpg", "width": 1080, "height": 1920 }] },
                            "unserializedPrefetchData": {
                                "playerResponse": {
                                    "videoDetails": {
                                        "title": "Test Short",
                                        "author": "TestChannel",
                                        "channelId": "UC1234567890123456789012",
                                        "viewCount": "12345"
                                    }
                                }
                            }
                        }
                    }
                }
            ],
            "continuationEndpoint": {
                "continuationCommand": { "token": "next-shorts-seq-token-1234567890" }
            }
        });
        let page = parse_reel_sequence_page(&seq);
        assert_eq!(page.shorts.len(), 1);
        assert_eq!(page.shorts[0].id, "K4NfNTzMMyw");
        assert_eq!(page.shorts[0].title, "Test Short");
        assert_eq!(page.shorts[0].channel, "TestChannel");
        assert_eq!(page.continuation.as_deref(), Some("next-shorts-seq-token-1234567890"));
    }

    #[test]
    fn collects_subscribed_channels_from_fechannels_and_guide() {
        let sample = json!({
            "items": [
                {
                    "gridChannelRenderer": {
                        "channelId": "UCaaaaaaaaaaaaaaaaaaaaaa",
                        "title": { "simpleText": "Kanal A" },
                        "thumbnail": { "thumbnails": [{ "url": "//yt3.ggpht.com/a.jpg", "width": 88, "height": 88 }] }
                    }
                },
                {
                    "guideEntryRenderer": {
                        "formattedTitle": { "simpleText": "Kanal B" },
                        "navigationEndpoint": { "browseEndpoint": { "browseId": "UCbbbbbbbbbbbbbbbbbbbbbb" } },
                        "thumbnail": { "thumbnails": [{ "url": "https://yt3.ggpht.com/b.jpg", "width": 88, "height": 88 }] }
                    }
                }
            ]
        });
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        collect_subscribed_channels(&sample, &mut out, &mut seen);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].name, "Kanal A");
        assert_eq!(out[0].thumb.as_deref(), Some("https://yt3.ggpht.com/a.jpg"));
        assert_eq!(out[1].id, "UCbbbbbbbbbbbbbbbbbbbbbb");
        assert_eq!(out[1].name, "Kanal B");
    }

    #[test]
    fn parse_suggestions_extracts_unique_youtube_terms() {
        let sample = json!([
            "minecraft",
            [
                "minecraft parodileri",
                "minecraft ev yapımı",
                "Minecraft Parodileri",
                "",
                "   ",
                "minecraft mod"
            ],
            []
        ]);
        let res = parse_suggestions(&sample);
        assert_eq!(res.len(), 3);
        assert_eq!(res[0].text, "minecraft parodileri");
        assert_eq!(res[0].forget, None);
        assert_eq!(res[1].text, "minecraft ev yapımı");
        assert_eq!(res[2].text, "minecraft mod");
    }

    #[test]
    fn parse_search_extracts_videos_channels_playlists_and_shorts() {
        let sample = json!({
            "contents": {
                "twoColumnSearchResultsRenderer": {
                    "primaryContents": {
                        "sectionListRenderer": {
                            "contents": [
                                {
                                    "itemSectionRenderer": {
                                        "contents": [
                                            {
                                                "channelRenderer": {
                                                    "channelId": "UCxxxxxxxxxxxxxxxxxxxxxx",
                                                    "title": { "simpleText": "Test Channel" }
                                                }
                                            },
                                            {
                                                "videoRenderer": {
                                                    "videoId": "vid11111111",
                                                    "title": { "runs": [{ "text": "Normal YouTube Video" }] },
                                                    "lengthText": { "simpleText": "12:34" }
                                                }
                                            },
                                            {
                                                "shortsLockupViewModel": {
                                                    "entityId": "shorts-shelf-item-srt22222222",
                                                    "overlayMetadata": { "primaryText": { "content": "Short Result" } }
                                                }
                                            }
                                        ]
                                    }
                                }
                            ]
                        }
                    }
                }
            }
        });
        let page = parse_search(&sample);
        assert_eq!(page.channels.len(), 1);
        assert_eq!(page.channels[0].name, "Test Channel");
        assert_eq!(page.videos.len(), 2);
        assert_eq!(page.videos[0].id, "vid11111111");
        assert_eq!(page.videos[1].id, "srt22222222");
    }

    #[test]
    fn parses_remote_watched_ratio_from_renderer_and_lockup() {
        let renderer = json!({
            "videoId": "dQw4w9WgXcQ",
            "title": { "simpleText": "Watched Video" },
            "lengthText": { "simpleText": "4:00" },
            "thumbnailOverlays": [
                { "thumbnailOverlayResumePlaybackRenderer": { "percentDurationWatched": 64 } }
            ]
        });
        let v1 = video_from_renderer(&renderer).expect("renderer video");
        assert!((v1.watched_ratio.unwrap() - 0.64).abs() < 1e-5);

        let lockup = json!({
            "contentId": "9bZkp7q19f0",
            "metadata": { "lockupMetadataViewModel": { "title": { "content": "Lockup Watched" } } },
            "contentImage": {
                "thumbnailViewModel": {
                    "overlays": [
                        {
                            "thumbnailBottomOverlayViewModel": {
                                "progressBar": {
                                    "thumbnailOverlayProgressBarViewModel": { "startPercent": 35 }
                                }
                            }
                        }
                    ]
                }
            }
        });
        let v2 = video_from_lockup(&lockup).expect("lockup video");
        assert!((v2.watched_ratio.unwrap() - 0.35).abs() < 1e-5);
    }

    #[test]
    fn parse_channel_modern_page_header_and_lockup_videos() {
        let sample = json!({
            "header": {
                "pageHeaderRenderer": {
                    "pageTitle": "TestCreator",
                    "content": {
                        "pageHeaderViewModel": {
                            "metadata": {
                                "contentMetadataViewModel": {
                                    "metadataRows": [
                                        { "metadataParts": [{ "text": { "content": "@testcreator" } }] },
                                        { "metadataParts": [{ "text": { "content": "15,8 B abone" } }, { "text": { "content": "120 video" } }] }
                                    ]
                                }
                            }
                        }
                    }
                }
            },
            "contents": {
                "twoColumnBrowseResultsRenderer": {
                    "tabs": [
                        {
                            "tabRenderer": {
                                "selected": true,
                                "content": {
                                    "richGridRenderer": {
                                        "contents": [
                                            {
                                                "richItemRenderer": {
                                                    "content": {
                                                        "lockupViewModel": {
                                                            "contentId": "6C-xmYnZ_Rc",
                                                            "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
                                                            "metadata": {
                                                                "lockupMetadataViewModel": {
                                                                    "title": { "content": "Channel Upload" },
                                                                    "metadata": {
                                                                        "contentMetadataViewModel": {
                                                                            "metadataRows": [
                                                                                {
                                                                                    "metadataParts": [
                                                                                        { "text": { "content": "142 Mn görüntüleme" } },
                                                                                        { "text": { "content": "2 hafta önce" } }
                                                                                    ]
                                                                                }
                                                                            ]
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        ]
                                    }
                                }
                            }
                        }
                    ]
                }
            }
        });
        let ch = parse_channel("UC1234567890123456789012", YtChannelTab::Videos, &sample);
        assert_eq!(ch.name, "TestCreator");
        assert_eq!(ch.subs.as_deref(), Some("15,8 B abone"));
        assert_eq!(ch.videos.len(), 1);
        assert_eq!(ch.videos[0].channel, "TestCreator");
        assert_eq!(ch.videos[0].channel_id.as_deref(), Some("UC1234567890123456789012"));
        assert_eq!(ch.videos[0].views.as_deref(), Some("142 Mn görüntüleme"));
        assert_eq!(ch.videos[0].published.as_deref(), Some("2 hafta önce"));
    }

    #[test]
    fn parse_my_channel_id_from_account_menu() {
        let menu = json!({
            "actions": [{
                "openPopupAction": {
                    "popup": {
                        "multiPageMenuRenderer": {
                            "sections": [{
                                "multiPageMenuSectionRenderer": {
                                    "items": [
                                        {
                                            "compactLinkRenderer": {
                                                "icon": { "iconType": "ACCOUNT_BOX" },
                                                "navigationEndpoint": {
                                                    "browseEndpoint": { "browseId": "UCMyChannel1234567890" }
                                                }
                                            }
                                        }
                                    ]
                                }
                            }]
                        }
                    }
                }
            }]
        });
        assert_eq!(parse_my_channel_id(&menu).as_deref(), Some("UCMyChannel1234567890"));
    }

    #[test]
    fn ask_bootstrap_and_wire_parsers_handle_youtube_youchat() {
        let next = json!({
            "engagementPanels": [{
                "engagementPanelSectionListRenderer": {
                    "panelIdentifier": "engagement-panel-youchat",
                    "content": {
                        "continuationItemRenderer": {
                            "continuationEndpoint": {
                                "continuationCommand": {
                                    "request": "CONTINUATION_REQUEST_TYPE_GET_PANEL",
                                    "token": "PANEL_TOKEN_1"
                                }
                            }
                        }
                    },
                    "footer": {
                        "chatInputViewModel": {
                            "sendUserQueryCommand": {
                                "innertubeCommand": {
                                    "clickTrackingParams": "CTP_1",
                                    "continuationCommand": {
                                        "request": "CONTINUATION_REQUEST_TYPE_GET_PANEL",
                                        "token": "QUERY_TOKEN_1"
                                    }
                                }
                            }
                        }
                    }
                }
            }]
        });
        let wd = parse_watch_next("dQw4w9WgXcQ", &next);
        let ask = wd.ask.expect("ask bootstrap detected");
        assert_eq!(ask.panel_continuation.as_deref(), Some("PANEL_TOKEN_1"));
        assert_eq!(ask.free_text_cmd.as_ref().unwrap().continuation, "QUERY_TOKEN_1");
        assert_eq!(ask.free_text_cmd.as_ref().unwrap().click_tracking_params.as_deref(), Some("CTP_1"));

        let xssi_json = b")]}'\n{\"onResponseReceivedCommands\":[{\"appendContinuationItemsAction\":{\"continuationItems\":[{\"youChatTextMessageViewModel\":{\"text\":{\"simpleText\":\"Summary at 01:23\"}}},{\"youChatItemViewModel\":{\"chipsData\":{\"chipData\":[{\"text\":{\"content\":\"Key points\"},\"continuation\":\"CHIP_1\"}]}}}]}}]}";
        let frames = decode_ask_wire_frames(xssi_json).unwrap();
        let parsed = parse_ask_panel_response(&frames);
        assert_eq!(parsed.messages, vec!["Summary at 01:23"]);
        assert_eq!(parsed.suggestions.len(), 1);
        assert_eq!(parsed.suggestions[0].label, "Key points");
        assert_eq!(parsed.suggestions[0].continuation, "CHIP_1");

        let mutation = json!({
            "onResponseReceivedCommand": {
                "listMutationCommand": {
                    "operations": {
                        "operations": [{
                            "insertItemSectionContent": {
                                "contents": [{
                                    "youChatItemViewModel": {
                                        "text": { "runs": [{ "text": "Hello " }, { "text": "world" }] },
                                        "sendUserQueryCommand": {
                                            "innertubeCommand": {
                                                "clickTrackingParams": "CTP_2",
                                                "continuationCommand": {
                                                    "request": "CONTINUATION_REQUEST_TYPE_GET_PANEL",
                                                    "token": "QUERY_TOKEN_2"
                                                }
                                            }
                                        }
                                    }
                                }],
                                "insertByPositionInSection": {
                                    "position": "INSERTION_POSITION_LAST",
                                    "sectionTargetId": "youchat-section"
                                }
                            }
                        }]
                    }
                }
            }
        });
        let parsed_mut = parse_ask_panel_response(&[mutation]);
        assert_eq!(parsed_mut.messages, vec!["Hello world"]);
        assert_eq!(parsed_mut.free_text_cmd.unwrap().continuation, "QUERY_TOKEN_2");

        let body1 = br#"{"onResponseReceivedCommands":[]}"#;
        let body2 = br#"{"a":1}"#;
        let mut lp = Vec::new();
        lp.extend_from_slice(format!("{}\n", body1.len()).as_bytes());
        lp.extend_from_slice(body1);
        lp.extend_from_slice(format!("\n{}\r\n", body2.len()).as_bytes());
        lp.extend_from_slice(body2);
        assert_eq!(decode_ask_wire_frames(&lp).unwrap().len(), 2);

        let ndjson = b"{\"a\":1}\n{\"b\":2}\n";
        assert_eq!(decode_ask_wire_frames(ndjson).unwrap().len(), 2);
    }
}
