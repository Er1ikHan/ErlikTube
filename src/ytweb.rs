//! Native YouTube (`www.youtube.com`) InnerTube `WEB` client: Home, Subscriptions,
//! Library (History / Watch Later / Liked / Playlists), Full YouTube Search, Channel
//! pages, and Watch (`next`) metadata + Up Next recommendations.
//!
//! Reuses `ytmapi::Api`'s Google session (`webmusic::Session::sign(..., ORIGIN)`)
//! and `proxy::http()`. Parsed `YtVideo` items convert directly to `model::Track` so
//! existing audio, OpenH264 video (`video.rs`), Queue, and SponsorBlock pipelines work
//! unchanged.

use std::collections::HashSet;
use std::time::Duration;

use serde_json::{Value, json};

use crate::model::{Link, Thumb, Track};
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
            Self::All => "Tümü",
            Self::Videos => "Videolar",
            Self::Channels => "Kanallar",
            Self::Playlists => "Oynatma Listeleri",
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

#[derive(Clone, Debug, Default, PartialEq)]
pub struct YtFeedPage {
    pub videos: Vec<YtVideo>,
    pub continuation: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct YtSearchPage {
    pub videos: Vec<YtVideo>,
    pub channels: Vec<YtChannelItem>,
    pub playlists: Vec<YtPlaylistItem>,
    pub continuation: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct YtChannelPage {
    pub id: String,
    pub name: String,
    pub handle: Option<String>,
    pub subs: Option<String>,
    pub description: Option<String>,
    pub avatar: Option<String>,
    pub banner: Option<String>,
    pub videos: Vec<YtVideo>,
    pub continuation: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct YtWatchData {
    pub video: Option<YtVideo>,
    pub description: String,
    pub likes: Option<String>,
    pub views: Option<String>,
    pub date: Option<String>,
    pub subs: Option<String>,
    pub channel_avatar: Option<String>,
    pub related: Vec<YtVideo>,
}

async fn post(api: &Api, endpoint: &str, mut body: Value, use_auth: bool) -> anyhow::Result<Value> {
    let loc = api.locale();
    body["context"] = json!({
        "client": {
            "clientName": "WEB",
            "clientVersion": WEB_CLIENT_VERSION,
            "hl": loc.hl,
            "gl": loc.gl,
            "utcOffsetMinutes": 0,
        }
    });
    let url = format!("{ORIGIN}/youtubei/v1/{endpoint}?prettyPrint=false");
    let http = crate::proxy::http();
    let mut req = http
        .post(&url)
        .header("User-Agent", webmusic::UA)
        .header("Origin", ORIGIN)
        .header("Referer", format!("{ORIGIN}/"))
        .header("X-YouTube-Client-Name", "1")
        .header("X-YouTube-Client-Version", WEB_CLIENT_VERSION)
        .timeout(Duration::from_secs(12))
        .json(&body);

    let session = if use_auth { api.account() } else { None };
    if let Some(ref s) = session {
        req = s.sign(req, ORIGIN)?;
    } else {
        req = req.header("Cookie", CONSENT);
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

pub async fn home(api: &Api, continuation: Option<&str>) -> anyhow::Result<YtFeedPage> {
    let body = match continuation {
        Some(c) => json!({ "continuation": c }),
        None => json!({ "browseId": "FEwhat_to_watch" }),
    };
    let v = post(api, "browse", body, true).await?;
    let mut feed = parse_feed(&v);
    // Anonymous FEwhat_to_watch has no watch history and returns empty: fall back to popular videos.
    if continuation.is_none() && feed.videos.is_empty() {
        let q = if api.locale().gl.eq_ignore_ascii_case("TR") { "trend videolar" } else { "popular videos" };
        if let Ok(sr) = search(api, q, YtSearchFilter::Videos, None).await {
            feed.videos = sr.videos;
            feed.continuation = sr.continuation;
        }
    }
    Ok(feed)
}

pub async fn subscriptions(api: &Api, continuation: Option<&str>) -> anyhow::Result<YtFeedPage> {
    anyhow::ensure!(api.account().is_some(), "Abonelikler için Google hesabınızla giriş yapın.");
    let body = match continuation {
        Some(c) => json!({ "continuation": c }),
        None => json!({ "browseId": "FEsubscriptions" }),
    };
    let v = post(api, "browse", body, true).await?;
    Ok(parse_feed(&v))
}

pub async fn history(api: &Api, continuation: Option<&str>) -> anyhow::Result<YtFeedPage> {
    anyhow::ensure!(api.account().is_some(), "İzleme geçmişi için giriş yapın.");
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

pub async fn user_playlists(api: &Api) -> anyhow::Result<Vec<YtPlaylistItem>> {
    anyhow::ensure!(api.account().is_some(), "Listeler için giriş yapın.");
    let v = post(api, "browse", json!({ "browseId": "FEplaylist_aggregation" }), true).await?;
    let mut playlists = Vec::new();
    let mut seen = HashSet::new();
    collect_playlists(&v, &mut playlists, &mut seen);
    if playlists.is_empty() {
        let fallback = post(api, "browse", json!({ "browseId": "FElibrary" }), true).await?;
        collect_playlists(&fallback, &mut playlists, &mut seen);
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

pub async fn channel(api: &Api, channel_id: &str, continuation: Option<&str>) -> anyhow::Result<YtChannelPage> {
    let body = match continuation {
        Some(c) => json!({ "continuation": c }),
        // params: Videos tab on channel pages ("EgZ2aWRlb3PyBgQKAjoA")
        None => json!({ "browseId": channel_id, "params": "EgZ2aWRlb3PyBgQKAjoA" }),
    };
    let v = post(api, "browse", body, true).await?;
    Ok(parse_channel(channel_id, &v))
}

pub async fn watch_next(api: &Api, video_id: &str) -> anyhow::Result<YtWatchData> {
    let v = post(api, "next", json!({ "videoId": video_id }), true).await?;
    Ok(parse_watch_next(video_id, &v))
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
    if duration.is_none() {
        if let Some(overlays) = r["thumbnailOverlays"].as_array() {
            for ov in overlays {
                if let Some(t) = non_empty_text(&ov["thumbnailOverlayTimeStatusRenderer"]["text"]) {
                    duration = Some(t);
                    break;
                }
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
        for (idx, row) in rows.iter().enumerate() {
            let parts: Vec<String> = row["metadataParts"]
                .as_array()
                .map(|p| p.iter().filter_map(|x| non_empty_text(&x["text"])).collect())
                .unwrap_or_default();
            if idx == 0 && channel.is_empty() {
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
    if let Some(overlays) = thumb_vm["overlays"].as_array() {
        for ov in overlays {
            if let Some(badges) = ov["thumbnailBottomOverlayViewModel"]["badges"].as_array() {
                for b in badges {
                    if let Some(t) = non_empty_text(&b["thumbnailBadgeViewModel"]["text"]) {
                        duration = Some(t);
                        break;
                    }
                }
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

fn walk_feed(v: &Value, videos: &mut Vec<YtVideo>, seen: &mut HashSet<String>, cont: &mut Option<String>) {
    match v {
        Value::Object(map) => {
            for key in ["videoRenderer", "gridVideoRenderer", "compactVideoRenderer", "playlistVideoRenderer"] {
                if let Some(r) = map.get(key) {
                    if let Some(vid) = video_from_renderer(r) {
                        if seen.insert(vid.id.clone()) {
                            videos.push(vid);
                        }
                    }
                    return;
                }
            }
            if let Some(l) = map.get("lockupViewModel") {
                if let Some(vid) = video_from_lockup(l) {
                    if seen.insert(vid.id.clone()) {
                        videos.push(vid);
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
                walk_feed(child, videos, seen, cont);
            }
        }
        Value::Array(arr) => {
            for child in arr {
                walk_feed(child, videos, seen, cont);
            }
        }
        _ => {}
    }
}

fn parse_feed(v: &Value) -> YtFeedPage {
    let mut out = YtFeedPage::default();
    let mut seen = HashSet::new();
    walk_feed(v, &mut out.videos, &mut seen, &mut out.continuation);
    out
}

fn collect_playlists(v: &Value, out: &mut Vec<YtPlaylistItem>, seen: &mut HashSet<String>) {
    match v {
        Value::Object(map) => {
            for key in ["playlistRenderer", "gridPlaylistRenderer"] {
                if let Some(p) = map.get(key) {
                    if let Some(pl) = playlist_from_renderer(p) {
                        if seen.insert(pl.id.clone()) {
                            out.push(pl);
                        }
                    }
                }
            }
            if let Some(l) = map.get("lockupViewModel") {
                if l["contentType"].as_str() == Some("LOCKUP_CONTENT_TYPE_PLAYLIST") {
                    if let Some(id) = l["contentId"].as_str().filter(|s| !s.is_empty()) {
                        let meta = &l["metadata"]["lockupMetadataViewModel"];
                        let title = non_empty_text(&meta["title"]).unwrap_or_else(|| id.to_owned());
                        let thumb = thumbs_of(&l["contentImage"]["collectionThumbnailViewModel"]["primaryThumbnail"]["thumbnailViewModel"]["image"])
                            .into_iter()
                            .last()
                            .map(|t| t.url);
                        if seen.insert(id.to_owned()) {
                            out.push(YtPlaylistItem {
                                id: id.to_owned(),
                                title,
                                channel: None,
                                thumb,
                                count: None,
                            });
                        }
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
            if let Some(r) = map.get("videoRenderer") {
                if let Some(vid) = video_from_renderer(r) {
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

fn parse_channel(channel_id: &str, v: &Value) -> YtChannelPage {
    let feed = parse_feed(v);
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
    let subs = non_empty_text(&c4["subscriberCountText"]);
    let handle = meta["vanityChannelUrl"]
        .as_str()
        .and_then(|u| u.rsplit('/').next())
        .map(str::to_owned);

    YtChannelPage {
        id: channel_id.to_owned(),
        name,
        handle,
        subs,
        description,
        avatar,
        banner,
        videos: feed.videos,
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
        });
    }
    data.description = description;
    data.likes = likes;
    data.views = views;
    data.date = date;
    data.subs = subs;
    data.channel_avatar = channel_avatar;

    let mut seen = HashSet::new();
    seen.insert(video_id.to_owned());
    let mut cont = None;
    walk_feed(&results["secondaryResults"]["secondaryResults"], &mut data.related, &mut seen, &mut cont);
    data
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
}
