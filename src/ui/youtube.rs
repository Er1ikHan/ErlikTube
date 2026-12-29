//! Native YouTube (`AppMode::YouTube`) pages, captions (CC), chapters, right-click
//! context menus, Watch queue panel, Theater/Loop/Shortcuts, Channel tabs, startup
//! mode picker, and floating Pop-Out Picture-in-Picture viewport (`pip_popup`).

use std::time::Duration;

use egui::{Align2, Color32, CornerRadius, Rect, RichText, Sense, Ui, Vec2, ViewportBuilder, ViewportCommand, ViewportId, pos2, vec2};

use super::{Action, App, AppMode, Page, fmt_time, nowplaying, widgets};
use crate::backend::Req;
use crate::model::{Target, Track};
use super::queue::Repeat;
use crate::theme::{self, icon};
use crate::ytm::SongRating;
use crate::ytweb::{
    YtAskBootstrap, YtAskCommand, YtAskMessage, YtAskSuggestion,
    YtCaptionCue, YtCaptionTrack, YtChannelItem, YtChannelPage, YtChannelTab, YtChapter,
    YtFeedPage, YtLibKind, YtPlaylistItem, YtSearchFilter, YtSearchPage, YtTranslationLang,
    YtVideo, YtWatchData,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum YtCcColor {
    #[default]
    White,
    Yellow,
    Cyan,
    Green,
}

impl YtCcColor {
    pub const ALL: [Self; 4] = [Self::White, Self::Yellow, Self::Cyan, Self::Green];

    pub fn key(self) -> &'static str {
        match self {
            Self::White => "white",
            Self::Yellow => "yellow",
            Self::Cyan => "cyan",
            Self::Green => "green",
        }
    }

    pub fn from_key(s: &str) -> Self {
        match s {
            "yellow" => Self::Yellow,
            "cyan" => Self::Cyan,
            "green" => Self::Green,
            _ => Self::White,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::White => crate::tr!("yt-cc-color-white"),
            Self::Yellow => crate::tr!("yt-cc-color-yellow"),
            Self::Cyan => crate::tr!("yt-cc-color-cyan"),
            Self::Green => crate::tr!("yt-cc-color-green"),
        }
    }

    pub fn color32(self) -> Color32 {
        match self {
            Self::White => Color32::WHITE,
            Self::Yellow => Color32::from_rgb(255, 232, 82),
            Self::Cyan => Color32::from_rgb(100, 235, 255),
            Self::Green => Color32::from_rgb(120, 255, 130),
        }
    }
}

/// How many watched videos keep their thumbnail progress bar.
const WATCH_PROGRESS_KEPT: usize = 500;

/// Saved watch ratio (`0.0..=1.0`) per video ID, oldest first.
#[derive(Default, Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct WatchProgress(Vec<(String, f32)>);

impl WatchProgress {
    /// Record playback progress for `id` at `at_secs` out of `duration_secs`.
    /// Ignores the first second so opening a previously watched video does not wipe its bar.
    pub fn note(&mut self, id: &str, at_secs: f32, duration_secs: f32) {
        if id.is_empty() || !at_secs.is_finite() || !duration_secs.is_finite() || duration_secs <= 0.0 || at_secs < 1.0 {
            return;
        }
        let raw = (at_secs / duration_secs).clamp(0.0, 1.0);
        let ratio = if raw >= 0.98 { 1.0 } else { raw };
        self.set_ratio(id, ratio);
    }

    /// Mark `id` as watched to completion (`1.0`).
    pub fn mark_completed(&mut self, id: &str) {
        if !id.is_empty() {
            self.set_ratio(id, 1.0);
        }
    }

    fn set_ratio(&mut self, id: &str, ratio: f32) {
        let ratio = ratio.clamp(0.0, 1.0);
        if let Some(pos) = self.0.iter().position(|(k, _)| k == id) {
            self.0.remove(pos);
        }
        self.0.push((id.to_owned(), ratio));
        if self.0.len() > WATCH_PROGRESS_KEPT {
            let extra = self.0.len() - WATCH_PROGRESS_KEPT;
            self.0.drain(..extra);
        }
    }

    /// Local saved watch ratio (`0.0..=1.0`) for `id`, if > 0.
    pub fn ratio(&self, id: &str) -> Option<f32> {
        self.0
            .iter()
            .rev()
            .find(|(k, _)| k == id)
            .map(|&(_, r)| r)
            .filter(|r| r.is_finite() && *r > 0.0)
            .map(|r| r.clamp(0.0, 1.0))
    }

    /// Prefer local saved watch progress, falling back to YouTube's reported progress.
    pub fn effective_ratio(&self, id: &str, remote: Option<f32>) -> Option<f32> {
        self.ratio(id).or_else(|| remote.filter(|r| r.is_finite() && *r > 0.0).map(|r| r.clamp(0.0, 1.0)))
    }
}

pub struct YtState {
    pub home_chip: Option<String>,
    pub shorts_hidden: bool,
    pub home: Option<YtFeedPage>,
    pub home_loading: bool,
    pub home_loading_since: Option<f64>,
    pub home_error: Option<String>,

    pub subscriptions: Option<YtFeedPage>,
    pub subs_loading: bool,
    pub subs_loading_since: Option<f64>,
    pub subs_error: Option<String>,
    pub subs_channels_expanded: bool,

    pub lib_history: Option<YtFeedPage>,
    pub lib_watch_later: Option<YtFeedPage>,
    pub lib_liked: Option<YtFeedPage>,
    pub lib_playlists: Option<Vec<YtPlaylistItem>>,
    pub lib_loading: bool,
    pub lib_loading_since: Option<f64>,
    pub lib_error: Option<String>,

    pub search_query: String,
    pub search_filter: YtSearchFilter,
    pub search_results: Option<YtSearchPage>,
    pub search_loading: bool,
    pub search_loading_since: Option<f64>,
    pub search_error: Option<String>,

    pub channel_id: String,
    pub channel_tab: YtChannelTab,
    pub channel: Option<YtChannelPage>,
    pub channel_loading: bool,
    pub channel_loading_since: Option<f64>,
    pub channel_error: Option<String>,
    pub my_channel_id: Option<String>,
    pub open_my_channel_pending: bool,

    pub watch_id: String,
    pub available_qualities: Vec<u32>,
    pub video_failed_id: Option<String>,
    pub video_failed_sources: Vec<crate::innertube::VideoSource>,
    pub video_fallback_video_id: String,
    pub watch: Option<YtWatchData>,
    pub watch_loading: bool,
    pub watch_error: Option<String>,
    pub desc_expanded: bool,
    pub watch_comments_open: bool,
    pub chapters_expanded: bool,
    pub last_watch_nav_id: String,

    pub theater_mode: bool,
    pub queue_panel_open: bool,

    pub shorts_feed: Vec<YtVideo>,
    pub shorts_index: usize,
    pub shorts_scroll_at: f64,
    pub shorts_comments_open: bool,
    pub shorts_continuation: Option<String>,
    pub shorts_loading_more: bool,

    /// User explicitly toggled audio-only during YouTube playback.
    pub audio_only: bool,

    // Subtitles / Captions (CC)
    /// Always starts OFF (`false`) on app launch; toggling CC remembers preferred language/style.
    pub cc_enabled: bool,
    pub cc_pref_lang: String,
    pub cc_pref_tlang: Option<String>,
    pub cc_font_scale: f32,
    pub cc_bg_opacity: f32,
    pub cc_text_color: YtCcColor,

    pub cc_video_id: String,
    pub cc_tracks: Vec<YtCaptionTrack>,
    pub cc_translation_langs: Vec<YtTranslationLang>,
    pub cc_active_vss: Option<String>,
    pub cc_active_tlang: Option<String>,
    pub cc_cues: Vec<YtCaptionCue>,
    pub cc_loading: bool,
    pub cc_ai_status: Option<String>,
    pub watch_progress: WatchProgress,

    // Playback AI Auto Speed (YouTube Premium smart pacing)
    pub auto_speed: bool,
    pub auto_speed_effective: f32,
    pub auto_speed_last_update: Option<std::time::Instant>,
    pub auto_speed_cues_requested: String,

    // Built-in YouTube "Ask" (Gemini) conversation panel
    pub ask_video_id: String,
    pub ask_open: bool,
    pub ask_loading: bool,
    pub ask_error: Option<String>,
    pub ask_bootstrapped: bool,
    pub ask_input: String,
    pub ask_messages: Vec<YtAskMessage>,
    pub ask_suggestions: Vec<YtAskSuggestion>,
    pub ask_free_text_cmd: Option<YtAskCommand>,
    pub ask_panel_cont: Option<String>,
}

impl Default for YtState {
    fn default() -> Self {
        Self {
            home_chip: None,
            shorts_hidden: false,
            home: None,
            home_loading: false,
            home_loading_since: None,
            home_error: None,
            subscriptions: None,
            subs_loading: false,
            subs_loading_since: None,
            subs_error: None,
            subs_channels_expanded: false,
            lib_history: None,
            lib_watch_later: None,
            lib_liked: None,
            lib_playlists: None,
            lib_loading: false,
            lib_loading_since: None,
            lib_error: None,
            search_query: String::new(),
            search_filter: YtSearchFilter::default(),
            search_results: None,
            search_loading: false,
            search_loading_since: None,
            search_error: None,
            channel_id: String::new(),
            channel_tab: YtChannelTab::Videos,
            channel: None,
            channel_loading: false,
            channel_loading_since: None,
            channel_error: None,
            my_channel_id: None,
            open_my_channel_pending: false,
            watch_id: String::new(),
            available_qualities: Vec::new(),
            video_failed_id: None,
            video_failed_sources: Vec::new(),
            video_fallback_video_id: String::new(),
            watch: None,
            watch_loading: false,
            watch_error: None,
            desc_expanded: false,
            watch_comments_open: false,
            chapters_expanded: false,
            last_watch_nav_id: String::new(),
            theater_mode: false,
            queue_panel_open: true,
            shorts_feed: Vec::new(),
            shorts_index: 0,
            shorts_scroll_at: -10.0,
            shorts_comments_open: false,
            shorts_continuation: None,
            shorts_loading_more: false,
            audio_only: false,
            cc_enabled: false,
            cc_pref_lang: "tr".to_owned(),
            cc_pref_tlang: None,
            cc_font_scale: 1.0,
            cc_bg_opacity: 0.72,
            cc_text_color: YtCcColor::White,
            cc_video_id: String::new(),
            cc_tracks: Vec::new(),
            cc_translation_langs: Vec::new(),
            cc_active_vss: None,
            cc_active_tlang: None,
            cc_cues: Vec::new(),
            cc_loading: false,
            cc_ai_status: None,
            watch_progress: WatchProgress::default(),
            auto_speed: false,
            auto_speed_effective: 1.0,
            auto_speed_last_update: None,
            auto_speed_cues_requested: String::new(),
            ask_video_id: String::new(),
            ask_open: false,
            ask_loading: false,
            ask_error: None,
            ask_bootstrapped: false,
            ask_input: String::new(),
            ask_messages: Vec::new(),
            ask_suggestions: Vec::new(),
            ask_free_text_cmd: None,
            ask_panel_cont: None,
        }
    }
}

impl YtState {
    pub fn reset_ask_for(&mut self, video_id: &str, bootstrap: Option<&YtAskBootstrap>) {
        if self.ask_video_id != video_id {
            self.ask_video_id = video_id.to_owned();
            self.ask_open = false;
            self.ask_loading = false;
            self.ask_error = None;
            self.ask_bootstrapped = false;
            self.ask_input.clear();
            self.ask_messages.clear();
            self.ask_suggestions.clear();
            self.ask_free_text_cmd = None;
            self.ask_panel_cont = None;
        }
        if let Some(b) = bootstrap {
            if self.ask_panel_cont.is_none() {
                self.ask_panel_cont = b.panel_continuation.clone();
            }
            if self.ask_free_text_cmd.is_none() {
                self.ask_free_text_cmd = b.free_text_cmd.clone();
            }
            if self.ask_suggestions.is_empty() && !b.suggestions.is_empty() {
                self.ask_suggestions = b.suggestions.clone();
            }
        }
    }
    pub fn load(get: &impl Fn(&str) -> Option<String>) -> Self {
        let mut s = Self::default();
        if let Some(v) = get("yt_theater_mode") {
            s.theater_mode = v == "1";
        }
        if let Some(l) = get("yt_cc_pref_lang").filter(|l| !l.is_empty()) {
            s.cc_pref_lang = l;
        }
        if let Some(tl) = get("yt_cc_pref_tlang").filter(|tl| !tl.is_empty()) {
            s.cc_pref_tlang = Some(tl);
        }
        if let Some(sc) = get("yt_cc_font_scale").and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite()) {
            s.cc_font_scale = sc.clamp(0.75, 1.75);
        }
        if let Some(op) = get("yt_cc_bg_opacity").and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite()) {
            s.cc_bg_opacity = op.clamp(0.0, 1.0);
        }
        if let Some(col) = get("yt_cc_text_color") {
            s.cc_text_color = YtCcColor::from_key(&col);
        }
        if let Some(wp) = get("yt_watch_progress").and_then(|j| serde_json::from_str(&j).ok()) {
            s.watch_progress = wp;
        }
        s
    }

    pub fn save(&self, storage: &mut dyn eframe::Storage) {
        storage.set_string("yt_theater_mode", if self.theater_mode { "1" } else { "0" }.to_owned());
        storage.set_string("yt_cc_pref_lang", self.cc_pref_lang.clone());
        storage.set_string("yt_cc_pref_tlang", self.cc_pref_tlang.clone().unwrap_or_default());
        storage.set_string("yt_cc_font_scale", format!("{:.2}", self.cc_font_scale));
        storage.set_string("yt_cc_bg_opacity", format!("{:.2}", self.cc_bg_opacity));
        storage.set_string("yt_cc_text_color", self.cc_text_color.key().to_owned());
        storage.set_string("yt_watch_progress", serde_json::to_string(&self.watch_progress).unwrap_or_default());
    }

    pub fn feed_for(&self, kind: YtLibKind) -> Option<&YtFeedPage> {
        match kind {
            YtLibKind::History => self.lib_history.as_ref(),
            YtLibKind::WatchLater => self.lib_watch_later.as_ref(),
            YtLibKind::Liked => self.lib_liked.as_ref(),
            YtLibKind::Playlists => None,
        }
    }

    pub fn feed_for_mut(&mut self, kind: YtLibKind) -> Option<&mut YtFeedPage> {
        match kind {
            YtLibKind::History => self.lib_history.as_mut(),
            YtLibKind::WatchLater => self.lib_watch_later.as_mut(),
            YtLibKind::Liked => self.lib_liked.as_mut(),
            YtLibKind::Playlists => None,
        }
    }
}

/// Prepare caption track discovery for `video_id`. Keeps `cc_enabled` intact so turning on
/// captions once persists across the session, while launching fresh always starts with CC off.
pub(super) fn prepare_captions_for(app: &mut App, video_id: &str) {
    if video_id.is_empty() || app.yt_state.cc_video_id == video_id {
        return;
    }
    app.yt_state.cc_video_id = video_id.to_owned();
    app.yt_state.cc_tracks.clear();
    app.yt_state.cc_translation_langs.clear();
    app.yt_state.cc_active_vss = None;
    app.yt_state.cc_active_tlang = None;
    app.yt_state.cc_cues.clear();
    app.yt_state.cc_loading = false;
    app.yt_state.cc_ai_status = None;
    app.backend.request(Req::YtCaptions { video_id: video_id.to_owned() });
}

pub(super) fn request_ai_captions(app: &mut App, video_id: &str) {
    if video_id.is_empty() {
        return;
    }
    app.yt_state.cc_enabled = true;
    app.yt_state.cc_loading = true;
    app.yt_state.cc_ai_status = Some(crate::tr!("yt-cc-ai-preparing").to_owned());
    app.backend.request(Req::YtGenerateAiCaptions {
        video_id: video_id.to_owned(),
        start_secs: app.current_at().as_secs() as u32,
    });
}

/// Select the best available track for `cc_pref_lang`/`cc_pref_tlang` (auto-translating into
/// `cc_pref_lang` if native is absent), or automatically start Whisper AI Turkish captions when
/// YouTube has no caption tracks at all.
pub(super) fn activate_preferred_caption(app: &mut App) {
    if app.yt_state.cc_tracks.is_empty() {
        app.yt_state.cc_loading = false;
        let vid = app.yt_state.cc_video_id.clone();
        if !vid.is_empty() && app.yt_state.cc_enabled && app.yt_state.cc_ai_status.is_none() {
            request_ai_captions(app, &vid);
        }
        return;
    }
    let pref = app.yt_state.cc_pref_lang.as_str();
    let native_pref = app
        .yt_state
        .cc_tracks
        .iter()
        .find(|t| !t.is_auto && t.language_code.eq_ignore_ascii_case(pref))
        .or_else(|| app.yt_state.cc_tracks.iter().find(|t| t.language_code.eq_ignore_ascii_case(pref)));

    let (track, auto_translate) = if let Some(t) = native_pref {
        (t.clone(), None)
    } else {
        let best = app
            .yt_state
            .cc_tracks
            .iter()
            .find(|t| !t.is_auto && t.language_code.eq_ignore_ascii_case("tr"))
            .or_else(|| app.yt_state.cc_tracks.iter().find(|t| !t.is_auto && t.language_code.eq_ignore_ascii_case("en")))
            .or_else(|| app.yt_state.cc_tracks.iter().find(|t| !t.is_auto))
            .or_else(|| app.yt_state.cc_tracks.first())
            .cloned();
        let Some(t) = best else { return };
        let tl = if t.language_code.eq_ignore_ascii_case(pref) {
            None
        } else {
            Some(pref.to_owned())
        };
        (t, tl)
    };

    let tlang = app
        .yt_state
        .cc_pref_tlang
        .clone()
        .or(auto_translate)
        .filter(|tl| !tl.eq_ignore_ascii_case(&track.language_code));
    select_caption_track(app, &track, tlang, false);
}

fn select_caption_track(app: &mut App, track: &YtCaptionTrack, tlang: Option<String>, update_pref: bool) {
    let vid = app.yt_state.cc_video_id.clone();
    if vid.is_empty() {
        return;
    }
    if update_pref {
        app.yt_state.cc_pref_lang = track.language_code.clone();
        app.yt_state.cc_pref_tlang = tlang.clone();
    }
    app.yt_state.cc_enabled = true;
    app.yt_state.cc_active_vss = Some(track.vss_id.clone());
    app.yt_state.cc_active_tlang = tlang.clone();
    app.yt_state.cc_cues.clear();
    app.yt_state.cc_loading = true;
    app.backend.request(Req::YtCaptionCues {
        video_id: vid,
        vss_id: track.vss_id.clone(),
        base_url: track.base_url.clone(),
        tlang,
    });
}

pub(super) fn toggle_cc(app: &mut App) {
    if app.yt_state.cc_enabled {
        app.yt_state.cc_enabled = false;
        app.toast(crate::tr!("yt-captions-off"));
        return;
    }
    if let Some(vid) = app.current_id().map(str::to_owned) {
        if app.yt_state.cc_video_id != vid {
            prepare_captions_for(app, &vid);
        }
    }
    app.yt_state.cc_enabled = true;
    if app.yt_state.cc_tracks.is_empty() {
        if !app.yt_state.cc_video_id.is_empty() {
            app.backend.request(Req::YtCaptions { video_id: app.yt_state.cc_video_id.clone() });
        }
        app.toast(crate::tr!("yt-captions-on"));
        return;
    }
    if app.yt_state.cc_cues.is_empty() {
        activate_preferred_caption(app);
    }
    app.toast(crate::tr!("yt-captions-on"));
}

/// Start playing a YouTube video in native Watch view with Video ON.
/// Queue only contains the explicitly clicked video; recommended Autoplay triggers at track end.
pub(super) fn play_yt_video(app: &mut App, video: YtVideo) {
    let vid = video.id.clone();
    app.yt_state.audio_only = false;
    app.yt_state.desc_expanded = false;
    app.yt_state.chapters_expanded = false;
    app.yt_state.last_watch_nav_id = vid.clone();
    app.np_open = false;
    app.picked = true;
    prepare_captions_for(app, &vid);
    app.play_list(vec![video.into_track()], 0);
    app.go(Page::YtWatch(vid));
}

fn sync_shorts_feed(app: &mut App, video: &YtVideo, list: &[YtVideo]) -> usize {
    let mut feed = Vec::with_capacity(list.len().max(1));
    let mut seen = std::collections::HashSet::new();
    for item in list {
        if seen.insert(item.id.clone()) {
            feed.push(item.clone());
        }
    }
    if seen.insert(video.id.clone()) {
        feed.insert(0, video.clone());
    }
    let idx = feed.iter().position(|x| x.id == video.id).unwrap_or(0);
    app.yt_state.shorts_feed = feed;
    app.yt_state.shorts_index = idx;
    idx
}

/// Start playing a Short in the dedicated vertical Shorts viewer.
pub(super) fn play_yt_short(app: &mut App, video: YtVideo, list: &[YtVideo]) {
    let vid = video.id.clone();
    let idx = sync_shorts_feed(app, &video, list);
    app.yt_state.shorts_continuation = None;
    app.yt_state.shorts_loading_more = false;
    app.yt_state.audio_only = false;
    app.yt_state.shorts_comments_open = false;
    app.yt_state.last_watch_nav_id = vid.clone();
    app.np_open = false;
    app.picked = true;
    prepare_captions_for(app, &vid);
    app.play_list(vec![video.into_track()], 0);
    if idx + 5 >= app.yt_state.shorts_feed.len() {
        app.yt_state.shorts_loading_more = true;
        app.backend.request(Req::YtShortsMore { seed_video_id: vid.clone(), continuation: None });
    }
    app.go(Page::YtShorts(vid));
}

/// Step up (`-1`) or down (`+1`) through `shorts_feed` and start playing the target Short.
pub(super) fn shorts_step(app: &mut App, delta: isize) {
    let len = app.yt_state.shorts_feed.len();
    if len == 0 {
        return;
    }
    let cur = app.yt_state.shorts_index.min(len - 1);
    let target = if delta >= 0 {
        (cur + delta as usize).min(len - 1)
    } else {
        cur.saturating_sub((-delta) as usize)
    };
    if target == cur {
        if delta > 0 && cur + 1 >= len {
            if !app.yt_state.shorts_loading_more {
                let seed = app.yt_state.shorts_feed[cur].id.clone();
                app.yt_state.shorts_loading_more = true;
                app.backend.request(Req::YtShortsMore {
                    seed_video_id: seed,
                    continuation: app.yt_state.shorts_continuation.clone(),
                });
            }
            app.toast(crate::tr!("yt-shorts-loading-more"));
        }
        return;
    }
    let v = app.yt_state.shorts_feed[target].clone();
    let vid = v.id.clone();
    app.yt_state.shorts_index = target;
    app.yt_state.shorts_comments_open = false;
    app.yt_state.audio_only = false;
    app.yt_state.last_watch_nav_id = vid.clone();
    app.yt_state.watch_id = vid.clone();
    app.yt_state.watch_loading = true;
    app.yt_state.watch_error = None;
    app.picked = true;
    prepare_captions_for(app, &vid);
    app.play_list(vec![v.into_track()], 0);
    app.page = Page::YtShorts(vid.clone());
    if target + 5 >= len && !app.yt_state.shorts_loading_more {
        app.yt_state.shorts_loading_more = true;
        app.backend.request(Req::YtShortsMore {
            seed_video_id: vid.clone(),
            continuation: app.yt_state.shorts_continuation.clone(),
        });
    }
    app.backend.request(Req::YtWatch { video_id: vid });
}

fn yt_video_url(video_id: &str, at_secs: Option<u32>) -> String {
    match at_secs.filter(|&s| s > 0) {
        Some(s) => format!("https://www.youtube.com/watch?v={video_id}&t={s}s"),
        None => format!("https://www.youtube.com/watch?v={video_id}"),
    }
}

fn copy_yt_url(app: &mut App, ui: &Ui, video_id: &str, at_secs: Option<u32>) {
    let url = yt_video_url(video_id, at_secs);
    ui.ctx().copy_text(url);
    app.toast(if at_secs.is_some() {
        crate::tr!("yt-video-url-time-copied")
    } else {
        crate::tr!("yt-video-url-copied")
    });
}

fn open_yt_url(ui: &Ui, video_id: &str, at_secs: Option<u32>) {
    ui.ctx().open_url(egui::OpenUrl::new_tab(yt_video_url(video_id, at_secs)));
}

fn request_watch_later(app: &mut App, video_id: &str) {
    if !app.logged_in {
        app.toast(crate::tr!("yt-watch-later-sign-in"));
        return;
    }
    app.backend.request(Req::YtWatchLaterAdd { video_id: video_id.to_owned() });
}

fn request_watch_later_remove(app: &mut App, video_id: &str) {
    if !app.logged_in {
        app.toast(crate::tr!("yt-watch-later-sign-in"));
        return;
    }
    app.backend.request(Req::YtWatchLaterRemove { video_id: video_id.to_owned() });
}

fn in_watch_later(app: &App, video_id: &str) -> bool {
    app.page == Page::YtLibrary(YtLibKind::WatchLater)
        || app
            .yt_state
            .lib_watch_later
            .as_ref()
            .is_some_and(|f| f.videos.iter().any(|x| x.id == video_id))
}

fn yt_video_thumb(v: &YtVideo) -> String {
    if !v.id.is_empty() {
        if let Some(t) = v.thumbs.iter().find(|t| t.width > 0 && t.height > 0 && (t.width as f32 / t.height as f32) > 1.65) {
            return t.url.clone();
        }
        return format!("https://i.ytimg.com/vi/{}/mqdefault.jpg", v.id);
    }
    v.thumbs.last().map(|t| t.url.clone()).unwrap_or_default()
}

fn short_thumb_url(v: &YtVideo) -> String {
    if let Some(t) = v
        .thumbs
        .iter()
        .rfind(|t| t.height >= t.width && !t.url.is_empty())
        .or_else(|| v.thumbs.iter().rfind(|t| !t.url.is_empty()))
    {
        return t.url.clone();
    }
    if !v.id.is_empty() {
        return format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", v.id);
    }
    String::new()
}

fn cover_uv(tex_size: Vec2, rect_size: Vec2) -> Rect {
    let tw = tex_size.x.max(1.0);
    let th = tex_size.y.max(1.0);
    let rw = rect_size.x.max(1.0);
    let rh = rect_size.y.max(1.0);
    let tex_aspect = tw / th;
    let rect_aspect = rw / rh;
    if (tex_aspect - rect_aspect).abs() < 0.01 {
        return Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    }
    let (uw, uh) = if tex_aspect > rect_aspect {
        ((rect_aspect / tex_aspect).clamp(0.05, 1.0), 1.0)
    } else {
        (1.0, (tex_aspect / rect_aspect).clamp(0.05, 1.0))
    };
    Rect::from_center_size(pos2(0.5, 0.5), vec2(uw, uh))
}

fn try_paint_cover_url(ui: &Ui, rect: Rect, url: &str, r: u8) -> Option<bool> {
    if url.is_empty() {
        return Some(false);
    }
    match egui::Image::new(url).load_for_size(ui.ctx(), rect.size()) {
        Ok(egui::load::TexturePoll::Ready { texture }) => {
            let uv = cover_uv(texture.size, rect.size());
            egui::Image::from_texture(texture)
                .uv(uv)
                .corner_radius(CornerRadius::same(r))
                .paint_at(ui, rect);
            Some(true)
        }
        Ok(egui::load::TexturePoll::Pending { .. }) => {
            ui.ctx().request_repaint_after(Duration::from_millis(66));
            Some(true)
        }
        Err(_) => None,
    }
}

fn paint_thumb_cover(ui: &Ui, rect: Rect, primary_url: &str, fallback_url: &str, radius: f32) {
    let r = radius.clamp(0.0, 20.0) as u8;
    ui.painter().rect_filled(rect, CornerRadius::same(r), theme::glass(0.08));
    if matches!(try_paint_cover_url(ui, rect, primary_url, r), Some(true)) {
        return;
    }
    if fallback_url != primary_url && matches!(try_paint_cover_url(ui, rect, fallback_url, r), Some(true)) {
        return;
    }
    widgets::icon_at(ui, rect.center(), icon::PLAY, 20.0, theme::text_faint());
}

fn paint_thumb_16_9(ui: &Ui, rect: Rect, url: &str, radius: f32) {
    paint_thumb_cover(ui, rect, url, "", radius);
}

// ------------------------------------------------------------------ Captions Overlay & Menu

/// Draw active subtitle cues over `video_rect`, clear of bottom controls by `bottom_clearance`.
pub(super) fn paint_captions(app: &App, ui: &Ui, video_rect: Rect, bottom_clearance: f32) {
    if !app.yt_state.cc_enabled || app.yt_state.audio_only {
        return;
    }
    let Some(cur_id) = app.current_id() else { return };
    if app.yt_state.cc_video_id != cur_id || app.yt_state.cc_cues.is_empty() {
        return;
    }
    let pos_ms = app.current_at().as_millis() as u64;
    let active: Vec<&str> = app
        .yt_state
        .cc_cues
        .iter()
        .filter(|c| pos_ms >= c.start_ms && pos_ms <= c.end_ms)
        .map(|c| c.text.as_str())
        .collect();
    if active.is_empty() {
        return;
    }
    let text = active.join("\n");
    let font_px = (video_rect.height() * 0.044 * app.yt_state.cc_font_scale).clamp(11.0, 44.0);
    let max_w = (video_rect.width() * 0.86).max(120.0);
    let ink = app.yt_state.cc_text_color.color32();
    let galley = ui.painter().layout(text.clone(), theme::semibold(font_px), ink, max_w);
    let pad = vec2((font_px * 0.6).clamp(6.0, 14.0), (font_px * 0.3).clamp(3.0, 8.0));
    let box_size = galley.size() + pad * 2.0;
    let bottom_y = (video_rect.bottom() - bottom_clearance).max(video_rect.top() + box_size.y + 8.0);
    let box_rect = Rect::from_min_size(
        pos2(video_rect.center().x - box_size.x / 2.0, bottom_y - box_size.y),
        box_size,
    );
    let bg_a = (app.yt_state.cc_bg_opacity.clamp(0.0, 1.0) * 255.0) as u8;
    if bg_a > 0 {
        ui.painter().rect_filled(box_rect, CornerRadius::same(6), Color32::from_rgba_unmultiplied(8, 8, 12, bg_a));
    }
    let text_pos = box_rect.min + pad;
    if app.yt_state.cc_bg_opacity < 0.45 {
        let shadow = ui.painter().layout(text, theme::semibold(font_px), Color32::from_rgba_unmultiplied(0, 0, 0, 220), max_w);
        ui.painter().galley(text_pos + vec2(1.2, 1.2), shadow, Color32::BLACK);
    }
    ui.painter().galley(text_pos, galley, ink);
}

/// `"CC"` popup button used in both regular player overlay and fullscreen overlay.
/// Returns whether popup is open so hover overlay stays visible while configuring captions.
pub(super) fn cc_menu_button(app: &mut App, ui: &mut Ui, _pop_id: egui::Id) -> bool {
    let active = app.yt_state.cc_enabled;
    let btn_fill = if active {
        Color32::from_rgba_unmultiplied(255, 48, 72, 185)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 28)
    };
    let tip = if active { crate::tr!("yt-captions-on-shortcut") } else { crate::tr!("yt-captions-off-shortcut") };
    let resp = ui
        .add(
            egui::Button::new(RichText::new("CC").font(theme::bold(11.5)).color(Color32::WHITE))
                .fill(btn_fill)
                .corner_radius(CornerRadius::same(6)),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tip);

    let mut open = false;
    widgets::menu_popup(&resp)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .align(egui::RectAlign::TOP_END)
        .show(|ui| {
            open = true;
            widgets::menu_body(ui, 260.0);

            let cc_on = app.yt_state.cc_enabled;
            if widgets::menu_choice(ui, if cc_on { crate::tr!("yt-captions-on-shortcut") } else { crate::tr!("yt-captions-enable-shortcut") }, cc_on) {
                toggle_cc(app);
            }

            widgets::menu_divider(ui);
            let tracks = app.yt_state.cc_tracks.clone();
            if let Some(ai_msg) = &app.yt_state.cc_ai_status {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new(ai_msg).font(theme::regular(11.5)).color(theme::RED));
                });
                ui.add_space(4.0);
            }
            if widgets::menu_action(ui, Some(icon::SPARKLES), crate::tr!("yt-cc-ai-generate")) {
                let vid = app.yt_state.cc_video_id.clone();
                if !vid.is_empty() {
                    request_ai_captions(app, &vid);
                }
            }
            widgets::menu_divider(ui);
            if tracks.is_empty() {
                ui.add_space(2.0);
                ui.label(
                    RichText::new(if app.yt_state.cc_active_vss.as_deref() == Some("ai-tr") {
                        crate::tr!("yt-cc-ai-active")
                    } else if app.yt_state.cc_loading {
                        crate::tr!("yt-cc-preparing")
                    } else {
                        crate::tr!("yt-cc-none-ai-hint")
                    })
                    .font(theme::regular(12.0))
                    .color(theme::text_dim()),
                );
            } else {
                ui.label(RichText::new(crate::tr!("yt-cc-language")).font(theme::semibold(11.5)).color(theme::text_dim()));
                ui.add_space(2.0);
                egui::ScrollArea::vertical().max_height(150.0).id_salt("cc-tracks-scroll").show(ui, |ui| {
                    for tr in &tracks {
                        let lbl = if tr.is_auto {
                            crate::tr!("yt-cc-auto-suffix", name = tr.name.as_str())
                        } else {
                            tr.name.clone()
                        };
                        let selected = app.yt_state.cc_enabled
                            && app.yt_state.cc_active_tlang.is_none()
                            && app.yt_state.cc_active_vss.as_deref() == Some(tr.vss_id.as_str());
                        if widgets::menu_choice(ui, &lbl, selected) {
                            select_caption_track(app, tr, None, true);
                        }
                    }
                });

                let base_track = tracks
                    .iter()
                    .find(|t| app.yt_state.cc_active_vss.as_deref() == Some(t.vss_id.as_str()))
                    .or_else(|| tracks.iter().find(|t| t.is_translatable))
                    .or_else(|| tracks.first())
                    .cloned();
                if let Some(bt) = base_track.filter(|t| t.is_translatable) && !app.yt_state.cc_translation_langs.is_empty() {
                    widgets::menu_divider(ui);
                    ui.label(RichText::new(crate::tr!("yt-cc-auto-translate")).font(theme::semibold(11.5)).color(theme::text_dim()));
                    ui.add_space(2.0);
                    let mut langs = app.yt_state.cc_translation_langs.clone();
                    langs.sort_by_key(|l| match l.code.as_str() {
                        "tr" => 0,
                        "en" => 1,
                        "de" => 2,
                        _ => 3,
                    });
                    egui::ScrollArea::vertical().max_height(130.0).id_salt("cc-tlang-scroll").show(ui, |ui| {
                        for lang in &langs {
                            let selected = app.yt_state.cc_enabled
                                && app.yt_state.cc_active_tlang.as_deref() == Some(lang.code.as_str());
                            if widgets::menu_choice(ui, &lang.name, selected) {
                                select_caption_track(app, &bt, Some(lang.code.clone()), true);
                            }
                        }
                    });
                }
            }

            widgets::menu_divider(ui);
            ui.label(RichText::new(crate::tr!("yt-cc-style")).font(theme::semibold(11.5)).color(theme::text_dim()));
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(crate::tr!("yt-cc-size")).font(theme::regular(11.5)).color(theme::text_dim()));
                for (sc, lbl) in [(0.75_f32, "75%"), (1.0, "100%"), (1.25, "125%"), (1.5, "150%")] {
                    let on = (app.yt_state.cc_font_scale - sc).abs() < 0.05;
                    if ui.selectable_label(on, RichText::new(lbl).font(theme::regular(11.5))).clicked() {
                        app.yt_state.cc_font_scale = sc;
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(crate::tr!("yt-cc-background")).font(theme::regular(11.5)).color(theme::text_dim()));
                for (op, lbl) in [(0.0_f32, crate::tr!("yt-cc-transparent")), (0.4, "%40"), (0.72, "%72"), (0.95, "%95")] {
                    let on = (app.yt_state.cc_bg_opacity - op).abs() < 0.08;
                    if ui.selectable_label(on, RichText::new(lbl).font(theme::regular(11.5))).clicked() {
                        app.yt_state.cc_bg_opacity = op;
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(crate::tr!("yt-cc-color")).font(theme::regular(11.5)).color(theme::text_dim()));
                for col in YtCcColor::ALL {
                    let on = app.yt_state.cc_text_color == col;
                    if ui.selectable_label(on, RichText::new(col.label()).font(theme::regular(11.5)).color(col.color32())).clicked() {
                        app.yt_state.cc_text_color = col;
                    }
                }
            });
        });
    open
}

// ------------------------------------------------------------------ Miniplayer, Speed & Shortcuts

/// Toggle between YouTube Watch/Shorts view and the in-app bottom-right floating miniplayer
/// without refreshing cached feeds.
pub(super) fn toggle_yt_miniplayer(app: &mut App) {
    if matches!(app.page, Page::YtWatch(_) | Page::YtShorts(_)) {
        let target = app
            .back
            .iter()
            .rev()
            .find(|p| matches!(p, Page::YtHome | Page::YtSubscriptions | Page::YtLibrary(_) | Page::YtSearch(_) | Page::YtChannel(_)))
            .cloned()
            .unwrap_or(Page::YtHome);
        app.go(target);
    } else if app.show_yt_miniplayer()
        && let Some(id) = app.current_id().map(str::to_owned)
    {
        app.go(Page::YtWatch(id));
    }
}

pub(super) fn format_speed_label(speed: f32) -> String {
    let rounded = (speed * 20.0).round() / 20.0;
    if (rounded - 1.0).abs() < 0.005 {
        "1x".to_owned()
    } else {
        let s = format!("{rounded:.2}");
        format!("{}x", s.trim_end_matches('0').trim_end_matches('.'))
    }
}

/// Deterministic speech-pacing calculation for YouTube Premium AI Auto Speed.
/// Speeds up during long pauses or slow speech and drops back to `base_speed`
/// during dense/fast dialogue.
pub(super) fn compute_auto_speed(
    base_speed: f32,
    pos_ms: u64,
    cues: &[YtCaptionCue],
    audio_level: f32,
    prev_effective: f32,
) -> f32 {
    use crate::audio::tempo::{YT_MAX_SPEED, YT_MIN_SPEED};
    let base = base_speed.clamp(YT_MIN_SPEED, YT_MAX_SPEED);
    let target = if !cues.is_empty() {
        let win_start = pos_ms.saturating_sub(1500);
        let win_end = pos_ms.saturating_add(3500);
        let mut chars = 0usize;
        let mut in_cue = false;
        let mut next_gap_ms = u64::MAX;
        for c in cues {
            if c.end_ms >= pos_ms && c.start_ms <= pos_ms {
                in_cue = true;
            }
            if c.start_ms > pos_ms {
                next_gap_ms = next_gap_ms.min(c.start_ms - pos_ms);
            }
            if c.end_ms >= win_start && c.start_ms <= win_end {
                chars += c.text.chars().count();
            }
        }
        let cps = chars as f32 / 5.0;
        if !in_cue && next_gap_ms >= 2000 && audio_level < 0.08 {
            (base * 1.65).clamp(1.25, 2.25)
        } else if cps < 9.0 {
            (base * 1.30).clamp(1.10, 2.0)
        } else if cps < 17.0 {
            (base * 1.10).clamp(base, 1.75)
        } else {
            base
        }
    } else if audio_level < 0.04 {
        (base * 1.45).clamp(1.15, 2.0)
    } else {
        base
    };
    let smoothed = prev_effective + (target - prev_effective) * 0.18;
    let snapped = (smoothed * 20.0).round() / 20.0;
    snapped.clamp(YT_MIN_SPEED, YT_MAX_SPEED)
}

/// Update and return the smoothed effective playback speed while AI Auto Speed is enabled.
/// Quietly fetches caption cues in the background (without enabling CC display) so pacing
/// follows transcript density whenever available.
pub(super) fn update_auto_speed(app: &mut App) -> f32 {
    if !app.yt_state.auto_speed {
        return app.speed;
    }
    if let Some(vid) = app.current_id().map(str::to_owned)
        && app.yt_state.cc_video_id == vid
        && app.yt_state.cc_cues.is_empty()
        && !app.yt_state.cc_tracks.is_empty()
        && app.yt_state.auto_speed_cues_requested != vid
    {
        app.yt_state.auto_speed_cues_requested = vid.clone();
        if let Some(track) = app
            .yt_state
            .cc_tracks
            .iter()
            .find(|t| !t.is_auto)
            .or_else(|| app.yt_state.cc_tracks.first())
            .cloned()
        {
            app.yt_state.cc_active_vss = Some(track.vss_id.clone());
            app.yt_state.cc_active_tlang = None;
            app.backend.request(Req::YtCaptionCues {
                video_id: vid,
                vss_id: track.vss_id,
                base_url: track.base_url,
                tlang: None,
            });
        }
    }

    let due = app
        .yt_state
        .auto_speed_last_update
        .is_none_or(|t| t.elapsed() >= Duration::from_millis(250));
    if due && app.playing() {
        app.yt_state.auto_speed_last_update = Some(std::time::Instant::now());
        let pos_ms = app.current_at().as_millis() as u64;
        let cues = if app.current_id() == Some(app.yt_state.cc_video_id.as_str()) {
            app.yt_state.cc_cues.as_slice()
        } else {
            &[]
        };
        let level = app.audio.status.level();
        app.yt_state.auto_speed_effective = compute_auto_speed(
            app.speed,
            pos_ms,
            cues,
            level,
            app.yt_state.auto_speed_effective,
        );
    }
    app.yt_state.auto_speed_effective
}

/// YouTube-style fine-grained playback speed popup button (`0.25x`–`4.0x` in `0.05x` steps)
/// with YouTube Premium AI Auto Speed toggle. Used in both Watch player and fullscreen overlay.
pub(super) fn speed_menu_button(app: &mut App, ui: &mut Ui, _pop_id: egui::Id) -> bool {
    use crate::audio::tempo::{YT_MAX_SPEED, YT_MIN_SPEED};
    let auto_on = app.yt_state.auto_speed;
    let shown_speed = if auto_on { app.yt_state.auto_speed_effective } else { app.speed };
    let sp_lbl = if auto_on {
        crate::tr!("yt-auto-speed-badge", speed = format_speed_label(shown_speed))
    } else {
        format_speed_label(shown_speed)
    };
    let fill = if auto_on {
        Color32::from_rgba_unmultiplied(255, 48, 72, 185)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 28)
    };
    let s_btn = ui
        .add(
            egui::Button::new(RichText::new(sp_lbl).font(theme::semibold(11.5)).color(Color32::WHITE))
                .fill(fill)
                .corner_radius(CornerRadius::same(6)),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(crate::tr!("yt-playback-speed"));

    let mut s_open = false;
    widgets::menu_popup(&s_btn)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .align(egui::RectAlign::TOP_END)
        .show(|ui| {
            s_open = true;
            widgets::menu_body(ui, 272.0);

            ui.horizontal(|ui| {
                ui.add_space(6.0);
                ui.label(RichText::new(crate::tr!("yt-playback-speed-title")).font(theme::semibold(13.0)).color(theme::text()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(6.0);
                    if widgets::chip(ui, "1x", (app.speed - 1.0).abs() < 0.01 && !app.yt_state.auto_speed).clicked() {
                        app.yt_state.auto_speed = false;
                        app.speed = 1.0;
                    }
                    if ui.small_button("+").on_hover_text("+0.05x").clicked() {
                        app.yt_state.auto_speed = false;
                        app.speed = ((app.speed + 0.05).clamp(YT_MIN_SPEED, YT_MAX_SPEED) * 20.0).round() / 20.0;
                    }
                    ui.label(
                        RichText::new(format_speed_label(app.speed))
                            .font(theme::bold(13.5))
                            .color(theme::text()),
                    );
                    if ui.small_button("−").on_hover_text("−0.05x").clicked() {
                        app.yt_state.auto_speed = false;
                        app.speed = ((app.speed - 0.05).clamp(YT_MIN_SPEED, YT_MAX_SPEED) * 20.0).round() / 20.0;
                    }
                });
            });

            ui.add_space(4.0);
            let before = app.speed;
            ui.horizontal(|ui| {
                ui.add_space(4.0);
                let w = (ui.available_width() - 8.0).max(160.0);
                super::pages::slider_track(
                    ui,
                    &mut app.speed,
                    (YT_MIN_SPEED, YT_MAX_SPEED, 0.05),
                    Some(1.0),
                    w,
                    crate::tr!("yt-playback-speed-title"),
                );
            });
            if (app.speed - before).abs() > 0.001 {
                app.speed = ((app.speed * 20.0).round() / 20.0).clamp(YT_MIN_SPEED, YT_MAX_SPEED);
                app.yt_state.auto_speed = false;
            }

            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.add_space(4.0);
                for preset in [0.5_f32, 1.0, 1.25, 1.5, 2.0, 3.0] {
                    let active = !app.yt_state.auto_speed && (app.speed - preset).abs() < 0.01;
                    if widgets::chip(ui, &format_speed_label(preset), active).clicked() {
                        app.yt_state.auto_speed = false;
                        app.speed = preset;
                    }
                }
            });

            widgets::menu_divider(ui);
            let can_toggle = app.logged_in;
            ui.add_enabled_ui(can_toggle, |ui| {
                let is_on = app.yt_state.auto_speed;
                if widgets::menu_choice(ui, crate::tr!("yt-auto-speed-label"), is_on) {
                    app.yt_state.auto_speed = !is_on;
                    app.yt_state.auto_speed_effective = app.speed;
                    app.yt_state.auto_speed_last_update = None;
                    app.yt_state.auto_speed_cues_requested.clear();
                }
            });
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                let hint = if !app.logged_in {
                    crate::tr!("yt-auto-speed-sign-in")
                } else if app.yt_state.auto_speed {
                    crate::tr!("yt-auto-speed-active-desc")
                } else if app.yt_premium {
                    crate::tr!("yt-auto-speed-desc")
                } else {
                    crate::tr!("yt-auto-speed-desc")
                };
                ui.add(egui::Label::new(RichText::new(hint).font(theme::regular(11.0)).color(theme::text_dim())).wrap());
            });
            ui.add_space(4.0);
        });
    s_open
}

pub(super) fn handle_watch_shortcuts(app: &mut App, ui: &Ui) {
    if ui.ctx().egui_wants_keyboard_input() || egui::Popup::is_any_open(ui.ctx()) || app.dialog.is_some() {
        return;
    }
    let (k, m, f, t, c, j, l, digit, speed_down, speed_up) = ui.input(|i| {
        let bare = !i.modifiers.ctrl && !i.modifiers.alt && !i.modifiers.command && !i.modifiers.shift;
        let shift_only = !i.modifiers.ctrl && !i.modifiers.alt && !i.modifiers.command && i.modifiers.shift;
        let d = [
            egui::Key::Num0,
            egui::Key::Num1,
            egui::Key::Num2,
            egui::Key::Num3,
            egui::Key::Num4,
            egui::Key::Num5,
            egui::Key::Num6,
            egui::Key::Num7,
            egui::Key::Num8,
            egui::Key::Num9,
        ]
        .iter()
        .position(|&key| bare && i.key_pressed(key));
        (
            bare && i.key_pressed(egui::Key::K),
            bare && i.key_pressed(egui::Key::M),
            bare && i.key_pressed(egui::Key::F),
            bare && i.key_pressed(egui::Key::T),
            bare && i.key_pressed(egui::Key::C),
            bare && i.key_pressed(egui::Key::J),
            bare && i.key_pressed(egui::Key::L),
            d,
            shift_only && i.key_pressed(egui::Key::Comma),
            shift_only && i.key_pressed(egui::Key::Period),
        )
    });

    if k {
        app.toggle();
    }
    if m {
        super::mini::toggle_mute(app, ui);
    }
    if f && !app.fullscreen {
        app.np_open = true;
        app.set_video_fullscreen(ui.ctx(), true);
    }
    if t && !app.fullscreen {
        app.yt_state.theater_mode = !app.yt_state.theater_mode;
    }
    if c {
        toggle_cc(app);
    }
    if j {
        let cur = app.current_at().as_secs_f32();
        app.seek_to(Duration::from_secs_f32((cur - 10.0).max(0.0)));
    }
    if l {
        let cur = app.current_at().as_secs_f32();
        let max_s = app.audio.status.duration().map(|d| d.as_secs_f32()).unwrap_or(cur + 10.0);
        app.seek_to(Duration::from_secs_f32((cur + 10.0).min(max_s)));
    }
    if let Some(pct) = digit {
        if let Some(dur) = app.audio.status.duration().or_else(|| app.current().and_then(|t| t.duration).map(|s| Duration::from_secs(s as u64))) {
            let target = dur.as_secs_f32() * (pct as f32 / 10.0);
            app.seek_to(Duration::from_secs_f32(target));
        }
    }
    if speed_down || speed_up {
        use crate::audio::tempo::{YT_MAX_SPEED, YT_MIN_SPEED};
        app.yt_state.auto_speed = false;
        let delta = if speed_up { 0.25 } else { -0.25 };
        app.speed = ((app.speed + delta).clamp(YT_MIN_SPEED, YT_MAX_SPEED) * 20.0).round() / 20.0;
        app.toast(crate::tr!("yt-speed-toast", speed = format_speed_label(app.speed)));
    }
}

// ------------------------------------------------------------------ Pages

pub(super) fn home(app: &mut App, ui: &mut Ui, _now: f64) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(crate::tr!("yt-home-title")).font(theme::bold(24.0)).color(theme::text()));
        ui.add_space(12.0);
        if widgets::pill(ui, crate::tr!("nav-refresh"), None, false).clicked() {
            let prev_ids: Vec<String> = app
                .yt_state
                .home
                .as_ref()
                .map(|h| h.videos.iter().take(6).map(|v| v.id.clone()).collect())
                .unwrap_or_default();
            app.yt_state.home_loading = true;
            app.yt_state.home_error = None;
            app.backend.request(Req::YtHome {
                params: app.yt_state.home_chip.clone(),
                continuation: None,
                prev_ids,
            });
        }
        if app.yt_state.home_loading && app.yt_state.home.is_some() {
            ui.add_space(8.0);
            ui.spinner();
            ui.label(RichText::new(crate::tr!("yt-refreshing")).font(theme::regular(12.5)).color(theme::text_dim()));
        }
    });
    ui.add_space(10.0);

    if let Some(err) = &app.yt_state.home_error {
        error_box(ui, err);
    }
    let page = app.yt_state.home.clone();
    match page {
        Some(feed) => {
            if !feed.chips.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    for ch in &feed.chips {
                        let active = if app.yt_state.home_chip.is_none() {
                            ch.selected || ch.params.is_none()
                        } else {
                            app.yt_state.home_chip.as_deref() == ch.params.as_deref()
                        };
                        if widgets::chip(ui, &ch.label, active).clicked() {
                            app.yt_state.home_chip = ch.params.clone();
                            app.yt_state.home_loading = true;
                            app.yt_state.home_error = None;
                            app.backend.request(Req::YtHome {
                                params: ch.params.clone(),
                                continuation: None,
                                prev_ids: Vec::new(),
                            });
                        }
                    }
                });
                ui.add_space(12.0);
            }

            if feed.videos.is_empty() && feed.shorts.is_empty() {
                widgets::note(ui, crate::tr!("yt-no-videos"), theme::regular(14.0), theme::text_dim());
                return;
            }

            let split = feed.videos.len().min(8);
            if split > 0 {
                video_grid(app, ui, &feed.videos[..split]);
            }
            if !feed.shorts.is_empty() {
                ui.add_space(10.0);
                shorts_shelf(app, ui, &feed.shorts);
                ui.add_space(14.0);
            }
            if split < feed.videos.len() {
                video_grid(app, ui, &feed.videos[split..]);
            }
        }
        None if app.yt_state.home_loading => loading_note(ui, crate::tr!("yt-home-loading")),
        None => loading_note(ui, crate::tr!("yt-home-preparing")),
    }
}

pub(super) fn subscriptions(app: &mut App, ui: &mut Ui, _now: f64) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(crate::tr!("yt-nav-subscriptions")).font(theme::bold(24.0)).color(theme::text()));
        ui.add_space(12.0);
        if app.logged_in && widgets::pill(ui, crate::tr!("nav-refresh"), None, false).clicked() {
            app.yt_state.subs_loading = true;
            app.yt_state.subs_error = None;
            app.backend.request(Req::YtSubscriptions { continuation: None });
        }
    });
    ui.add_space(12.0);

    if !app.logged_in {
        sign_in_prompt(app, ui, crate::tr!("yt-subs-sign-in"));
        return;
    }
    if let Some(err) = &app.yt_state.subs_error {
        error_box(ui, err);
    }
    let feed = app.yt_state.subscriptions.clone();
    match feed {
        Some(f) if !f.channels.is_empty() || !f.videos.is_empty() || !f.shorts.is_empty() => {
            if !f.channels.is_empty() {
                subscribed_channels_bar(app, ui, &f.channels);
                ui.add_space(14.0);
            }
            if !f.videos.is_empty() {
                if !f.channels.is_empty() {
                    ui.label(RichText::new(crate::tr!("yt-latest-videos")).font(theme::bold(17.0)).color(theme::text()));
                    ui.add_space(8.0);
                }
                video_grid(app, ui, &f.videos);
            }
            if !f.shorts.is_empty() {
                ui.add_space(10.0);
                shorts_shelf(app, ui, &f.shorts);
            }
        }
        Some(_) => { widgets::note(ui, crate::tr!("yt-subs-no-videos"), theme::regular(14.0), theme::text_dim()); }
        None => loading_note(ui, crate::tr!("yt-subs-loading")),
    }
}

fn subscribed_channels_bar(app: &mut App, ui: &mut Ui, channels: &[YtChannelItem]) {
    let expanded = app.yt_state.subs_channels_expanded;
    egui::Frame::new()
        .fill(theme::glass(0.04))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width().max(180.0));
            ui.horizontal(|ui| {
                ui.label(RichText::new(crate::tr!("yt-subs-channels-count", count = channels.len())).font(theme::bold(16.5)).color(theme::text()));
                if channels.len() > 8 {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if widgets::chip(ui, if expanded { crate::tr!("yt-collapse") } else { crate::tr!("nav-show-all") }, expanded).clicked() {
                            app.yt_state.subs_channels_expanded = !expanded;
                        }
                    });
                }
            });
            ui.add_space(10.0);
            let tile = |app: &mut App, ui: &mut Ui, ch: &YtChannelItem| {
                let (r, resp) = ui.allocate_exact_size(vec2(82.0, 82.0), Sense::click());
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(&ch.name);
                if resp.hovered() {
                    ui.painter().rect_filled(r, CornerRadius::same(10), theme::glass(0.08));
                }
                let av = Rect::from_center_size(pos2(r.center().x, r.top() + 31.0), Vec2::splat(52.0));
                if let Some(url) = ch.thumb.as_deref().filter(|u| !u.is_empty()) {
                    paint_thumb_cover(ui, av, url, "", 26.0);
                } else {
                    ui.painter().circle_filled(av.center(), 26.0, theme::glass(0.14));
                    widgets::icon_at(ui, av.center(), icon::USER, 22.0, theme::text_dim());
                }
                widgets::text_at_elided(ui, pos2(r.left() + 4.0, av.bottom() + 6.0), &ch.name, theme::regular(11.5), theme::text(), r.width() - 8.0);
                if resp.clicked() {
                    app.actions.push(Action::Go(Page::YtChannel(ch.id.clone())));
                }
            };
            if expanded {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                    for ch in channels {
                        tile(app, ui, ch);
                    }
                });
            } else {
                egui::ScrollArea::horizontal().id_salt("yt-subs-channels").show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        for ch in channels {
                            tile(app, ui, ch);
                        }
                    });
                });
            }
        });
}

pub(super) fn library(app: &mut App, ui: &mut Ui, kind: YtLibKind, _now: f64) {
    ui.label(RichText::new(crate::tr!("yt-library-title")).font(theme::bold(24.0)).color(theme::text()));
    ui.add_space(10.0);

    let tabs = [
        (YtLibKind::History, crate::tr!("nav-history")),
        (YtLibKind::WatchLater, crate::tr!("yt-nav-watch-later")),
        (YtLibKind::Liked, crate::tr!("yt-library-liked-videos")),
        (YtLibKind::Playlists, crate::tr!("nav-playlists")),
    ];
    ui.horizontal_wrapped(|ui| {
        for (k, label) in tabs {
            if widgets::chip(ui, label, kind == k).clicked() && kind != k {
                app.actions.push(Action::Go(Page::YtLibrary(k)));
            }
        }
        if app.logged_in && widgets::chip(ui, crate::tr!("nav-refresh"), false).clicked() {
            app.yt_state.lib_loading = true;
            app.yt_state.lib_error = None;
            app.backend.request(Req::YtLibrary { kind, continuation: None });
        }
    });
    ui.add_space(12.0);

    if !app.logged_in {
        sign_in_prompt(app, ui, crate::tr!("yt-library-sign-in"));
        return;
    }
    if let Some(err) = &app.yt_state.lib_error {
        error_box(ui, err);
    }

    if kind == YtLibKind::Playlists {
        let lists = app.yt_state.lib_playlists.clone();
        match lists {
            Some(items) if !items.is_empty() => playlist_grid(app, ui, &items),
            Some(_) => { widgets::note(ui, crate::tr!("yt-library-no-playlists"), theme::regular(14.0), theme::text_dim()); }
            None => loading_note(ui, crate::tr!("yt-playlists-loading")),
        }
        return;
    }

    let feed = app.yt_state.feed_for(kind).cloned();
    match feed {
        Some(f) if !f.videos.is_empty() => {
            video_grid(app, ui, &f.videos);
        }
        Some(_) => { widgets::note(ui, crate::tr!("yt-library-section-empty"), theme::regular(14.0), theme::text_dim()); }
        None => loading_note(ui, crate::tr!("yt-library-loading")),
    }
}

pub(super) fn search(app: &mut App, ui: &mut Ui, query: &str, _now: f64) {
    ui.label(RichText::new(crate::tr!("yt-search-title", query = query)).font(theme::bold(22.0)).color(theme::text()));
    ui.add_space(8.0);

    let current_filter = app.yt_state.search_filter;
    ui.horizontal_wrapped(|ui| {
        for f in YtSearchFilter::ALL {
            if widgets::chip(ui, f.label(), current_filter == f).clicked() && current_filter != f {
                app.yt_state.search_filter = f;
                app.yt_state.search_loading = true;
                app.yt_state.search_error = None;
                app.yt_state.search_results = None;
                app.backend.request(Req::YtSearch {
                    query: query.to_owned(),
                    filter: f,
                    continuation: None,
                });
            }
        }
    });
    ui.add_space(12.0);

    if let Some(err) = &app.yt_state.search_error {
        error_box(ui, err);
    }

    let results = app.yt_state.search_results.clone();
    match results {
        Some(res) => {
            if !res.channels.is_empty() {
                ui.label(RichText::new(crate::tr!("yt-channels")).font(theme::semibold(16.0)).color(theme::text()));
                ui.add_space(6.0);
                for ch in &res.channels {
                    channel_row(app, ui, ch);
                    ui.add_space(6.0);
                }
                ui.add_space(12.0);
            }
            if !res.playlists.is_empty() {
                ui.label(RichText::new(crate::tr!("nav-playlists")).font(theme::semibold(16.0)).color(theme::text()));
                ui.add_space(6.0);
                playlist_grid(app, ui, &res.playlists);
                ui.add_space(12.0);
            }
            if !res.videos.is_empty() {
                ui.label(RichText::new(crate::tr!("nav-videos")).font(theme::semibold(16.0)).color(theme::text()));
                ui.add_space(6.0);
                video_grid(app, ui, &res.videos);
            } else if res.channels.is_empty() && res.playlists.is_empty() {
                widgets::note(ui, crate::tr!("nav-no-results"), theme::regular(14.0), theme::text_dim());
            }
        }
        None => loading_note(ui, crate::tr!("yt-searching")),
    }
}

pub(super) fn channel(app: &mut App, ui: &mut Ui, id: &str, _now: f64) {
    if let Some(err) = &app.yt_state.channel_error {
        error_box(ui, err);
    }
    let page = app.yt_state.channel.clone().filter(|c| c.id == id);
    let current_tab = app.yt_state.channel_tab;
    match page {
        Some(ch) => {
            if let Some(banner) = &ch.banner {
                let bw = ui.available_width();
                let bh = (bw * 0.16).clamp(90.0, 170.0);
                let (br, _) = ui.allocate_exact_size(vec2(bw, bh), Sense::hover());
                paint_thumb_16_9(ui, br, banner, 12.0);
                ui.add_space(12.0);
            }
            ui.horizontal_wrapped(|ui| {
                if let Some(av) = &ch.avatar {
                    let (ar, _) = ui.allocate_exact_size(Vec2::splat(64.0), Sense::hover());
                    paint_thumb_16_9(ui, ar, av, 32.0);
                    ui.add_space(10.0);
                }
                ui.vertical(|ui| {
                    ui.label(RichText::new(&ch.name).font(theme::bold(24.0)).color(theme::text()));
                    let mut meta = Vec::new();
                    if let Some(h) = &ch.handle {
                        meta.push(h.clone());
                    }
                    if let Some(s) = &ch.subs {
                        meta.push(s.clone());
                    }
                    if !meta.is_empty() {
                        ui.label(RichText::new(meta.join(" • ")).font(theme::regular(13.0)).color(theme::text_dim()));
                    }
                });
                ui.add_space(16.0);
                let is_own = app.yt_state.my_channel_id.as_deref() == Some(ch.id.as_str());
                if is_own {
                    if app.logged_in && app.channels.is_none() && app.channels_asked.is_none() {
                        app.channels_asked = Some(_now);
                        app.backend.request(Req::Channels);
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                        super::pages::channel_picker(app, ui);
                        if widgets::pill(ui, crate::tr!("yt-studio-open"), Some(icon::LINK), true).clicked() {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(format!("https://studio.youtube.com/channel/{}", ch.id)));
                        }
                        if widgets::pill(ui, crate::tr!("yt-manage-videos"), None, false).clicked() {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(format!("https://studio.youtube.com/channel/{}/videos/upload", ch.id)));
                        }
                        if widgets::pill(ui, crate::tr!("yt-customize-channel"), None, false).clicked() {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(format!("https://studio.youtube.com/channel/{}/editing/images", ch.id)));
                        }
                    });
                } else {
                    let subscribed = ch.subscribed.unwrap_or(false);
                    let busy = app.subscriptions.busy();
                    ui.add_enabled_ui(!busy, |ui| {
                        if widgets::pill(ui, if subscribed { crate::tr!("ui-subscribed") } else { crate::tr!("ui-subscribe") }, None, !subscribed).clicked() {
                            app.actions.push(Action::YtSubscribe { channel_id: id.to_owned(), on: !subscribed });
                        }
                    });
                }
            });
            if let Some(desc) = ch.description.as_deref().filter(|d| !d.trim().is_empty()) {
                ui.add_space(6.0);
                let short: String = desc.chars().take(180).collect();
                ui.label(RichText::new(short).font(theme::regular(12.5)).color(theme::text_dim()));
            }
            ui.add_space(14.0);
            ui.horizontal_wrapped(|ui| {
                for tab in YtChannelTab::ALL {
                    if widgets::chip(ui, tab.label(), current_tab == tab).clicked() && current_tab != tab {
                        app.yt_state.channel_tab = tab;
                        app.yt_state.channel_loading = true;
                        app.yt_state.channel_error = None;
                        app.backend.request(Req::YtChannel {
                            id: id.to_owned(),
                            tab,
                            continuation: None,
                        });
                    }
                }
            });
            ui.add_space(12.0);

            if app.yt_state.channel_loading && ch.tab != current_tab {
                loading_note(ui, crate::tr!("yt-tab-loading"));
                return;
            }
            if current_tab == YtChannelTab::Playlists {
                if !ch.playlists.is_empty() {
                    playlist_grid(app, ui, &ch.playlists);
                } else if !ch.videos.is_empty() {
                    video_grid(app, ui, &ch.videos);
                } else {
                    widgets::note(ui, crate::tr!("yt-channel-no-playlists"), theme::regular(14.0), theme::text_dim());
                }
            } else if current_tab == YtChannelTab::Shorts {
                let items = if !ch.shorts.is_empty() { &ch.shorts } else { &ch.videos };
                if items.is_empty() {
                    widgets::note(ui, crate::tr!("yt-channel-no-shorts"), theme::regular(14.0), theme::text_dim());
                } else {
                    shorts_grid(app, ui, items);
                }
            } else if ch.videos.is_empty() {
                widgets::note(ui, crate::tr!("yt-channel-no-content"), theme::regular(14.0), theme::text_dim());
            } else {
                video_grid(app, ui, &ch.videos);
            }
        }
        None => loading_note(ui, crate::tr!("yt-channel-loading")),
    }
}

// ------------------------------------------------------------------ Watch View

pub(super) fn watch(app: &mut App, ui: &mut Ui, video_id: &str, _now: f64) {
    // Only auto-start playback when arriving via navigation or with a non-matching current video.
    // Note: advancing the queue already syncs app.page + last_watch_nav_id in start_current().
    let playing_this = app.current_id() == Some(video_id);
    if !playing_this && app.yt_state.last_watch_nav_id != video_id {
        app.yt_state.last_watch_nav_id = video_id.to_owned();
        if let Some(wd) = app.yt_state.watch.as_ref().filter(|w| w.video.as_ref().is_some_and(|v| v.id == video_id)).cloned() {
            if let Some(v) = wd.video {
                app.yt_state.audio_only = false;
                app.picked = true;
                app.play_list(vec![v.into_track()], 0);
            }
        } else {
            let placeholder = YtVideo {
                id: video_id.to_owned(),
                title: video_id.to_owned(),
                channel: String::new(),
                channel_id: None,
                thumbs: vec![],
                duration: None,
                duration_secs: None,
                views: None,
                published: None,
                is_live: false,
                watched_ratio: None,
            };
            app.yt_state.audio_only = false;
            app.picked = true;
            app.play_list(vec![placeholder.into_track()], 0);
        }
    }
    prepare_captions_for(app, video_id);

    let watch_data = app.yt_state.watch.clone().filter(|w| {
        app.yt_state.watch_id == video_id || w.video.as_ref().is_some_and(|v| v.id == video_id)
    });
    let wide = ui.available_width() >= 960.0;
    let right_w = if wide { 350.0 } else { ui.available_width() };

    if app.yt_state.theater_mode {
        watch_player(app, ui, video_id, watch_data.as_ref(), true);
        ui.add_space(14.0);
        if wide {
            let gap = 16.0;
            let total_w = ui.available_width();
            let left_w = (total_w - right_w - gap).max(380.0);
            let default_x = ui.spacing().item_spacing.x;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                ui.allocate_ui_with_layout(vec2(left_w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.x = default_x;
                    ui.set_width(left_w);
                    ui.set_max_width(left_w);
                    watch_info(app, ui, video_id, watch_data.as_ref());
                });
                ui.allocate_ui_with_layout(vec2(right_w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.x = default_x;
                    ui.set_width(right_w);
                    ui.set_max_width(right_w);
                    watch_right_column(app, ui, watch_data.as_ref());
                });
            });
        } else {
            watch_info(app, ui, video_id, watch_data.as_ref());
            ui.add_space(18.0);
            watch_right_column(app, ui, watch_data.as_ref());
        }
    } else if wide {
        let gap = 16.0;
        let total_w = ui.available_width();
        let left_w = (total_w - right_w - gap).max(380.0);
        let default_x = ui.spacing().item_spacing.x;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            ui.allocate_ui_with_layout(vec2(left_w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.spacing_mut().item_spacing.x = default_x;
                ui.set_width(left_w);
                ui.set_max_width(left_w);
                watch_player(app, ui, video_id, watch_data.as_ref(), false);
                ui.add_space(12.0);
                watch_info(app, ui, video_id, watch_data.as_ref());
            });
            ui.allocate_ui_with_layout(vec2(right_w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.spacing_mut().item_spacing.x = default_x;
                ui.set_width(right_w);
                ui.set_max_width(right_w);
                watch_right_column(app, ui, watch_data.as_ref());
            });
        });
    } else {
        watch_player(app, ui, video_id, watch_data.as_ref(), false);
        ui.add_space(12.0);
        watch_info(app, ui, video_id, watch_data.as_ref());
        ui.add_space(18.0);
        watch_right_column(app, ui, watch_data.as_ref());
    }
}

fn watch_right_column(app: &mut App, ui: &mut Ui, wd: Option<&YtWatchData>) {
    if app.yt_state.ask_open {
        watch_ask_panel(app, ui);
        ui.add_space(14.0);
    }
    watch_queue_panel(app, ui);
    ui.add_space(14.0);
    watch_related(app, ui, wd);
}

fn watch_track(app: &App, video_id: &str, wd: Option<&YtWatchData>) -> Track {
    app.current().cloned().unwrap_or_else(|| {
        wd.and_then(|d| d.video.as_ref())
            .map(YtVideo::into_track)
            .unwrap_or_else(|| Track {
                id: video_id.to_owned(),
                video: true,
                ..Default::default()
            })
    })
}

fn watch_player(app: &mut App, ui: &mut Ui, video_id: &str, wd: Option<&YtWatchData>, theater: bool) {
    let stage_w = ui.available_width().max(320.0);
    let max_h = if theater { 660.0 } else { 560.0 };
    let stage_h = (stage_w * 9.0 / 16.0).clamp(200.0, max_h);
    let (stage_rect, _) = ui.allocate_exact_size(vec2(stage_w, stage_h), Sense::hover());

    ui.painter().rect_filled(stage_rect, CornerRadius::same(12), Color32::BLACK);

    let track = watch_track(app, video_id, wd);

    if app.pip_popup_open {
        let fallback_url = format!("https://i.ytimg.com/vi/{video_id}/hqdefault.jpg");
        paint_thumb_16_9(ui, stage_rect, &fallback_url, 12.0);
        ui.painter().rect_filled(stage_rect, CornerRadius::same(12), theme::shade(0.60));
        ui.painter().text(
            stage_rect.center() - vec2(0.0, 12.0),
            Align2::CENTER_CENTER,
            crate::tr!("yt-pip-playing"),
            theme::semibold(15.0),
            Color32::WHITE,
        );
        ui.painter().text(
            stage_rect.center() + vec2(0.0, 12.0),
            Align2::CENTER_CENTER,
            crate::tr!("yt-pip-return-click"),
            theme::regular(12.0),
            Color32::from_rgba_unmultiplied(255, 255, 255, 195),
        );
    } else if !app.yt_state.audio_only {
        if let Some(tex) = nowplaying::video_frame(app, ui.ctx(), &track) {
            let tw = tex.size()[0].max(1) as f32;
            let th = tex.size()[1].max(1) as f32;
            let scale = (stage_rect.width() / tw).min(stage_rect.height() / th);
            let fit = vec2(tw * scale, th * scale);
            let pic = Rect::from_center_size(stage_rect.center(), fit);
            egui::Image::from_texture((tex.id(), fit))
                .corner_radius(CornerRadius::same(12))
                .paint_at(ui, pic);
        } else {
            let fallback_url = format!("https://i.ytimg.com/vi/{video_id}/hqdefault.jpg");
            paint_thumb_16_9(ui, stage_rect, &fallback_url, 12.0);
            ui.painter().rect_filled(stage_rect, CornerRadius::same(12), theme::shade(0.35));
            let failed = app.yt_state.video_failed_id.as_deref() == Some(track.id.as_str())
                || app.video.as_ref().is_some_and(|(id, p)| id == &track.id && p.as_ref().is_some_and(|pl| pl.failed()));
            if failed {
                ui.painter().text(
                    stage_rect.center() + vec2(0.0, 28.0),
                    Align2::CENTER_CENTER,
                    crate::tr!("yt-stream-failed"),
                    theme::regular(13.0),
                    Color32::from_rgba_unmultiplied(255, 190, 190, 235),
                );
                let retry_r = Rect::from_center_size(stage_rect.center() + vec2(0.0, 56.0), vec2(124.0, 28.0));
                let r_resp = ui.interact(retry_r, ui.scope_id().with(("yt-retry-v", video_id)), Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                ui.painter().rect_filled(retry_r, CornerRadius::same(14), Color32::from_rgba_unmultiplied(255, 255, 255, if r_resp.hovered() { 55 } else { 32 }));
                ui.painter().text(retry_r.center(), Align2::CENTER_CENTER, crate::tr!("yt-retry"), theme::semibold(12.0), Color32::WHITE);
                if r_resp.clicked() {
                    app.yt_state.video_failed_id = None;
                    app.yt_state.video_failed_sources.clear();
                    app.yt_state.video_fallback_video_id = track.id.clone();
                    app.video = Some((track.id.clone(), None));
                    app.backend.request(Req::VideoStream {
                        video_id: track.id.clone(),
                        max_height: app.video_quality,
                        skip_sources: Vec::new(),
                        refused_source: None,
                    });
                }
            } else {
                let loading = app.video.as_ref().is_some_and(|(id, p)| id == &track.id && p.as_ref().is_none_or(|pl| !pl.failed()));
                if loading {
                    ui.painter().text(
                        stage_rect.center() + vec2(0.0, 32.0),
                        Align2::CENTER_CENTER,
                        crate::tr!("yt-stream-preparing"),
                        theme::regular(13.0),
                        Color32::from_rgba_unmultiplied(255, 255, 255, 220),
                    );
                }
                widgets::icon_at(ui, stage_rect.center(), icon::PLAY, 38.0, Color32::from_rgba_unmultiplied(255, 255, 255, 210));
            }
        }
    } else {
        let fallback_url = format!("https://i.ytimg.com/vi/{video_id}/hqdefault.jpg");
        paint_thumb_16_9(ui, stage_rect, &fallback_url, 12.0);
        ui.painter().rect_filled(stage_rect, CornerRadius::same(12), theme::shade(0.55));
        ui.painter().text(
            stage_rect.center(),
            Align2::CENTER_CENTER,
            crate::tr!("yt-audio-only-mode"),
            theme::semibold(16.0),
            Color32::WHITE,
        );
    }

    handle_watch_shortcuts(app, ui);

    let q_pop_id = ui.scope_id().with("yt-q-pop");
    let s_pop_id = ui.scope_id().with("yt-s-pop");
    let cc_pop_id = ui.scope_id().with("yt-cc-pop");
    let pop_open = ui.data(|d| {
        d.get_temp::<bool>(q_pop_id).unwrap_or(false)
            || d.get_temp::<bool>(s_pop_id).unwrap_or(false)
            || d.get_temp::<bool>(cc_pop_id).unwrap_or(false)
    }) || egui::Popup::is_any_open(ui.ctx());

    let hovered = ui.rect_contains_pointer(stage_rect) || pop_open;
    let show_controls = hovered || !app.playing() || app.buffering;
    let ov_alpha = theme::anim_bool(ui.ctx(), ui.scope_id().with("yt-ov-a"), show_controls, 0.16);
    let overlay_h = 62.0_f32.min(stage_rect.height() * 0.45);

    // Captions positioned clearly above the bottom overlay controls
    paint_captions(app, ui, stage_rect, if ov_alpha > 0.05 { overlay_h + 6.0 } else { 14.0 });

    let overlay_r = Rect::from_min_max(pos2(stage_rect.left(), stage_rect.bottom() - overlay_h), stage_rect.max);
    let click_rect = if ov_alpha > 0.05 {
        Rect::from_min_max(stage_rect.min, pos2(stage_rect.right(), overlay_r.top()))
    } else {
        stage_rect
    };

    let stage_resp = ui
        .interact(click_rect, ui.scope_id().with(("yt-stage-click", video_id)), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if stage_resp.double_clicked() {
        app.np_open = true;
        app.set_video_fullscreen(ui.ctx(), true);
    } else if stage_resp.clicked() {
        if app.pip_popup_open {
            app.pip_popup_open = false;
        } else {
            app.toggle();
        }
    }

    // Player right-click context menu (mirrors YouTube's player context menu)
    widgets::context_popup(&stage_resp).show(|ui| {
        widgets::menu_body(ui, 260.0);
        let loop_on = app.queue.repeat == Repeat::One;
        if widgets::menu_choice(ui, crate::tr!("yt-loop"), loop_on) {
            app.queue.repeat = if loop_on { Repeat::Off } else { Repeat::One };
        }
        widgets::menu_divider(ui);
        if widgets::menu_action(ui, Some(icon::COPY), crate::tr!("yt-copy-video-url")) {
            copy_yt_url(app, ui, video_id, None);
        }
        let secs = app.current_at().as_secs() as u32;
        if widgets::menu_action(ui, Some(icon::COPY), crate::tr!("yt-copy-video-url-at-time")) {
            copy_yt_url(app, ui, video_id, Some(secs));
        }
        if widgets::menu_action(ui, Some(icon::LINK), crate::tr!("yt-open-in-browser")) {
            open_yt_url(ui, video_id, Some(secs));
        }
        widgets::menu_divider(ui);
        if widgets::menu_choice(ui, crate::tr!("yt-captions-shortcut"), app.yt_state.cc_enabled) {
            toggle_cc(app);
        }
        if widgets::menu_choice(ui, crate::tr!("yt-theater-mode"), app.yt_state.theater_mode) {
            app.yt_state.theater_mode = !app.yt_state.theater_mode;
        }
        if widgets::menu_choice(ui, crate::tr!("yt-popout-pip"), app.pip_popup_open) {
            app.pip_popup_open = !app.pip_popup_open;
        }
    });

    // Keep a slim progress indicator visible even while the controls are hidden.
    if ov_alpha <= 0.02 {
        let pos = app.current_at().as_secs_f32();
        let total = app.audio.status.duration().map(|d| d.as_secs_f32()).or_else(|| track.duration.map(|d| d as f32)).unwrap_or(0.0);
        let frac = if total > 0.0 { (pos / total).clamp(0.0, 1.0) } else { 0.0 };
        let line = Rect::from_min_max(pos2(stage_rect.left() + 12.0, stage_rect.bottom() - 4.0), pos2(stage_rect.right() - 12.0, stage_rect.bottom() - 1.0));
        ui.painter().rect_filled(line, CornerRadius::same(2), Color32::from_rgba_unmultiplied(255, 255, 255, 75));
        if frac > 0.0 {
            let played = Rect::from_min_max(line.min, pos2(line.left() + line.width() * frac, line.bottom()));
            ui.painter().rect_filled(played, CornerRadius::same(2), Color32::from_rgb(255, 28, 48));
        }
    }

    if ov_alpha > 0.02 {
        ui.painter().rect_filled(
            overlay_r,
            CornerRadius { nw: 0, ne: 0, sw: 12, se: 12 },
            Color32::from_rgba_unmultiplied(0, 0, 0, (210.0 * ov_alpha) as u8),
        );

        let pos_secs = app.current_at().as_secs_f32();
        let total_secs = app.audio.status.duration().map(|d| d.as_secs_f32()).or_else(|| track.duration.map(|d| d as f32)).unwrap_or(0.0);

        let bar_hit = Rect::from_min_max(
            pos2(overlay_r.left() + 12.0, overlay_r.top() + 2.0),
            pos2(overlay_r.right() - 12.0, overlay_r.top() + 16.0),
        );
        let seek_resp = ui.interact(bar_hit, ui.scope_id().with("yt-ov-seek"), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let thick = if seek_resp.hovered() || seek_resp.dragged() { 5.0 } else { 3.0 };
        let track_line = Rect::from_center_size(bar_hit.center(), vec2(bar_hit.width(), thick));
        ui.painter().rect_filled(track_line, CornerRadius::same(2), Color32::from_rgba_unmultiplied(255, 255, 255, (75.0 * ov_alpha) as u8));
        let frac = if total_secs > 0.0 { (pos_secs / total_secs).clamp(0.0, 1.0) } else { 0.0 };
        let filled = Rect::from_min_max(track_line.min, pos2(track_line.left() + track_line.width() * frac, track_line.bottom()));
        let yt_red = Color32::from_rgba_unmultiplied(255, 28, 48, (255.0 * ov_alpha) as u8);
        ui.painter().rect_filled(filled, CornerRadius::same(2), yt_red);

        // Chapter divider ticks on seek bar
        if let Some(chapters) = wd.map(|d| d.chapters.as_slice()) && total_secs > 0.0 {
            for ch in chapters.iter().skip(1) {
                let cf = (ch.start_secs as f32 / total_secs).clamp(0.0, 1.0);
                let cx = track_line.left() + track_line.width() * cf;
                ui.painter().rect_filled(
                    Rect::from_center_size(pos2(cx, track_line.center().y), vec2(2.0, thick + 2.0)),
                    0.0,
                    Color32::from_rgba_unmultiplied(0, 0, 0, (220.0 * ov_alpha) as u8),
                );
            }
        }

        if seek_resp.hovered() || seek_resp.dragged() {
            ui.painter().circle_filled(pos2(filled.right(), track_line.center().y), 6.5, yt_red);
            if total_secs > 0.0 && let Some(hp) = ui.input(|i| i.pointer.hover_pos()) {
                let hf = ((hp.x - track_line.left()) / track_line.width().max(1.0)).clamp(0.0, 1.0);
                let h_secs = (hf * total_secs) as u32;
                let ch_name = wd.and_then(|d| chapter_at(&d.chapters, h_secs)).map(|c| c.title.as_str());
                let tip_text = match ch_name {
                    Some(name) => format!("{} • {name}", fmt_time(h_secs)),
                    None => fmt_time(h_secs),
                };
                let g = ui.painter().layout_no_wrap(tip_text, theme::semibold(11.5), Color32::WHITE);
                let pad = vec2(8.0, 4.0);
                let sz = g.size() + pad * 2.0;
                let cx = hp.x.clamp(track_line.left() + sz.x / 2.0, track_line.right() - sz.x / 2.0);
                let pill_r = Rect::from_min_size(pos2(cx - sz.x / 2.0, bar_hit.top() - sz.y - 6.0), sz);
                ui.painter().rect_filled(pill_r, CornerRadius::same(6), Color32::from_rgba_unmultiplied(12, 12, 16, 235));
                ui.painter().galley(pill_r.min + pad, g, Color32::WHITE);
            }
        }
        if (seek_resp.clicked() || seek_resp.dragged()) && total_secs > 0.0 {
            if let Some(p) = seek_resp.interact_pointer_pos() {
                let t = ((p.x - track_line.left()) / track_line.width().max(1.0)).clamp(0.0, 1.0);
                app.seek_to(Duration::from_secs_f32(t * total_secs));
            }
        }

        // Bottom control row
        let ctl_r = Rect::from_min_max(pos2(overlay_r.left() + 10.0, bar_hit.bottom()), pos2(overlay_r.right() - 10.0, overlay_r.bottom() - 4.0));
        let mut cui = ui.new_child(egui::UiBuilder::new().max_rect(ctl_r).layout(egui::Layout::left_to_right(egui::Align::Center)));
        cui.multiply_opacity(ov_alpha);
        cui.spacing_mut().item_spacing.x = 5.0;

        let play_glyph = if app.playing() || app.buffering { icon::PAUSE } else { icon::PLAY };
        if ov_icon_btn(&mut cui, "play", play_glyph, 18.0, crate::tr!("yt-play-pause-shortcut"), false) {
            app.toggle();
        }
        if ov_icon_btn(&mut cui, "next", icon::SKIP_FORWARD, 17.0, crate::tr!("yt-next-video"), false) {
            app.next();
        }
        let mut vol = app.audio.volume();
        let vol_glyph = if vol == 0.0 { icon::VOLUME_X } else if vol < 0.5 { icon::VOLUME_1 } else { icon::VOLUME_2 };
        if ov_icon_btn(&mut cui, "mute", vol_glyph, 17.0, crate::tr!("yt-mute-shortcut"), false) {
            super::mini::toggle_mute(app, &cui);
        }
        let vs = cui.add_sized(vec2(64.0, 18.0), egui::Slider::new(&mut vol, 0.0..=1.0).show_value(false));
        if vs.changed() {
            app.audio.set_volume(vol);
        }
        cui.add_space(4.0);
        cui.label(
            RichText::new(format!("{} / {}", fmt_time(pos_secs as u32), fmt_time(total_secs as u32)))
                .font(theme::regular(12.0))
                .color(Color32::WHITE),
        );

        cui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            if ov_icon_btn(ui, "full", icon::EXPAND, 16.0, crate::tr!("yt-fullscreen-shortcut"), false) {
                app.np_open = true;
                app.set_video_fullscreen(ui.ctx(), true);
            }
            if ov_icon_btn(ui, "theater", icon::MAXIMIZE_2, 15.5, if theater { crate::tr!("yt-default-view") } else { crate::tr!("yt-theater-mode") }, theater) {
                app.yt_state.theater_mode = !app.yt_state.theater_mode;
            }
            if ov_icon_btn(ui, "mini", icon::SHRINK, 15.5, crate::tr!("yt-miniplayer-shortcut"), false) {
                toggle_yt_miniplayer(app);
            }
            if ov_icon_btn(ui, "pip", icon::PICTURE_IN_PICTURE, 16.0, if app.pip_popup_open { crate::tr!("yt-close-pip") } else { crate::tr!("yt-popout-pip") }, app.pip_popup_open) {
                app.pip_popup_open = !app.pip_popup_open;
            }
            if ov_icon_btn(ui, "audio-only", icon::HEADPHONES, 16.0, if app.yt_state.audio_only { crate::tr!("yt-enable-video") } else { crate::tr!("yt-audio-only") }, app.yt_state.audio_only) {
                app.yt_state.audio_only = !app.yt_state.audio_only;
            }
            let loop_on = app.queue.repeat == Repeat::One;
            if ov_icon_btn(ui, "loop", icon::REPEAT_1, 16.0, if loop_on { crate::tr!("yt-loop-on") } else { crate::tr!("yt-loop-video") }, loop_on) {
                app.queue.repeat = if loop_on { Repeat::Off } else { Repeat::One };
            }

            let active_h = app.video.as_ref()
                .filter(|(id, _)| id == &track.id)
                .and_then(|(_, p)| p.as_ref().map(|pl| pl.height()))
                .unwrap_or(app.video_quality);
            let q_btn = ui.add(egui::Button::new(RichText::new(nowplaying::quality_label(active_h)).font(theme::semibold(11.5)).color(Color32::WHITE)).fill(Color32::from_rgba_unmultiplied(255, 255, 255, 28)).corner_radius(CornerRadius::same(6)))
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(crate::tr!("yt-video-quality"));
            let mut q_open = false;
            widgets::menu_popup(&q_btn).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).align(egui::RectAlign::TOP_END).show(|ui| {
                q_open = true;
                let choices: Vec<u32> = if app.yt_state.available_qualities.is_empty() {
                    super::VIDEO_QUALITIES.to_vec()
                } else {
                    app.yt_state.available_qualities.clone()
                };
                for q in choices {
                    if ui.selectable_label(app.video_quality == q, nowplaying::quality_label(q)).clicked() {
                        nowplaying::set_video_quality(app, q);
                        ui.close();
                    }
                }
            });
            ui.ctx().data_mut(|d| d.insert_temp(q_pop_id, q_open));

            let s_open = speed_menu_button(app, ui, s_pop_id);
            ui.ctx().data_mut(|d| d.insert_temp(s_pop_id, s_open));

            let cc_open = cc_menu_button(app, ui, cc_pop_id);
            ui.ctx().data_mut(|d| d.insert_temp(cc_pop_id, cc_open));
        });
    }
}

fn watch_info(app: &mut App, ui: &mut Ui, video_id: &str, wd: Option<&YtWatchData>) {
    let track = watch_track(app, video_id, wd);
    let title = wd.and_then(|d| d.video.as_ref()).map(|v| v.title.as_str()).filter(|s| !s.is_empty()).unwrap_or(&track.title);
    ui.label(RichText::new(title).font(theme::bold(20.0)).color(theme::text()));
    ui.add_space(8.0);

    // Channel + Subscribe + Action Pills (Like / Dislike / Watch Later / Save to Playlist / Share / Open)
    let ch_id = wd.and_then(|d| d.video.as_ref()).and_then(|v| v.channel_id.clone()).or_else(|| track.first_artist_id().map(str::to_owned));
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), 0.0),
        egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true),
        |ui| {
            if let Some(ch_av) = wd.and_then(|d| d.channel_avatar.as_deref()) {
                let (ar, _) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::hover());
                paint_thumb_16_9(ui, ar, ch_av, 17.0);
            }
            let ch_name = wd.and_then(|d| d.video.as_ref()).map(|v| v.channel.as_str()).filter(|s| !s.is_empty()).unwrap_or_else(|| {
                track.artists.first().map(|a| a.name.as_str()).unwrap_or("YouTube")
            });
            if let Some(cid) = ch_id.clone() {
                if ui.link(RichText::new(ch_name).font(theme::semibold(14.5))).clicked() {
                    app.actions.push(Action::Go(Page::YtChannel(cid)));
                }
            } else {
                ui.label(RichText::new(ch_name).font(theme::semibold(14.5)).color(theme::text()));
            }
            if let Some(subs) = wd.and_then(|d| d.subs.as_deref()) {
                ui.label(RichText::new(format!("({subs})")).font(theme::regular(12.5)).color(theme::text_dim()));
            }
            if let Some(cid) = ch_id {
                let subscribed = wd.and_then(|d| d.subscribed).unwrap_or(false);
                let busy = app.subscriptions.busy();
                ui.add_enabled_ui(!busy, |ui| {
                    if widgets::pill(ui, if subscribed { crate::tr!("ui-subscribed") } else { crate::tr!("ui-subscribe") }, None, !subscribed).clicked() {
                        app.actions.push(Action::YtSubscribe { channel_id: cid, on: !subscribed });
                    }
                });
            }
        },
    );

    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        let liked = app.ratings.is_liked(&track.id, &app.liked);
        let disliked = app.ratings.get(&track.id) == Some(SongRating::Dislike);
        let like_lbl = match wd.and_then(|d| d.likes.as_deref()) {
            Some(l) if !l.is_empty() => crate::tr!("yt-like-count", count = l),
            _ => if liked { crate::tr!("yt-liked").to_owned() } else { crate::tr!("ui-like").to_owned() },
        };
        if widgets::pill(ui, &like_lbl, Some(icon::HEART), liked).clicked() {
            app.actions.push(Action::Like(track.clone(), !liked));
        }
        if widgets::pill(ui, if disliked { crate::tr!("yt-disliked") } else { crate::tr!("yt-dislike") }, Some(icon::THUMBS_DOWN), disliked).clicked() {
            app.actions.push(if disliked { Action::RemoveDislike(track.id.clone()) } else { Action::Dislike(track.clone()) });
        }
        if widgets::pill(ui, crate::tr!("yt-nav-watch-later"), Some(icon::HISTORY), false).clicked() {
            request_watch_later(app, video_id);
        }
        if widgets::pill(ui, crate::tr!("yt-save"), Some(icon::LIST_PLUS), false).clicked() {
            app.actions.push(Action::AddToPlaylist(vec![track.clone()]));
        }
        if widgets::pill(ui, crate::tr!("yt-download-mp4"), Some(icon::DOWNLOAD), false).clicked() {
            app.actions.push(Action::YtDownloadVideo(track.clone()));
        }
        if app.logged_in && wd.and_then(|d| d.ask.as_ref()).is_some() {
            if widgets::pill(ui, crate::tr!("yt-ask-gemini"), Some(icon::SPARKLES), app.yt_state.ask_open).clicked() {
                app.yt_state.reset_ask_for(video_id, wd.and_then(|d| d.ask.as_ref()));
                app.yt_state.ask_open = !app.yt_state.ask_open;
                if app.yt_state.ask_open
                    && !app.yt_state.ask_bootstrapped
                    && !app.yt_state.ask_loading
                    && app.yt_state.ask_suggestions.is_empty()
                    && app.yt_state.ask_free_text_cmd.is_none()
                    && let Some(cont) = app.yt_state.ask_panel_cont.clone()
                {
                    app.yt_state.ask_loading = true;
                    app.yt_state.ask_error = None;
                    app.backend.request(Req::YtAskBootstrap {
                        video_id: video_id.to_owned(),
                        continuation: cont,
                    });
                }
            }
        }
        if widgets::pill(ui, crate::tr!("ui-share"), Some(icon::COPY), false).clicked() {
            copy_yt_url(app, ui, video_id, None);
        }
        if widgets::pill(ui, crate::tr!("yt-open-in-browser-cap"), Some(icon::LINK), false).clicked() {
            open_yt_url(ui, video_id, None);
        }
    });

    // Stats line
    let mut stats = Vec::new();
    if let Some(views) = wd.and_then(|d| d.views.as_deref()) {
        stats.push(views.to_owned());
    }
    if let Some(date) = wd.and_then(|d| d.date.as_deref()) {
        stats.push(date.to_owned());
    }
    if !stats.is_empty() {
        ui.add_space(6.0);
        ui.label(RichText::new(stats.join(" • ")).font(theme::regular(12.5)).color(theme::text_dim()));
    }

    // Chapters bar (Bölümler)
    if let Some(chapters) = wd.map(|d| &d.chapters).filter(|c| !c.is_empty()) {
        ui.add_space(10.0);
        let cur_secs = app.current_at().as_secs() as u32;
        let active_idx = chapters.iter().rposition(|c| c.start_secs <= cur_secs);
        egui::Frame::new()
            .fill(theme::glass(0.06))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(crate::tr!("yt-chapters-count", count = chapters.len())).font(theme::semibold(13.5)).color(theme::text()));
                    if let Some(ch) = active_idx.and_then(|i| chapters.get(i)) {
                        ui.label(RichText::new(format!("• {} {}", fmt_time(ch.start_secs), ch.title)).font(theme::regular(12.5)).color(theme::RED));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let lbl = if app.yt_state.chapters_expanded { crate::tr!("yt-hide") } else { crate::tr!("nav-show-all") };
                        if ui.link(RichText::new(lbl).font(theme::semibold(12.0))).clicked() {
                            app.yt_state.chapters_expanded = !app.yt_state.chapters_expanded;
                        }
                    });
                });
                if app.yt_state.chapters_expanded {
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        for (i, ch) in chapters.iter().enumerate() {
                            let active = active_idx == Some(i);
                            if widgets::chip(ui, &format!("{} {}", fmt_time(ch.start_secs), ch.title), active).clicked() {
                                app.seek_to(Duration::from_secs(ch.start_secs as u64));
                            }
                        }
                    });
                }
            });
    }

    if let Some(desc) = wd.map(|d| d.description.as_str()).filter(|d| !d.trim().is_empty()) {
        ui.add_space(10.0);
        let box_r = ui.available_rect_before_wrap();
        egui::Frame::new()
            .fill(theme::glass(0.06))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::same(12))
            .show(ui, |ui| {
                ui.set_width((box_r.width() - 24.0).max(100.0));
                let shown: String = if app.yt_state.desc_expanded || desc.chars().count() <= 220 {
                    desc.to_owned()
                } else {
                    format!("{}…", desc.chars().take(220).collect::<String>())
                };
                ui.label(RichText::new(shown).font(theme::regular(13.0)).color(theme::text_dim()));
                if desc.chars().count() > 220 {
                    let lbl = if app.yt_state.desc_expanded { crate::tr!("yt-show-less") } else { crate::tr!("yt-show-more") };
                    if ui.link(RichText::new(lbl).font(theme::semibold(12.5))).clicked() {
                        app.yt_state.desc_expanded = !app.yt_state.desc_expanded;
                    }
                }
            });
    }

    if let Some(err) = &app.yt_state.watch_error {
        ui.add_space(6.0);
        error_box(ui, err);
    }

    ui.add_space(12.0);
    if widgets::chip(ui, if app.yt_state.watch_comments_open { crate::tr!("yt-hide-comments") } else { crate::tr!("yt-show-comments") }, app.yt_state.watch_comments_open).clicked() {
        app.yt_state.watch_comments_open = !app.yt_state.watch_comments_open;
    }
    if app.yt_state.watch_comments_open {
        ui.add_space(8.0);
        super::comments::panel(app, ui);
    }
}

fn chapter_at(chapters: &[YtChapter], secs: u32) -> Option<&YtChapter> {
    chapters.iter().rfind(|c| c.start_secs <= secs)
}

/// Extract clickable timestamps (`MM:SS` or `H:MM:SS`) from Gemini's answer text.
pub(super) fn extract_timestamps(text: &str) -> Vec<(String, u32)> {
    let mut found = Vec::new();
    for raw in text.split_whitespace() {
        let tok = raw.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | ',' | '.' | ';' | ':' | '!' | '?' | '*' | '`'));
        if let Some(secs) = crate::ytweb::parse_duration_secs(tok)
            && !found.iter().any(|(_, s)| *s == secs)
        {
            found.push((tok.to_owned(), secs));
        }
    }
    found
}

fn watch_ask_panel(app: &mut App, ui: &mut Ui) {
    let video_id = app.yt_state.ask_video_id.clone();
    egui::Frame::new()
        .fill(theme::glass(0.06))
        .stroke(egui::Stroke::new(1.0, theme::glass(0.12)))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width().max(180.0));
            ui.horizontal(|ui| {
                widgets::icon_at(ui, ui.cursor().min + vec2(8.0, 9.0), icon::SPARKLES, 14.0, theme::RED);
                ui.add_space(18.0);
                ui.label(RichText::new(crate::tr!("yt-ask-panel-title")).font(theme::semibold(15.0)).color(theme::text()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ov_icon_btn_dark(ui, icon::X, crate::tr!("ui-close"), false) {
                        app.yt_state.ask_open = false;
                    }
                });
            });
            ui.add_space(6.0);

            if let Some(err) = &app.yt_state.ask_error {
                error_box(ui, err);
            }

            let messages = app.yt_state.ask_messages.clone();
            if !messages.is_empty() {
                egui::ScrollArea::vertical().max_height(260.0).stick_to_bottom(true).id_salt("yt-ask-msgs").show(ui, |ui| {
                    for msg in &messages {
                        let fill = if msg.is_user {
                            Color32::from_rgba_unmultiplied(255, 48, 72, 42)
                        } else {
                            theme::glass(0.08)
                        };
                        egui::Frame::new()
                            .fill(fill)
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(egui::Margin::same(8))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width().max(140.0));
                                ui.add(egui::Label::new(RichText::new(&msg.text).font(theme::regular(12.5)).color(theme::text())).wrap());
                                if !msg.is_user {
                                    let ts = extract_timestamps(&msg.text);
                                    if !ts.is_empty() {
                                        ui.add_space(4.0);
                                        ui.horizontal_wrapped(|ui| {
                                            for (lbl, secs) in ts.into_iter().take(6) {
                                                if widgets::chip(ui, &lbl, false).clicked() {
                                                    app.seek_to(Duration::from_secs(secs as u64));
                                                }
                                            }
                                        });
                                    }
                                }
                            });
                        ui.add_space(6.0);
                    }
                });
                ui.add_space(4.0);
            }

            if app.yt_state.ask_loading {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new(crate::tr!("yt-ask-thinking")).font(theme::regular(12.0)).color(theme::text_dim()));
                });
                ui.add_space(4.0);
            }

            let suggestions = app.yt_state.ask_suggestions.clone();
            if !suggestions.is_empty() {
                ui.add_enabled_ui(!app.yt_state.ask_loading, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for sug in &suggestions {
                            if widgets::chip(ui, &sug.label, false).clicked() {
                                app.yt_state.ask_messages.push(YtAskMessage { is_user: true, text: sug.label.clone() });
                                app.yt_state.ask_loading = true;
                                app.yt_state.ask_error = None;
                                app.backend.request(Req::YtAskChip {
                                    video_id: video_id.clone(),
                                    continuation: sug.continuation.clone(),
                                });
                            }
                        }
                    });
                });
                ui.add_space(6.0);
            }

            let cmd_opt = app.yt_state.ask_free_text_cmd.clone();
            if let Some(cmd) = cmd_opt {
                let mut send = false;
                ui.add_enabled_ui(!app.yt_state.ask_loading, |ui| {
                    ui.horizontal(|ui| {
                        let input_w = (ui.available_width() - 62.0).max(100.0);
                        let resp = ui.add_sized(
                            vec2(input_w, 28.0),
                            egui::TextEdit::singleline(&mut app.yt_state.ask_input)
                                .hint_text(crate::tr!("yt-ask-placeholder")),
                        );
                        if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            send = true;
                        }
                        if ui.button(crate::tr!("yt-ask-send")).clicked() {
                            send = true;
                        }
                    });
                });
                if send {
                    let text = app.yt_state.ask_input.trim().to_owned();
                    if !text.is_empty() {
                        app.yt_state.ask_input.clear();
                        app.yt_state.ask_messages.push(YtAskMessage { is_user: true, text: text.clone() });
                        app.yt_state.ask_loading = true;
                        app.yt_state.ask_error = None;
                        app.backend.request(Req::YtAskMessage {
                            video_id,
                            text,
                            cmd,
                            player_offset_ms: app.current_at().as_millis() as u64,
                        });
                    }
                }
            } else if !app.yt_state.ask_loading && messages.is_empty() && suggestions.is_empty() {
                ui.label(RichText::new(crate::tr!("yt-ask-unavailable")).font(theme::regular(12.0)).color(theme::text_dim()));
            }
        });
}

fn watch_queue_panel(app: &mut App, ui: &mut Ui) {
    let n = app.queue.entries.len();
    let cur = app.queue.index;
    let open = app.yt_state.queue_panel_open;
    egui::Frame::new()
        .fill(theme::glass(0.06))
        .stroke(egui::Stroke::new(1.0, theme::glass(0.10)))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width().max(180.0));
            ui.horizontal(|ui| {
                ui.label(RichText::new(crate::tr!("ui-queue")).font(theme::semibold(15.5)).color(theme::text()));
                if let Some(i) = cur {
                    ui.label(RichText::new(format!("({} / {n})", i + 1)).font(theme::regular(12.5)).color(theme::text_dim()));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let chev = if open { icon::CHEVRON_UP } else { icon::CHEVRON_DOWN };
                    if ov_icon_btn_dark(ui, chev, if open { crate::tr!("yt-collapse") } else { crate::tr!("yt-expand") }, false) {
                        app.yt_state.queue_panel_open = !open;
                    }
                    if ov_icon_btn_dark(ui, icon::TRASH_2, crate::tr!("yt-clear-queue"), false) {
                        app.actions.push(Action::QueueClear);
                    }
                    let loop_on = app.queue.repeat == Repeat::One;
                    if ov_icon_btn_dark(ui, icon::REPEAT_1, if loop_on { crate::tr!("yt-loop-on") } else { crate::tr!("yt-loop") }, loop_on) {
                        app.queue.repeat = if loop_on { Repeat::Off } else { Repeat::One };
                    }
                });
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if widgets::chip(ui, if app.autoplay { crate::tr!("yt-autoplay-on") } else { crate::tr!("yt-autoplay-off") }, app.autoplay).clicked() {
                    app.autoplay = !app.autoplay;
                }
            });

            if !open {
                return;
            }
            ui.add_space(6.0);
            let entries: Vec<Track> = app.queue.entries.iter().map(|e| e.track.clone()).collect();
            egui::ScrollArea::vertical().max_height(310.0).id_salt("yt-watch-queue").show(ui, |ui| {
                for (i, tr) in entries.iter().enumerate() {
                    let is_cur = cur == Some(i);
                    let w = ui.available_width().max(180.0);
                    let (r, resp) = ui.allocate_exact_size(vec2(w, 54.0), Sense::click());
                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                    let row_hov = ui.rect_contains_pointer(r);
                    if is_cur {
                        ui.painter().rect_filled(r, CornerRadius::same(8), Color32::from_rgba_unmultiplied(255, 48, 72, 34));
                    } else if row_hov {
                        ui.painter().rect_filled(r, CornerRadius::same(8), theme::glass(0.08));
                    }

                    let idx_pos = pos2(r.left() + 12.0, r.center().y);
                    if is_cur {
                        widgets::icon_at(ui, idx_pos, icon::PLAY, 12.0, theme::RED);
                    } else {
                        ui.painter().text(idx_pos, Align2::CENTER_CENTER, (i + 1).to_string(), theme::regular(11.5), theme::text_faint());
                    }

                    let thumb_r = Rect::from_min_size(pos2(r.left() + 24.0, r.top() + 5.0), vec2(78.0, 44.0));
                    let thumb_url = format!("https://i.ytimg.com/vi/{}/mqdefault.jpg", tr.id);
                    paint_thumb_16_9(ui, thumb_r, &thumb_url, 5.0);
                    if let Some(ratio) = app.yt_state.watch_progress.ratio(&tr.id) {
                        paint_watch_progress_bar(ui, thumb_r, ratio, 5.0);
                    }

                    let ctl_reserve = if row_hov { 76.0 } else { 8.0 };
                    let tx = thumb_r.right() + 8.0;
                    let tw = (r.right() - tx - ctl_reserve).max(40.0);
                    widgets::text_at_elided(
                        ui,
                        pos2(tx, r.top() + 8.0),
                        &tr.title,
                        if is_cur { theme::semibold(12.5) } else { theme::regular(12.5) },
                        theme::text(),
                        tw,
                    );
                    let ch = tr.artist_line();
                    if !ch.is_empty() {
                        widgets::text_at_elided(ui, pos2(tx, r.top() + 28.0), &ch, theme::regular(11.0), theme::text_dim(), tw);
                    }

                    let mut act_clicked = false;
                    if row_hov {
                        let btn_y = r.center().y;
                        let del_r = Rect::from_center_size(pos2(r.right() - 14.0, btn_y), Vec2::splat(22.0));
                        let down_r = Rect::from_center_size(pos2(r.right() - 38.0, btn_y), Vec2::splat(22.0));
                        let up_r = Rect::from_center_size(pos2(r.right() - 62.0, btn_y), Vec2::splat(22.0));
                        if small_row_btn(ui, del_r, ("ytq-del", i), icon::X, crate::tr!("ui-remove-queue")) {
                            act_clicked = true;
                            app.actions.push(Action::QueueRemove(i));
                        }
                        if i + 1 < entries.len() && small_row_btn(ui, down_r, ("ytq-dn", i), icon::CHEVRON_DOWN, crate::tr!("yt-move-down")) {
                            act_clicked = true;
                            app.actions.push(Action::QueueMove { from: i, gap: i + 2, id: tr.id.clone(), entry: None });
                        }
                        if i > 0 && small_row_btn(ui, up_r, ("ytq-up", i), icon::CHEVRON_UP, crate::tr!("yt-move-up")) {
                            act_clicked = true;
                            app.actions.push(Action::QueueMove { from: i, gap: i - 1, id: tr.id.clone(), entry: None });
                        }
                    }

                    widgets::right_click_menu(&resp).show(|ui| {
                        widgets::menu_body(ui, 230.0);
                        if widgets::menu_action(ui, Some(icon::PLAY), crate::tr!("player-play-next")) {
                            app.actions.push(Action::QueueNext(i));
                        }
                        if widgets::menu_action(ui, Some(icon::X), crate::tr!("ui-remove-queue")) {
                            app.actions.push(Action::QueueRemove(i));
                        }
                        if in_watch_later(app, &tr.id) {
                            if widgets::menu_action(ui, Some(icon::TRASH_2), crate::tr!("yt-remove-from-watch-later")) {
                                request_watch_later_remove(app, &tr.id);
                            }
                        } else if widgets::menu_action(ui, Some(icon::HISTORY), crate::tr!("yt-save-to-watch-later")) {
                            request_watch_later(app, &tr.id);
                        }
                        if widgets::menu_action(ui, Some(icon::LIST_CHECKS), crate::tr!("yt-save-to-playlist")) {
                            app.actions.push(Action::AddToPlaylist(vec![tr.clone()]));
                        }
                        if widgets::menu_action(ui, Some(icon::DOWNLOAD), crate::tr!("yt-download-video-mp4")) {
                            app.actions.push(Action::YtDownloadVideo(tr.clone()));
                        }
                        if widgets::menu_action(ui, Some(icon::HEADPHONES), crate::tr!("yt-download-audio")) {
                            app.actions.push(Action::Download(tr.clone()));
                        }
                        if let Some(cid) = tr.first_artist_id().filter(|id| id.starts_with("UC")) {
                            if widgets::menu_action(ui, Some(icon::USER), crate::tr!("yt-go-to-channel")) {
                                app.actions.push(Action::Go(Page::YtChannel(cid.to_owned())));
                            }
                        }
                        widgets::menu_divider(ui);
                        if widgets::menu_action(ui, Some(icon::COPY), crate::tr!("ui-copy-link")) {
                            copy_yt_url(app, ui, &tr.id, None);
                        }
                        if widgets::menu_action(ui, Some(icon::LINK), crate::tr!("yt-open-in-browser")) {
                            open_yt_url(ui, &tr.id, None);
                        }
                    });

                    if !act_clicked && resp.clicked() {
                        app.actions.push(Action::QueueJump(i));
                    }
                }
                if entries.len() <= 1 {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(crate::tr!("yt-queue-empty-hint"))
                            .font(theme::regular(11.5))
                            .color(theme::text_dim()),
                    );
                }
            });
        });
}

fn watch_related(app: &mut App, ui: &mut Ui, wd: Option<&YtWatchData>) {
    ui.label(RichText::new(crate::tr!("yt-related-videos")).font(theme::semibold(16.0)).color(theme::text()));
    ui.add_space(8.0);
    let Some(data) = wd else {
        if app.yt_state.watch_loading {
            loading_note(ui, crate::tr!("yt-related-loading"));
        }
        return;
    };
    if data.related.is_empty() {
        widgets::note(ui, crate::tr!("yt-related-empty"), theme::regular(13.0), theme::text_dim());
        return;
    }
    for v in &data.related {
        let w = ui.available_width().max(200.0);
        let (r, resp) = ui.allocate_exact_size(vec2(w, 82.0), Sense::click());
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        let hov = ui.rect_contains_pointer(r);
        if hov {
            ui.painter().rect_filled(r, CornerRadius::same(8), theme::glass(0.08));
        }
        let thumb_r = Rect::from_min_size(r.min + vec2(4.0, 4.0), vec2(132.0, 74.0));
        let fallback_url = format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", v.id);
        paint_thumb_cover(ui, thumb_r, &yt_video_thumb(v), &fallback_url, 6.0);
        let progress = (!v.is_live).then(|| app.yt_state.watch_progress.effective_ratio(&v.id, v.watched_ratio)).flatten();
        if let Some(ratio) = progress {
            paint_watch_progress_bar(ui, thumb_r, ratio, 6.0);
        }
        if let Some(dur) = &v.duration {
            paint_duration_badge(ui, thumb_r, dur, v.is_live, progress.is_some());
        }
        let mut quick_clicked = false;
        if hov {
            quick_clicked |= paint_thumb_quick_actions(app, ui, thumb_r, v);
        }

        let tx = thumb_r.right() + 10.0;
        let tw = (r.right() - tx - 6.0).max(40.0);
        widgets::text_at_elided(ui, pos2(tx, r.top() + 8.0), &v.title, theme::semibold(13.0), theme::text(), tw);
        if !v.channel.is_empty() {
            widgets::text_at_elided(ui, pos2(tx, r.top() + 30.0), &v.channel, theme::regular(12.0), theme::text_dim(), tw);
        }
        let meta = join_meta(v);
        if !meta.is_empty() {
            widgets::text_at_elided(ui, pos2(tx, r.top() + 48.0), &meta, theme::regular(11.5), theme::text_faint(), tw);
        }
        video_context_menu(app, ui, &resp, v);
        if !quick_clicked && resp.clicked() {
            play_yt_video(app, v.clone());
            return;
        }
        ui.add_space(4.0);
    }
}

// ------------------------------------------------------------------ Pop-Out PiP Viewport

/// Floating Always-on-Top Pop-Out video window rendered via `egui::Context::show_viewport_immediate`.
pub(super) fn pip_popup(app: &mut App, ctx: &egui::Context, _now: f64) {
    if !app.pip_popup_open {
        return;
    }
    let Some(track) = app.current().cloned() else {
        app.pip_popup_open = false;
        return;
    };

    let builder = ViewportBuilder::default()
        .with_title(format!("{} — PiP", track.title))
        .with_inner_size([480.0, 270.0])
        .with_min_inner_size([280.0, 158.0])
        .with_always_on_top()
        .with_decorations(false)
        .with_resizable(true);

    let mut close_pip = false;
    let mut return_main = false;
    let mut toggle_play = false;
    let mut flip_cc = false;
    let mut seek_to: Option<f32> = None;

    ctx.show_viewport_immediate(ViewportId::from_hash_of("yt-pip-popup"), builder, |ui, _| {
        let vctx = ui.ctx().clone();
        if vctx.input(|i| i.viewport().close_requested()) {
            close_pip = true;
        }
        let screen = vctx.content_rect();
        ui.painter().rect_filled(screen, 0.0, Color32::BLACK);

        if let Some(tex) = nowplaying::video_frame(app, &vctx, &track) {
            let tw = tex.size()[0].max(1) as f32;
            let th = tex.size()[1].max(1) as f32;
            let scale = (screen.width() / tw).min(screen.height() / th);
            let fit = vec2(tw * scale, th * scale);
            let pic = Rect::from_center_size(screen.center(), fit);
            egui::Image::from_texture((tex.id(), fit)).paint_at(ui, pic);
        } else {
            let fallback = format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", track.id);
            paint_thumb_16_9(ui, screen, &fallback, 0.0);
        }

        let hovered = vctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| screen.contains(p));
        let alpha = theme::anim_bool(&vctx, "yt-pip-hover", hovered, 0.14);

        paint_captions(app, ui, screen, if alpha > 0.05 { 44.0 } else { 8.0 });

        let bg = ui.interact(screen, egui::Id::unique("yt-pip-drag"), Sense::click_and_drag());
        if bg.double_clicked() {
            return_main = true;
        } else if bg.drag_started_by(egui::PointerButton::Primary) {
            vctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }

        if alpha > 0.01 {
            let top_bar = Rect::from_min_max(screen.min, pos2(screen.right(), (screen.top() + 38.0).min(screen.bottom())));
            ui.painter().rect_filled(top_bar, 0.0, Color32::from_rgba_unmultiplied(0, 0, 0, (170.0 * alpha) as u8));
            widgets::text_at_elided(
                ui,
                pos2(top_bar.left() + 10.0, top_bar.center().y - 8.0),
                &track.title,
                theme::semibold(13.0),
                Color32::from_rgba_unmultiplied(255, 255, 255, (240.0 * alpha) as u8),
                (top_bar.width() - 120.0).max(40.0),
            );

            let close_r = Rect::from_center_size(pos2(top_bar.right() - 18.0, top_bar.center().y), Vec2::splat(26.0));
            let close_resp = ui.interact(close_r, egui::Id::unique("yt-pip-close"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(crate::tr!("ui-close"));
            widgets::icon_at(ui, close_r.center(), icon::X, 15.0, Color32::WHITE);
            if close_resp.clicked() {
                close_pip = true;
            }

            let ret_r = Rect::from_center_size(pos2(top_bar.right() - 48.0, top_bar.center().y), Vec2::splat(26.0));
            let ret_resp = ui.interact(ret_r, egui::Id::unique("yt-pip-return"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(crate::tr!("yt-return-to-main"));
            widgets::icon_at(ui, ret_r.center(), icon::SHRINK, 15.0, Color32::WHITE);
            if ret_resp.clicked() {
                return_main = true;
            }

            let cc_r = Rect::from_center_size(pos2(top_bar.right() - 80.0, top_bar.center().y), vec2(30.0, 22.0));
            let cc_resp = ui.interact(cc_r, egui::Id::unique("yt-pip-cc"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(crate::tr!("yt-captions-shortcut"));
            let cc_fill = if app.yt_state.cc_enabled { Color32::from_rgb(255, 48, 72) } else { Color32::from_rgba_unmultiplied(255, 255, 255, 36) };
            ui.painter().rect_filled(cc_r, CornerRadius::same(5), cc_fill);
            ui.painter().text(cc_r.center(), Align2::CENTER_CENTER, "CC", theme::bold(10.5), Color32::WHITE);
            if cc_resp.clicked() {
                flip_cc = true;
            }

            let bot_bar = Rect::from_min_max(pos2(screen.left(), (screen.bottom() - 40.0).max(screen.top())), screen.max);
            ui.painter().rect_filled(bot_bar, 0.0, Color32::from_rgba_unmultiplied(0, 0, 0, (180.0 * alpha) as u8));
            let play_r = Rect::from_center_size(pos2(bot_bar.left() + 20.0, bot_bar.center().y), Vec2::splat(28.0));
            let play_resp = ui.interact(play_r, egui::Id::unique("yt-pip-play"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            widgets::icon_at(ui, play_r.center(), if app.playing() || app.buffering { icon::PAUSE } else { icon::PLAY }, 16.0, Color32::WHITE);
            if play_resp.clicked() {
                toggle_play = true;
            }

            let pos_s = app.current_at().as_secs_f32();
            let dur_s = app.audio.status.duration().map(|d| d.as_secs_f32()).or_else(|| track.duration.map(|d| d as f32)).unwrap_or(0.0);
            let prog_r = Rect::from_min_max(
                pos2(play_r.right() + 6.0, bot_bar.center().y - 8.0),
                pos2((bot_bar.right() - 88.0).max(play_r.right() + 30.0), bot_bar.center().y + 8.0),
            );
            let line_r = Rect::from_center_size(prog_r.center(), vec2(prog_r.width(), 4.0));
            ui.painter().rect_filled(line_r, CornerRadius::same(2), Color32::from_rgba_unmultiplied(255, 255, 255, 70));
            let frac = if dur_s > 0.0 { (pos_s / dur_s).clamp(0.0, 1.0) } else { 0.0 };
            let filled = Rect::from_min_max(line_r.min, pos2(line_r.left() + line_r.width() * frac, line_r.bottom()));
            ui.painter().rect_filled(filled, CornerRadius::same(2), Color32::from_rgb(255, 48, 72));
            let seek_resp = ui.interact(prog_r, egui::Id::unique("yt-pip-seek"), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::PointingHand);
            if (seek_resp.clicked() || seek_resp.dragged()) && dur_s > 0.0 {
                if let Some(p) = seek_resp.interact_pointer_pos() {
                    let t = ((p.x - line_r.left()) / line_r.width().max(1.0)).clamp(0.0, 1.0);
                    seek_to = Some(t * dur_s);
                }
            }
            ui.painter().text(
                pos2(bot_bar.right() - 10.0, bot_bar.center().y),
                Align2::RIGHT_CENTER,
                format!("{} / {}", fmt_time(pos_s as u32), fmt_time(dur_s as u32)),
                theme::regular(11.0),
                Color32::WHITE,
            );
        }

        super::titlebar::resize_edges(&vctx);
        if app.playing() {
            vctx.request_repaint_after(Duration::from_millis(16));
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    });

    if toggle_play {
        app.toggle();
    }
    if flip_cc {
        toggle_cc(app);
    }
    if let Some(secs) = seek_to {
        app.seek_to(Duration::from_secs_f32(secs));
    }
    if close_pip {
        app.pip_popup_open = false;
    }
    if return_main {
        app.pip_popup_open = false;
        app.show_window(ctx);
        if app.app_mode == AppMode::YouTube {
            app.go(Page::YtWatch(track.id));
        }
    }
}

// ------------------------------------------------------------------ Reusable UI blocks

fn video_context_menu(app: &mut App, _ui: &Ui, resp: &egui::Response, v: &YtVideo) {
    widgets::right_click_menu(resp).show(|ui| {
        widgets::menu_body(ui, 235.0);
        if widgets::menu_action(ui, Some(icon::PLAY), crate::tr!("player-play-next")) {
            app.actions.push(Action::PlayNext(v.into_track()));
        }
        if widgets::menu_action(ui, Some(icon::LIST_PLUS), crate::tr!("yt-add-to-queue")) {
            app.actions.push(Action::Enqueue(v.into_track()));
        }
        if in_watch_later(app, &v.id) {
            if widgets::menu_action(ui, Some(icon::TRASH_2), crate::tr!("yt-remove-from-watch-later")) {
                request_watch_later_remove(app, &v.id);
            }
        } else if widgets::menu_action(ui, Some(icon::HISTORY), crate::tr!("yt-save-to-watch-later")) {
            request_watch_later(app, &v.id);
        }
        if widgets::menu_action(ui, Some(icon::LIST_CHECKS), crate::tr!("yt-save-to-playlist")) {
            app.actions.push(Action::AddToPlaylist(vec![v.into_track()]));
        }
        widgets::menu_divider(ui);
        if let Some(cid) = &v.channel_id {
            if widgets::menu_action(ui, Some(icon::USER), crate::tr!("yt-go-to-channel")) {
                app.actions.push(Action::Go(Page::YtChannel(cid.clone())));
            }
        }
        if widgets::menu_action(ui, Some(icon::COPY), crate::tr!("ui-copy-link")) {
            copy_yt_url(app, ui, &v.id, None);
        }
        if widgets::menu_action(ui, Some(icon::LINK), crate::tr!("yt-open-in-browser")) {
            open_yt_url(ui, &v.id, None);
        }
        if widgets::menu_action(ui, Some(icon::DOWNLOAD), crate::tr!("yt-download-video-mp4")) {
            app.actions.push(Action::YtDownloadVideo(v.into_track()));
        }
        if widgets::menu_action(ui, Some(icon::HEADPHONES), crate::tr!("yt-download-audio")) {
            app.actions.push(Action::Download(v.into_track()));
        }
    });
}

fn paint_thumb_quick_actions(app: &mut App, ui: &mut Ui, thumb_r: Rect, v: &YtVideo) -> bool {
    let mut clicked = false;
    let q_r = Rect::from_min_size(pos2(thumb_r.right() - 32.0, thumb_r.top() + 6.0), Vec2::splat(26.0));
    let wl_r = Rect::from_min_size(pos2(thumb_r.right() - 62.0, thumb_r.top() + 6.0), Vec2::splat(26.0));

    let on_wl = app.page == Page::YtLibrary(YtLibKind::WatchLater);
    let wl_glyph = if on_wl { icon::TRASH_2 } else { icon::HISTORY };
    let wl_tip = if on_wl { crate::tr!("yt-remove-from-watch-later") } else { crate::tr!("yt-nav-watch-later") };
    for (rect, id_tag, glyph, tip, is_wl) in [
        (wl_r, "wl", wl_glyph, wl_tip, true),
        (q_r, "eq", icon::LIST_PLUS, crate::tr!("yt-add-to-queue"), false),
    ] {
        let btn_resp = ui
            .interact(rect, ui.scope_id().with(("yt-qa", id_tag, &v.id)), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(tip);
        let bg = if btn_resp.hovered() {
            Color32::from_rgba_unmultiplied(18, 18, 24, 245)
        } else {
            Color32::from_rgba_unmultiplied(12, 12, 16, 200)
        };
        ui.painter().rect_filled(rect, CornerRadius::same(6), bg);
        widgets::icon_at(ui, rect.center(), glyph, 14.0, Color32::WHITE);
        if btn_resp.clicked() {
            clicked = true;
            if is_wl {
                if on_wl {
                    request_watch_later_remove(app, &v.id);
                } else {
                    request_watch_later(app, &v.id);
                }
            } else {
                app.actions.push(Action::Enqueue(v.into_track()));
            }
        }
    }
    clicked
}

fn small_row_btn(ui: &mut Ui, rect: Rect, salt: (&str, usize), glyph: char, tip: &str) -> bool {
    let resp = ui
        .interact(rect, ui.scope_id().with(salt), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tip);
    if resp.hovered() {
        ui.painter().circle_filled(rect.center(), 10.5, theme::glass(0.16));
    }
    widgets::icon_at(ui, rect.center(), glyph, 13.0, if resp.hovered() { theme::text() } else { theme::text_dim() });
    resp.clicked()
}

fn shorts_shelf(app: &mut App, ui: &mut Ui, shorts: &[YtVideo]) {
    let hidden = app.yt_state.shorts_hidden;
    egui::Frame::new()
        .fill(theme::glass(0.04))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width().max(180.0));
            ui.horizontal(|ui| {
                let (b_r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
                ui.painter().circle_filled(b_r.center(), 11.0, Color32::from_rgb(255, 28, 48));
                widgets::icon_at(ui, b_r.center(), icon::PLAY, 11.0, Color32::WHITE);
                ui.label(RichText::new(crate::tr!("yt-shorts-count", count = shorts.len())).font(theme::bold(17.0)).color(theme::text()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::chip(ui, if hidden { crate::tr!("yt-show") } else { crate::tr!("yt-hide") }, false).clicked() {
                        app.yt_state.shorts_hidden = !hidden;
                    }
                });
            });
            if !hidden {
                ui.add_space(10.0);
                egui::ScrollArea::horizontal().id_salt("yt-shorts-shelf").show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 14.0;
                        for v in shorts {
                            short_card(app, ui, v, shorts, 152.0);
                        }
                    });
                });
            }
        });
}

fn shorts_grid(app: &mut App, ui: &mut Ui, shorts: &[YtVideo]) {
    let avail = ui.available_width().max(220.0);
    let cols = ((avail + 14.0) / 184.0).floor().clamp(2.0, 7.0) as usize;
    let gap = 14.0;
    let card_w = ((avail - gap * (cols as f32 - 1.0)) / cols as f32).clamp(130.0, 210.0);
    for chunk in shorts.chunks(cols) {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for v in chunk {
                short_card(app, ui, v, shorts, card_w);
            }
        });
        ui.add_space(12.0);
    }
}

fn short_card(app: &mut App, ui: &mut Ui, v: &YtVideo, list: &[YtVideo], card_w: f32) {
    let thumb_h = card_w * 16.0 / 9.0;
    let card_h = thumb_h + 44.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(card_w, card_h), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let hov = ui.rect_contains_pointer(rect);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("sh"), hov, 0.14);
    if h > 0.0 {
        ui.painter().rect_filled(rect.expand(4.0), CornerRadius::same(12), theme::glass(0.06 * h));
    }

    let thumb_r = Rect::from_min_size(rect.min, vec2(card_w, thumb_h));
    let fallback_url = format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", v.id);
    paint_thumb_cover(ui, thumb_r, &short_thumb_url(v), &fallback_url, 12.0);
    if let Some(ratio) = app.yt_state.watch_progress.effective_ratio(&v.id, v.watched_ratio) {
        paint_watch_progress_bar(ui, thumb_r, ratio, 12.0);
    }
    if h > 0.05 {
        ui.painter().circle_filled(thumb_r.center(), 18.0, theme::shade(0.65 * h));
        widgets::icon_at(ui, thumb_r.center(), icon::PLAY, 17.0, Color32::from_rgba_unmultiplied(255, 255, 255, (240.0 * h) as u8));
    }
    let mut quick_clicked = false;
    if hov {
        quick_clicked |= paint_thumb_quick_actions(app, ui, thumb_r, v);
    }
    widgets::text_at_elided(ui, pos2(rect.left() + 2.0, thumb_r.bottom() + 6.0), &v.title, theme::semibold(12.5), theme::text(), card_w - 4.0);
    if let Some(views) = &v.views {
        widgets::text_at_elided(ui, pos2(rect.left() + 2.0, thumb_r.bottom() + 24.0), views, theme::regular(11.0), theme::text_dim(), card_w - 4.0);
    }
    video_context_menu(app, ui, &resp, v);
    if !quick_clicked && resp.clicked() {
        play_yt_short(app, v.clone(), list);
    }
}

/// Vertical scrollable/swipeable YouTube Shorts player.
pub(super) fn shorts_viewer(app: &mut App, ui: &mut Ui, video_id: &str, now: f64) {
    if app.yt_state.shorts_feed.is_empty() {
        let mut seed = app.yt_state.home.as_ref().map(|h| h.shorts.clone()).unwrap_or_default();
        if seed.is_empty() && let Some(s) = &app.yt_state.subscriptions {
            seed = s.shorts.clone();
        }
        if !seed.is_empty() {
            app.yt_state.shorts_feed = seed;
        }
    }

    if !video_id.is_empty() {
        if let Some(pos) = app.yt_state.shorts_feed.iter().position(|v| v.id == video_id) {
            app.yt_state.shorts_index = pos;
        } else {
            let entry = app
                .yt_state
                .watch
                .as_ref()
                .filter(|w| w.video.as_ref().is_some_and(|v| v.id == video_id))
                .and_then(|w| w.video.clone())
                .unwrap_or_else(|| YtVideo {
                    id: video_id.to_owned(),
                    title: video_id.to_owned(),
                    channel: String::new(),
                    channel_id: None,
                    thumbs: vec![],
                    duration: Some("Shorts".to_owned()),
                    duration_secs: None,
                    views: None,
                    published: None,
                    is_live: false,
                    watched_ratio: None,
                });
            app.yt_state.shorts_feed.insert(0, entry);
            app.yt_state.shorts_index = 0;
        }
    }

    if app.yt_state.shorts_feed.is_empty() {
        if !app.yt_state.home_loading && app.yt_state.home.is_none() {
            app.yt_state.home_loading = true;
            app.backend.request(Req::YtHome { params: None, continuation: None, prev_ids: Vec::new() });
        }
        ui.add_space(40.0);
        ui.vertical_centered(|ui| {
            if app.yt_state.home_loading {
                loading_note(ui, crate::tr!("yt-shorts-loading"));
            } else {
                widgets::note(ui, crate::tr!("yt-shorts-empty"), theme::regular(14.0), theme::text_dim());
                ui.add_space(10.0);
                if widgets::pill(ui, crate::tr!("yt-back-to-home"), Some(icon::HOUSE), true).clicked() {
                    app.actions.push(Action::Go(Page::YtHome));
                }
            }
        });
        return;
    }

    let total = app.yt_state.shorts_feed.len();
    let idx = app.yt_state.shorts_index.min(total - 1);
    app.yt_state.shorts_index = idx;
    let cur = app.yt_state.shorts_feed[idx].clone();

    if idx + 5 >= total && !app.yt_state.shorts_loading_more {
        app.yt_state.shorts_loading_more = true;
        app.backend.request(Req::YtShortsMore {
            seed_video_id: cur.id.clone(),
            continuation: app.yt_state.shorts_continuation.clone(),
        });
    }

    if video_id.is_empty() || (app.current_id() != Some(cur.id.as_str()) && app.yt_state.last_watch_nav_id != cur.id) {
        let vid = cur.id.clone();
        app.yt_state.last_watch_nav_id = vid.clone();
        app.yt_state.audio_only = false;
        app.picked = true;
        prepare_captions_for(app, &vid);
        app.play_list(vec![cur.clone().into_track()], 0);
        if video_id.is_empty() {
            app.page = Page::YtShorts(vid.clone());
            app.yt_state.watch_id = vid.clone();
            app.backend.request(Req::YtWatch { video_id: vid });
        }
    }
    prepare_captions_for(app, &cur.id);
    handle_watch_shortcuts(app, ui);

    let wd = app.yt_state.watch.clone().filter(|w| {
        app.yt_state.watch_id == cur.id || w.video.as_ref().is_some_and(|v| v.id == cur.id)
    });
    let track = watch_track(app, &cur.id, wd.as_ref());

    let avail = ui.available_rect_before_wrap();
    let mut step_delta: isize = 0;

    // Handle mouse wheel switching across the whole viewer except inside comments panel
    let comments_w = if app.yt_state.shorts_comments_open { 320.0 } else { 0.0 };
    let comments_r = if app.yt_state.shorts_comments_open {
        Rect::from_min_max(pos2((avail.right() - comments_w - 8.0).max(avail.left()), avail.top() + 12.0), pos2(avail.right() - 8.0, avail.bottom() - 12.0))
    } else {
        Rect::NOTHING
    };
    let pointer_in_comments = app.yt_state.shorts_comments_open
        && ui.ctx().input(|i| i.pointer.hover_pos()).is_some_and(|p| comments_r.contains(p));
    if !pointer_in_comments && !egui::Popup::is_any_open(ui.ctx()) {
        let scroll_y = ui.ctx().input(|i| i.smooth_scroll_delta.y);
        if scroll_y < -18.0 && now - app.yt_state.shorts_scroll_at > 0.35 {
            app.yt_state.shorts_scroll_at = now;
            step_delta = 1;
        } else if scroll_y > 18.0 && now - app.yt_state.shorts_scroll_at > 0.35 {
            app.yt_state.shorts_scroll_at = now;
            step_delta = -1;
        }
    }

    let reserve_right = if app.yt_state.shorts_comments_open { comments_w + 110.0 } else { 150.0 };
    let stage_h = (avail.height() - 28.0).clamp(320.0, 920.0);
    let stage_w = (stage_h * 9.0 / 16.0).min((avail.width() - reserve_right).max(200.0)).max(180.0);
    let stage_h = stage_h.min(stage_w * 16.0 / 9.0 + 40.0);

    let center_x = if app.yt_state.shorts_comments_open {
        (avail.left() + (avail.width() - comments_w - 90.0) * 0.5).max(avail.left() + stage_w * 0.5 + 16.0)
    } else {
        avail.center().x - 34.0
    };
    let stage_rect = Rect::from_center_size(pos2(center_x, avail.center().y), vec2(stage_w, stage_h));

    // Subtle dark backdrop around stage
    ui.painter().rect_filled(stage_rect, CornerRadius::same(16), Color32::BLACK);

    if app.pip_popup_open {
        let fallback_url = format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", cur.id);
        paint_thumb_cover(ui, stage_rect, &short_thumb_url(&cur), &fallback_url, 16.0);
        ui.painter().rect_filled(stage_rect, CornerRadius::same(16), theme::shade(0.55));
        ui.painter().text(
            stage_rect.center(),
            Align2::CENTER_CENTER,
            crate::tr!("yt-pip-playing-short"),
            theme::semibold(15.0),
            Color32::WHITE,
        );
    } else if let Some(tex) = nowplaying::video_frame(app, ui.ctx(), &track) {
        let tw = tex.size()[0].max(1) as f32;
        let th = tex.size()[1].max(1) as f32;
        let scale = (stage_rect.width() / tw).min(stage_rect.height() / th);
        let fit = vec2(tw * scale, th * scale);
        let pic = Rect::from_center_size(stage_rect.center(), fit);
        egui::Image::from_texture((tex.id(), fit))
            .corner_radius(CornerRadius::same(16))
            .paint_at(ui, pic);
    } else {
        let fallback_url = format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", cur.id);
        paint_thumb_cover(ui, stage_rect, &short_thumb_url(&cur), &fallback_url, 16.0);
        ui.painter().rect_filled(stage_rect, CornerRadius::same(16), theme::shade(0.3));
        widgets::icon_at(ui, stage_rect.center(), icon::PLAY, 40.0, Color32::from_rgba_unmultiplied(255, 255, 255, 220));
    }

    // Bottom scrim for readable metadata + captions
    let bot_h = (stage_rect.height() * 0.28).clamp(110.0, 180.0);
    let bot_scrim = Rect::from_min_max(pos2(stage_rect.left(), stage_rect.bottom() - bot_h), stage_rect.max);
    ui.painter().rect_filled(
        bot_scrim,
        CornerRadius { nw: 0, ne: 0, sw: 16, se: 16 },
        Color32::from_rgba_unmultiplied(0, 0, 0, 145),
    );
    paint_captions(app, ui, stage_rect, 92.0);

    // Click to play/pause, vertical drag swipe to next/prev Short
    let interact_r = Rect::from_min_max(pos2(stage_rect.left(), stage_rect.top() + 44.0), pos2(stage_rect.right(), stage_rect.bottom() - 78.0));
    let drag_id = ui.scope_id().with(("yt-short-drag", &cur.id));
    let stage_resp = ui.interact(interact_r, drag_id, Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::PointingHand);
    if stage_resp.clicked() {
        app.toggle();
    }
    let acc_id = ui.scope_id().with("yt-short-drag-y");
    if stage_resp.dragged() {
        let dy = ui.input(|i| i.pointer.delta().y);
        let acc: f32 = ui.data(|d| d.get_temp(acc_id)).unwrap_or(0.0) + dy;
        ui.data_mut(|d| d.insert_temp(acc_id, acc));
    }
    if stage_resp.drag_stopped() {
        let acc: f32 = ui.data(|d| d.get_temp(acc_id)).unwrap_or(0.0);
        ui.data_mut(|d| d.insert_temp(acc_id, 0.0_f32));
        if acc < -48.0 {
            step_delta = 1;
        } else if acc > 48.0 {
            step_delta = -1;
        }
    }

    // Top overlay inside stage (Back, counter badge, Mute, CC)
    let top_r = Rect::from_min_max(stage_rect.min, pos2(stage_rect.right(), stage_rect.top() + 44.0));
    ui.painter().rect_filled(
        top_r,
        CornerRadius { nw: 16, ne: 16, sw: 0, se: 0 },
        Color32::from_rgba_unmultiplied(0, 0, 0, 120),
    );
    let top_inner = top_r.shrink2(vec2(10.0, 6.0));
    let mut tui = ui.new_child(egui::UiBuilder::new().max_rect(top_inner).layout(egui::Layout::left_to_right(egui::Align::Center)));
    tui.spacing_mut().item_spacing.x = 6.0;
    if ov_icon_btn(&mut tui, "short-back", icon::CHEVRON_LEFT, 17.0, crate::tr!("nav-back"), false) {
        app.actions.push(Action::Go(Page::YtHome));
    }
    tui.label(RichText::new(crate::tr!("yt-shorts-counter", current = idx + 1, total = total)).font(theme::semibold(12.5)).color(Color32::WHITE));
    tui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let cc_pop_id = ui.scope_id().with("yt-short-cc-pop");
        let _ = cc_menu_button(app, ui, cc_pop_id);
        let vol = app.audio.volume();
        let vol_glyph = if vol == 0.0 { icon::VOLUME_X } else { icon::VOLUME_2 };
        if ov_icon_btn(ui, "short-mute", vol_glyph, 16.0, crate::tr!("yt-mute-shortcut"), false) {
            super::mini::toggle_mute(app, ui);
        }
    });

    // Bottom metadata inside stage
    let ch_name = wd
        .as_ref()
        .and_then(|d| d.video.as_ref())
        .map(|v| v.channel.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| cur.channel.as_str());
    let ch_id = wd
        .as_ref()
        .and_then(|d| d.video.as_ref())
        .and_then(|v| v.channel_id.clone())
        .or_else(|| cur.channel_id.clone());
    let title_str = wd
        .as_ref()
        .and_then(|d| d.video.as_ref())
        .map(|v| v.title.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&cur.title);

    let meta_r = Rect::from_min_max(pos2(stage_rect.left() + 14.0, stage_rect.bottom() - 86.0), pos2(stage_rect.right() - 14.0, stage_rect.bottom() - 16.0));
    let mut mui = ui.new_child(egui::UiBuilder::new().max_rect(meta_r).layout(egui::Layout::top_down(egui::Align::Min)));
    mui.spacing_mut().item_spacing.y = 3.0;
    if !ch_name.is_empty() {
        let label = format!("@{ch_name}");
        if let Some(cid) = ch_id {
            if mui.link(RichText::new(label).font(theme::bold(13.5)).color(Color32::WHITE)).clicked() {
                app.actions.push(Action::Go(Page::YtChannel(cid)));
            }
        } else {
            mui.label(RichText::new(label).font(theme::bold(13.5)).color(Color32::WHITE));
        }
    }
    mui.add(egui::Label::new(RichText::new(title_str).font(theme::semibold(13.0)).color(Color32::WHITE)).wrap());
    if let Some(views) = &cur.views {
        mui.label(RichText::new(views).font(theme::regular(11.5)).color(Color32::from_rgba_unmultiplied(230, 230, 235, 210)));
    }

    // Thin interactive progress line at bottom of stage
    let pos_secs = app.current_at().as_secs_f32();
    let total_secs = app.audio.status.duration().map(|d| d.as_secs_f32()).or_else(|| track.duration.map(|d| d as f32)).unwrap_or(0.0);
    let prog_hit = Rect::from_min_max(pos2(stage_rect.left() + 10.0, stage_rect.bottom() - 12.0), pos2(stage_rect.right() - 10.0, stage_rect.bottom() - 1.0));
    let prog_resp = ui.interact(prog_hit, ui.scope_id().with("yt-short-seek"), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let line_r = Rect::from_center_size(prog_hit.center(), vec2(prog_hit.width(), if prog_resp.hovered() { 4.5 } else { 3.0 }));
    ui.painter().rect_filled(line_r, CornerRadius::same(2), Color32::from_rgba_unmultiplied(255, 255, 255, 70));
    let frac = if total_secs > 0.0 { (pos_secs / total_secs).clamp(0.0, 1.0) } else { 0.0 };
    ui.painter().rect_filled(Rect::from_min_max(line_r.min, pos2(line_r.left() + line_r.width() * frac, line_r.bottom())), CornerRadius::same(2), theme::RED);
    if (prog_resp.clicked() || prog_resp.dragged()) && total_secs > 0.0 {
        if let Some(p) = prog_resp.interact_pointer_pos() {
            let t = ((p.x - line_r.left()) / line_r.width().max(1.0)).clamp(0.0, 1.0);
            app.seek_to(Duration::from_secs_f32(t * total_secs));
        }
    }

    // Right-side Shorts action column
    let act_x = stage_rect.right() + 34.0;
    let liked = app.ratings.is_liked(&track.id, &app.liked);
    let disliked = app.ratings.get(&track.id) == Some(SongRating::Dislike);
    let like_label = wd.as_ref().and_then(|d| d.likes.as_deref()).filter(|s| !s.is_empty()).unwrap_or(crate::tr!("ui-like"));

    let short_btn = |ui: &Ui, y: f32, tag: &str, glyph: char, lbl: &str, active: bool| -> bool {
        let c = pos2(act_x, y);
        let r = Rect::from_center_size(c, Vec2::splat(42.0));
        let resp = ui.interact(r, ui.scope_id().with(("ys-act", tag)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let bg = if active {
            theme::RED
        } else if resp.hovered() {
            theme::glass(0.22)
        } else {
            theme::glass(0.12)
        };
        ui.painter().circle_filled(c, 20.0, bg);
        widgets::icon_at(ui, c, glyph, 19.0, Color32::WHITE);
        ui.painter().text(pos2(c.x, c.y + 26.0), Align2::CENTER_TOP, lbl, theme::regular(11.0), theme::text_dim());
        resp.clicked()
    };

    let base_y = stage_rect.bottom() - 340.0;
    if short_btn(ui, base_y, "like", icon::HEART, like_label, liked) {
        app.actions.push(Action::Like(track.clone(), !liked));
    }
    if short_btn(ui, base_y + 66.0, "dislike", icon::THUMBS_DOWN, crate::tr!("yt-dislike"), disliked) {
        app.actions.push(if disliked { Action::RemoveDislike(track.id.clone()) } else { Action::Dislike(track.clone()) });
    }
    if short_btn(ui, base_y + 132.0, "comments", icon::LIST_MUSIC, crate::tr!("yt-comments"), app.yt_state.shorts_comments_open) {
        app.yt_state.shorts_comments_open = !app.yt_state.shorts_comments_open;
    }
    if short_btn(ui, base_y + 198.0, "share", icon::COPY, crate::tr!("ui-share"), false) {
        ui.ctx().copy_text(format!("https://www.youtube.com/shorts/{}", cur.id));
        app.toast(crate::tr!("yt-shorts-copied"));
    }
    if short_btn(ui, base_y + 264.0, "pip", icon::PICTURE_IN_PICTURE, "PiP", app.pip_popup_open) {
        app.pip_popup_open = !app.pip_popup_open;
    }
    if short_btn(ui, base_y + 330.0, "watch", icon::EXPAND, crate::tr!("yt-shorts-full-watch"), false) {
        app.actions.push(Action::Go(Page::YtWatch(cur.id.clone())));
    }

    // Far-right Up / Down navigation buttons
    let nav_x = act_x + 56.0;
    let up_c = pos2(nav_x, avail.center().y - 30.0);
    let dn_c = pos2(nav_x, avail.center().y + 30.0);
    for (center, tag, glyph, tip, enabled, delta) in [
        (up_c, "up", icon::CHEVRON_UP, crate::tr!("yt-shorts-prev"), idx > 0, -1_isize),
        (dn_c, "dn", icon::CHEVRON_DOWN, crate::tr!("yt-shorts-next"), idx + 1 < total, 1_isize),
    ] {
        let r = Rect::from_center_size(center, Vec2::splat(42.0));
        let resp = ui
            .interact(r, ui.scope_id().with(("ys-nav", tag)), Sense::click())
            .on_hover_cursor(if enabled { egui::CursorIcon::PointingHand } else { egui::CursorIcon::Default })
            .on_hover_text(tip);
        let fill = if !enabled {
            theme::glass(0.04)
        } else if resp.hovered() {
            theme::glass(0.24)
        } else {
            theme::glass(0.12)
        };
        let ink = if enabled { Color32::WHITE } else { theme::text_faint() };
        ui.painter().circle_filled(center, 20.0, fill);
        widgets::icon_at(ui, center, glyph, 20.0, ink);
        if enabled && resp.clicked() {
            step_delta = delta;
        }
    }

    // Optional right-hand Comments drawer
    if app.yt_state.shorts_comments_open && comments_r.is_positive() {
        let mut cui = ui.new_child(egui::UiBuilder::new().max_rect(comments_r));
        egui::Frame::new()
            .fill(theme::glass(0.06))
            .stroke(egui::Stroke::new(1.0, theme::glass(0.10)))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(egui::Margin::same(12))
            .show(&mut cui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(crate::tr!("yt-comments")).font(theme::semibold(16.0)).color(theme::text()));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ov_icon_btn_dark(ui, icon::X, crate::tr!("ui-close"), false) {
                            app.yt_state.shorts_comments_open = false;
                        }
                    });
                });
                ui.add_space(6.0);
                egui::ScrollArea::vertical().id_salt("yt-short-comments-scroll").show(ui, |ui| {
                    super::comments::panel(app, ui);
                });
            });
    }

    if step_delta != 0 {
        shorts_step(app, step_delta);
    }
}

fn video_grid(app: &mut App, ui: &mut Ui, videos: &[YtVideo]) {
    let avail = ui.available_width().max(240.0);
    let cols = ((avail + 16.0) / 276.0).floor().clamp(1.0, 5.0) as usize;
    let gap = 16.0;
    let card_w = ((avail - gap * (cols as f32 - 1.0)) / cols as f32).max(180.0);
    let thumb_h = card_w * 9.0 / 16.0;
    let card_h = thumb_h + 76.0;

    for chunk in videos.chunks(cols) {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for v in chunk {
                let (rect, resp) = ui.allocate_exact_size(vec2(card_w, card_h), Sense::click());
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                let hov = ui.rect_contains_pointer(rect);
                let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), hov, 0.14);
                if h > 0.0 {
                    ui.painter().rect_filled(rect.expand(4.0), CornerRadius::same(12), theme::glass(0.06 * h));
                }

                let thumb_r = Rect::from_min_size(rect.min, vec2(card_w, thumb_h));
                let fallback_url = format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", v.id);
                paint_thumb_cover(ui, thumb_r, &yt_video_thumb(v), &fallback_url, 10.0);
                let progress = (!v.is_live).then(|| app.yt_state.watch_progress.effective_ratio(&v.id, v.watched_ratio)).flatten();
                if let Some(ratio) = progress {
                    paint_watch_progress_bar(ui, thumb_r, ratio, 10.0);
                }
                if let Some(dur) = &v.duration {
                    paint_duration_badge(ui, thumb_r, dur, v.is_live, progress.is_some());
                }
                if h > 0.05 {
                    ui.painter().circle_filled(thumb_r.center(), 20.0, theme::shade(0.65 * h));
                    widgets::icon_at(ui, thumb_r.center(), icon::PLAY, 19.0, Color32::from_rgba_unmultiplied(255, 255, 255, (240.0 * h) as u8));
                }
                let mut quick_clicked = false;
                if hov {
                    quick_clicked |= paint_thumb_quick_actions(app, ui, thumb_r, v);
                }

                widgets::text_at_elided(ui, pos2(rect.left() + 2.0, thumb_r.bottom() + 8.0), &v.title, theme::semibold(13.5), theme::text(), card_w - 4.0);
                if !v.channel.is_empty() {
                    let ch_r = widgets::text_at_elided(ui, pos2(rect.left() + 2.0, thumb_r.bottom() + 30.0), &v.channel, theme::regular(12.0), theme::text_dim(), card_w - 4.0).0;
                    if let Some(cid) = &v.channel_id {
                        let ch_click = ui.interact(ch_r, resp.id.with("ch"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                        if ch_click.clicked() {
                            app.actions.push(Action::Go(Page::YtChannel(cid.clone())));
                            return;
                        }
                    }
                }
                let meta = join_meta(v);
                if !meta.is_empty() {
                    widgets::text_at_elided(ui, pos2(rect.left() + 2.0, thumb_r.bottom() + 49.0), &meta, theme::regular(11.5), theme::text_faint(), card_w - 4.0);
                }

                video_context_menu(app, ui, &resp, v);

                if !quick_clicked && resp.clicked() {
                    play_yt_video(app, v.clone());
                    return;
                }
            }
        });
        ui.add_space(10.0);
    }
}

fn channel_row(app: &mut App, ui: &mut Ui, ch: &YtChannelItem) {
    let w = ui.available_width().max(240.0);
    let (r, resp) = ui.allocate_exact_size(vec2(w, 64.0), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.hovered() {
        ui.painter().rect_filled(r, CornerRadius::same(10), theme::glass(0.07));
    }
    let av = Rect::from_min_size(r.min + vec2(8.0, 8.0), Vec2::splat(48.0));
    paint_thumb_16_9(ui, av, ch.thumb.as_deref().unwrap_or(""), 24.0);
    widgets::text_at_elided(ui, pos2(av.right() + 14.0, r.top() + 12.0), &ch.name, theme::semibold(15.0), theme::text(), (w - 90.0).max(60.0));
    let sub = [ch.subs.as_deref(), ch.handle.as_deref()].into_iter().flatten().collect::<Vec<_>>().join(" • ");
    if !sub.is_empty() {
        widgets::text_at_elided(ui, pos2(av.right() + 14.0, r.top() + 34.0), &sub, theme::regular(12.5), theme::text_dim(), (w - 90.0).max(60.0));
    }
    if resp.clicked() {
        app.actions.push(Action::Go(Page::YtChannel(ch.id.clone())));
    }
}

fn playlist_grid(app: &mut App, ui: &mut Ui, playlists: &[YtPlaylistItem]) {
    let avail = ui.available_width().max(240.0);
    let cols = ((avail + 16.0) / 260.0).floor().clamp(1.0, 5.0) as usize;
    let gap = 16.0;
    let card_w = ((avail - gap * (cols as f32 - 1.0)) / cols as f32).max(170.0);
    let thumb_h = card_w * 9.0 / 16.0;

    for chunk in playlists.chunks(cols) {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for pl in chunk {
                let (rect, resp) = ui.allocate_exact_size(vec2(card_w, thumb_h + 56.0), Sense::click());
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                if resp.hovered() {
                    ui.painter().rect_filled(rect.expand(4.0), CornerRadius::same(12), theme::glass(0.06));
                }
                let thumb_r = Rect::from_min_size(rect.min, vec2(card_w, thumb_h));
                paint_thumb_16_9(ui, thumb_r, pl.thumb.as_deref().unwrap_or(""), 10.0);
                if let Some(cnt) = &pl.count {
                    paint_duration_badge(ui, thumb_r, cnt, false, false);
                }
                widgets::text_at_elided(ui, pos2(rect.left() + 2.0, thumb_r.bottom() + 8.0), &pl.title, theme::semibold(13.5), theme::text(), card_w - 4.0);
                if let Some(ch) = &pl.channel {
                    widgets::text_at_elided(ui, pos2(rect.left() + 2.0, thumb_r.bottom() + 30.0), ch, theme::regular(12.0), theme::text_dim(), card_w - 4.0);
                }
                if resp.clicked() {
                    app.actions.push(Action::Open(Target::Playlist(pl.id.clone())));
                }
            }
        });
        ui.add_space(10.0);
    }
}

/// YouTube-style red watch progress bar flush along the bottom of a video thumbnail.
fn paint_watch_progress_bar(ui: &Ui, thumb: Rect, ratio: f32, radius: f32) {
    if !ratio.is_finite() || ratio <= 0.0 || thumb.width() <= 0.0 {
        return;
    }
    let ratio = ratio.clamp(0.0, 1.0);
    let bar_h = if thumb.height() < 60.0 { 3.0 } else { 4.0 };
    let track = Rect::from_min_max(pos2(thumb.left(), thumb.bottom() - bar_h), thumb.max);
    let fill_w = (thumb.width() * ratio).max(4.0).min(thumb.width());
    let fill = Rect::from_min_max(track.min, pos2(track.left() + fill_w, track.bottom()));
    let sw = radius.clamp(0.0, 4.0) as u8;
    let se = if fill_w >= thumb.width() - 0.5 { sw } else { 0 };
    ui.painter().rect_filled(
        track,
        CornerRadius { nw: 0, ne: 0, sw, se: sw },
        Color32::from_rgba_unmultiplied(20, 20, 24, 185),
    );
    ui.painter().rect_filled(
        fill,
        CornerRadius { nw: 0, ne: 0, sw, se },
        Color32::from_rgb(255, 0, 51),
    );
}

fn paint_duration_badge(ui: &Ui, thumb: Rect, label: &str, is_live: bool, has_progress: bool) {
    let g = ui.painter().layout_no_wrap(label.to_owned(), theme::semibold(11.0), Color32::WHITE);
    let pad = vec2(6.0, 3.0);
    let size = g.size() + pad * 2.0;
    let bottom_pad = if has_progress { 8.0 } else { 6.0 };
    let badge = Rect::from_min_size(pos2(thumb.right() - size.x - 6.0, thumb.bottom() - size.y - bottom_pad), size);
    let bg = if is_live { Color32::from_rgb(215, 30, 50) } else { Color32::from_rgba_unmultiplied(10, 10, 14, 210) };
    ui.painter().rect_filled(badge, CornerRadius::same(4), bg);
    ui.painter().galley(badge.min + pad, g, Color32::WHITE);
}

fn join_meta(v: &YtVideo) -> String {
    [v.views.as_deref(), v.published.as_deref()].into_iter().flatten().collect::<Vec<_>>().join(" • ")
}

fn sign_in_prompt(app: &mut App, ui: &mut Ui, msg: &str) {
    widgets::note(ui, msg, theme::regular(14.0), theme::text_dim());
    ui.add_space(10.0);
    if widgets::pill(ui, crate::tr!("nav-sign-in"), Some(icon::CIRCLE_USER), true).clicked() {
        app.start_sign_in(ui.ctx());
    }
}

fn loading_note(ui: &mut Ui, msg: &str) {
    ui.add_space(20.0);
    ui.horizontal(|ui| {
        ui.spinner();
        ui.add_space(8.0);
        ui.label(RichText::new(msg).font(theme::regular(14.0)).color(theme::text_dim()));
    });
}

fn error_box(ui: &mut Ui, err: &str) {
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(180, 40, 50, 45))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.label(RichText::new(err).font(theme::regular(13.0)).color(Color32::from_rgb(255, 160, 165)));
        });
    ui.add_space(8.0);
}

fn ov_icon_btn(ui: &mut Ui, _id: &str, glyph: char, size: f32, tip: &str, active: bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip);
    if resp.hovered() || active {
        let fill = if active { Color32::from_rgba_unmultiplied(255, 48, 72, 160) } else { Color32::from_rgba_unmultiplied(255, 255, 255, 36) };
        ui.painter().circle_filled(r.center(), 13.5, fill);
    }
    widgets::icon_at(ui, r.center(), glyph, size, Color32::WHITE);
    resp.clicked()
}

fn ov_icon_btn_dark(ui: &mut Ui, glyph: char, tip: &str, active: bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip);
    if resp.hovered() || active {
        let fill = if active { Color32::from_rgba_unmultiplied(255, 48, 72, 170) } else { theme::glass(0.14) };
        ui.painter().circle_filled(r.center(), 12.5, fill);
    }
    let ink = if active { Color32::WHITE } else { theme::text_dim() };
    widgets::icon_at(ui, r.center(), glyph, 14.0, ink);
    resp.clicked()
}

/// Real YouTube-style floating bottom-right corner Miniplayer (replaces bottom bar on YouTube pages).
pub(super) fn floating_miniplayer(app: &mut App, ctx: &egui::Context, _now: f64) {
    let Some(track) = app.current().cloned() else { return };

    let pos_secs = app.current_at().as_secs_f32();
    let total_secs = app.audio.status.duration().map(|d| d.as_secs_f32()).or_else(|| track.duration.map(|d| d as f32)).unwrap_or(0.0);

    let screen = ctx.content_rect();
    let card_w = 336.0;
    let q = theme::anim_bool(ctx, "queue-drawer", app.queue_open && !app.np_open, 0.25).min(1.0);
    let queue_offset = if q > 0.01 {
        if let Some(r) = app.queue_float {
            (screen.right() - r.left()).max(0.0)
        } else {
            let side_w = if super::shell::is_rail(app) { super::shell::rail_w(app) } else { super::shell::sidebar_w(app, ctx) };
            let room = (screen.width() - side_w - super::shell::QUEUE_PAGE_MIN).max(super::shell::QUEUE_W.0);
            super::shell::queue_w(app, room) * q
        }
    } else {
        0.0
    };
    let max_shift = (screen.width() - card_w - 36.0).max(0.0);
    let right_offset = 18.0 + queue_offset.min(max_shift);

    egui::Area::new(egui::Id::unique("yt-floating-miniplayer"))
        .order(egui::Order::Middle)
        .anchor(egui::Align2::RIGHT_BOTTOM, vec2(-right_offset, -18.0))
        .show(ctx, |ui| {
            let stage_h = 189.0;
            egui::Frame::new()
                .fill(Color32::from_rgb(20, 20, 24))
                .stroke(egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 28)))
                .corner_radius(CornerRadius::same(12))
                .shadow(egui::Shadow {
                    offset: [0, 8],
                    blur: 24,
                    spread: 2,
                    color: Color32::from_rgba_unmultiplied(0, 0, 0, 140),
                })
                .show(ui, |ui| {
                    ui.set_width(card_w);
                    ui.set_max_width(card_w);
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                    let (stage_rect, _) = ui.allocate_exact_size(vec2(card_w, stage_h), Sense::hover());
                    ui.painter().rect_filled(
                        stage_rect,
                        CornerRadius { nw: 12, ne: 12, sw: 0, se: 0 },
                        Color32::BLACK,
                    );

                    if app.pip_popup_open {
                        let fallback_url = format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", track.id);
                        paint_thumb_16_9(ui, stage_rect, &fallback_url, 0.0);
                        ui.painter().rect_filled(stage_rect, CornerRadius { nw: 12, ne: 12, sw: 0, se: 0 }, theme::shade(0.58));
                        ui.painter().text(
                            stage_rect.center(),
                            Align2::CENTER_CENTER,
                            crate::tr!("yt-pip-mini"),
                            theme::semibold(13.5),
                            Color32::WHITE,
                        );
                    } else if app.yt_state.audio_only {
                        let fallback_url = format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", track.id);
                        paint_thumb_16_9(ui, stage_rect, &fallback_url, 0.0);
                        ui.painter().rect_filled(stage_rect, CornerRadius { nw: 12, ne: 12, sw: 0, se: 0 }, theme::shade(0.52));
                        ui.painter().text(
                            stage_rect.center(),
                            Align2::CENTER_CENTER,
                            crate::tr!("yt-audio-only-mode"),
                            theme::semibold(13.5),
                            Color32::WHITE,
                        );
                    } else if let Some(tex) = nowplaying::video_frame(app, ctx, &track) {
                        let tw = tex.size()[0].max(1) as f32;
                        let th = tex.size()[1].max(1) as f32;
                        let scale = (stage_rect.width() / tw).min(stage_rect.height() / th);
                        let fit = vec2(tw * scale, th * scale);
                        let pic = Rect::from_center_size(stage_rect.center(), fit);
                        egui::Image::from_texture((tex.id(), fit))
                            .corner_radius(CornerRadius { nw: 12, ne: 12, sw: 0, se: 0 })
                            .paint_at(ui, pic);
                    } else {
                        let fallback_url = format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", track.id);
                        paint_thumb_16_9(ui, stage_rect, &fallback_url, 0.0);
                        ui.painter().rect_filled(stage_rect, CornerRadius { nw: 12, ne: 12, sw: 0, se: 0 }, theme::shade(0.35));
                    }

                    // Red progress bar along the bottom edge of the miniplayer video stage
                    let bar_r = Rect::from_min_max(pos2(stage_rect.left(), stage_rect.bottom() - 4.0), stage_rect.max);
                    ui.painter().rect_filled(bar_r, 0.0, Color32::from_rgba_unmultiplied(255, 255, 255, 55));
                    let frac = if total_secs > 0.0 { (pos_secs / total_secs).clamp(0.0, 1.0) } else { 0.0 };
                    ui.painter().rect_filled(
                        Rect::from_min_max(bar_r.min, pos2(bar_r.left() + bar_r.width() * frac, bar_r.bottom())),
                        0.0,
                        theme::RED,
                    );
                    let seek_hit = Rect::from_min_max(pos2(stage_rect.left(), stage_rect.bottom() - 10.0), stage_rect.max);
                    let sr = ui.interact(seek_hit, ui.scope_id().with("yt-float-seek"), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::PointingHand);
                    if (sr.clicked() || sr.dragged()) && total_secs > 0.0 {
                        if let Some(p) = sr.interact_pointer_pos() {
                            let t = ((p.x - bar_r.left()) / bar_r.width().max(1.0)).clamp(0.0, 1.0);
                            app.seek_to(Duration::from_secs_f32(t * total_secs));
                        }
                    }

                    // Hover controls overlay over stage
                    let hovered = ui.rect_contains_pointer(stage_rect);
                    let top_r = Rect::from_min_max(stage_rect.min, pos2(stage_rect.right(), stage_rect.top() + 36.0));
                    let click_stage = Rect::from_min_max(pos2(stage_rect.left(), top_r.bottom()), pos2(stage_rect.right(), seek_hit.top()));
                    let stage_resp = ui
                        .interact(click_stage, ui.scope_id().with("yt-float-stage"), Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(crate::tr!("yt-return-to-video"));
                    if stage_resp.clicked() {
                        app.actions.push(Action::Go(Page::YtWatch(track.id.clone())));
                    }

                    if hovered || !app.playing() {
                        let expand_r = Rect::from_center_size(pos2(stage_rect.left() + 20.0, stage_rect.top() + 18.0), Vec2::splat(26.0));
                        let er = ui.interact(expand_r, ui.scope_id().with("yt-float-expand"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(crate::tr!("yt-expand-video"));
                        ui.painter().circle_filled(expand_r.center(), 13.0, Color32::from_rgba_unmultiplied(0, 0, 0, 170));
                        widgets::icon_at(ui, expand_r.center(), icon::MAXIMIZE_2, 13.5, Color32::WHITE);
                        if er.clicked() {
                            app.actions.push(Action::Go(Page::YtWatch(track.id.clone())));
                        }

                        let close_r = Rect::from_center_size(pos2(stage_rect.right() - 20.0, stage_rect.top() + 18.0), Vec2::splat(26.0));
                        let cr = ui.interact(close_r, ui.scope_id().with("yt-float-close"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(crate::tr!("ui-close"));
                        ui.painter().circle_filled(close_r.center(), 13.0, Color32::from_rgba_unmultiplied(0, 0, 0, 170));
                        widgets::icon_at(ui, close_r.center(), icon::X, 14.0, Color32::WHITE);
                        if cr.clicked() {
                            app.stop_playback();
                            return;
                        }
                    }

                    // Compact bottom footer: title + artist + Play/Next/Queue/PiP
                    let foot_r = ui.allocate_exact_size(vec2(card_w, 52.0), Sense::hover()).0;
                    let pad_r = foot_r.shrink2(vec2(10.0, 6.0));
                    let controls_w = 136.0;
                    let text_w = (pad_r.width() - controls_w).max(60.0);
                    let title_r = Rect::from_min_size(pad_r.min, vec2(text_w, pad_r.height()));
                    let tr = ui.interact(title_r, ui.scope_id().with("yt-float-title"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(crate::tr!("yt-return-to-video"));
                    widgets::text_at_elided(ui, pos2(pad_r.left(), pad_r.top() + 1.0), &track.title, theme::semibold(12.5), Color32::WHITE, text_w - 6.0);
                    widgets::text_at_elided(ui, pos2(pad_r.left(), pad_r.top() + 21.0), &track.artist_line(), theme::regular(11.0), Color32::from_gray(175), text_w - 6.0);
                    if tr.clicked() {
                        app.actions.push(Action::Go(Page::YtWatch(track.id.clone())));
                    }

                    let btn_row = Rect::from_min_max(pos2(title_r.right(), pad_r.top()), pad_r.max);
                    let mut bui = ui.new_child(egui::UiBuilder::new().max_rect(btn_row).layout(egui::Layout::right_to_left(egui::Align::Center)));
                    bui.spacing_mut().item_spacing.x = 4.0;
                    if ov_icon_btn_dark(&mut bui, icon::PICTURE_IN_PICTURE, if app.pip_popup_open { crate::tr!("yt-close-pip") } else { crate::tr!("yt-popout-pip") }, app.pip_popup_open) {
                        app.pip_popup_open = !app.pip_popup_open;
                    }
                    if ov_icon_btn_dark(&mut bui, icon::LIST_MUSIC, crate::tr!("ui-queue"), app.queue_open) {
                        app.toggle_queue();
                    }
                    if ov_icon_btn_dark(&mut bui, icon::SKIP_FORWARD, crate::tr!("yt-next-video"), false) {
                        app.next();
                    }
                    let play_glyph = if app.playing() || app.buffering { icon::PAUSE } else { icon::PLAY };
                    if ov_icon_btn_dark(&mut bui, play_glyph, crate::tr!("yt-play-pause"), true) {
                        app.toggle();
                    }
                });
        });
}

#[cfg(test)]
mod tests {
    use super::{WATCH_PROGRESS_KEPT, WatchProgress, YtState};
    use std::collections::HashMap;

    #[derive(Default)]
    struct MemStorage(HashMap<String, String>);

    impl eframe::Storage for MemStorage {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.to_owned(), value);
        }
        fn remove_string(&mut self, key: &str) {
            self.0.remove(key);
        }
        fn flush(&mut self) {}
    }

    #[test]
    fn watch_progress_records_updates_completes_and_caps() {
        let mut wp = WatchProgress::default();
        assert_eq!(wp.ratio("vid1"), None);

        // Under 1 second is ignored so opening a video doesn't clobber existing progress.
        wp.note("vid1", 0.5, 100.0);
        assert_eq!(wp.ratio("vid1"), None);

        wp.note("vid1", 35.0, 100.0);
        assert!((wp.ratio("vid1").unwrap() - 0.35).abs() < 1e-5);

        // Re-opening at 0.4s keeps previously saved 35%.
        wp.note("vid1", 0.4, 100.0);
        assert!((wp.ratio("vid1").unwrap() - 0.35).abs() < 1e-5);

        // Near-end snaps to 100%.
        wp.note("vid1", 98.5, 100.0);
        assert_eq!(wp.ratio("vid1"), Some(1.0));

        // Explicit completion sets 100%.
        wp.mark_completed("vid2");
        assert_eq!(wp.ratio("vid2"), Some(1.0));

        // Local progress overrides remote, and falls back to remote when absent.
        assert_eq!(wp.effective_ratio("vid1", Some(0.2)), Some(1.0));
        assert!((wp.effective_ratio("remote_only", Some(0.42)).unwrap() - 0.42).abs() < 1e-5);
        assert_eq!(wp.effective_ratio("unwatched", None), None);

        // Oldest entries are evicted past WATCH_PROGRESS_KEPT.
        for i in 0..=WATCH_PROGRESS_KEPT {
            wp.note(&format!("v{i}"), 10.0, 100.0);
        }
        assert_eq!(wp.ratio("vid1"), None);
        assert_eq!(wp.ratio("v0"), None);
        assert!(wp.ratio("v1").is_some());
        assert!(wp.ratio(&format!("v{WATCH_PROGRESS_KEPT}")).is_some());
    }

    #[test]
    fn watch_progress_persists_across_restart() {
        let mut state = YtState::default();
        state.watch_progress.note("dQw4w9WgXcQ", 90.0, 212.0);
        state.watch_progress.mark_completed("9bZkp7q19f0");

        let mut storage = MemStorage::default();
        state.save(&mut storage);

        let reloaded = YtState::load(&|k| storage.0.get(k).cloned());
        let r1 = reloaded.watch_progress.ratio("dQw4w9WgXcQ").expect("saved partial progress");
        assert!((r1 - (90.0 / 212.0)).abs() < 1e-4);
        assert_eq!(reloaded.watch_progress.ratio("9bZkp7q19f0"), Some(1.0));
    }

    #[test]
    fn speed_label_and_auto_speed_pacing() {
        assert_eq!(super::format_speed_label(1.0), "1x");
        assert_eq!(super::format_speed_label(1.05), "1.05x");
        assert_eq!(super::format_speed_label(1.50), "1.5x");
        assert_eq!(super::format_speed_label(3.0), "3x");

        // Long silence gap speeds up playback above base.
        let fast_gap = super::compute_auto_speed(
            1.0,
            1000,
            &[crate::ytweb::YtCaptionCue { start_ms: 8000, end_ms: 10000, text: "Hello".into() }],
            0.01,
            1.0,
        );
        assert!(fast_gap > 1.0, "expected speed-up on silence gap, got {fast_gap}");

        // Dense speech stays at base speed.
        let dense = crate::ytweb::YtCaptionCue {
            start_ms: 0,
            end_ms: 5000,
            text: "This is a very dense and rapid technical explanation with lots of words per second right now".into(),
        };
        let at_base = super::compute_auto_speed(1.0, 2000, &[dense], 0.3, 1.0);
        assert_eq!(at_base, 1.0);

        let ts = super::extract_timestamps("Intro at (01:23), demo [1:02:05] and wrap 05:10.");
        assert_eq!(ts, vec![("01:23".into(), 83), ("1:02:05".into(), 3725), ("05:10".into(), 310)]);
    }
}
