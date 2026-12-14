//! Native YouTube (`AppMode::YouTube`) pages, startup mode picker, and floating
//! Pop-Out Picture-in-Picture viewport (`pip_popup`).

use egui::{Align2, Color32, CornerRadius, Rect, RichText, Sense, Ui, Vec2, ViewportBuilder, ViewportCommand, ViewportId, pos2, vec2};

use super::{Action, App, AppMode, Page, fmt_time, nowplaying, widgets};
use crate::backend::Req;
use crate::model::Target;
use crate::theme::{self, icon};
use crate::ytweb::{YtChannelItem, YtChannelPage, YtFeedPage, YtLibKind, YtPlaylistItem, YtSearchFilter, YtSearchPage, YtVideo, YtWatchData};

#[derive(Default)]
pub struct YtState {
    pub home: Option<YtFeedPage>,
    pub home_loading: bool,
    pub home_error: Option<String>,

    pub subscriptions: Option<YtFeedPage>,
    pub subs_loading: bool,
    pub subs_error: Option<String>,

    pub lib_history: Option<YtFeedPage>,
    pub lib_watch_later: Option<YtFeedPage>,
    pub lib_liked: Option<YtFeedPage>,
    pub lib_playlists: Option<Vec<YtPlaylistItem>>,
    pub lib_loading: bool,
    pub lib_error: Option<String>,

    pub search_query: String,
    pub search_filter: YtSearchFilter,
    pub search_results: Option<YtSearchPage>,
    pub search_loading: bool,
    pub search_error: Option<String>,

    pub channel_id: String,
    pub channel: Option<YtChannelPage>,
    pub channel_loading: bool,
    pub channel_error: Option<String>,

    pub watch_id: String,
    pub watch: Option<YtWatchData>,
    pub watch_loading: bool,
    pub watch_error: Option<String>,
    pub desc_expanded: bool,
    pub watch_comments_open: bool,

    /// User explicitly toggled audio-only during YouTube playback.
    pub audio_only: bool,
}

impl YtState {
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

/// Start playing a YouTube video in native Watch view with Video ON.
pub(super) fn play_yt_video(app: &mut App, video: YtVideo, queue_tail: &[YtVideo]) {
    let vid = video.id.clone();
    let mut tracks = Vec::with_capacity(1 + queue_tail.len());
    tracks.push(video.into_track());
    for other in queue_tail {
        if other.id != vid {
            tracks.push(other.into_track());
        }
    }
    app.yt_state.audio_only = false;
    app.yt_state.desc_expanded = false;
    app.np_open = false;
    app.picked = true;
    app.play_list(tracks, 0);
    app.go(Page::YtWatch(vid));
}

fn yt_video_thumb(v: &YtVideo) -> String {
    if !v.id.is_empty() {
        // Pick an explicit 16:9 candidate if present, otherwise i.ytimg mqdefault (true 16:9 without 4:3 black bars).
        if let Some(t) = v.thumbs.iter().find(|t| t.width > 0 && t.height > 0 && (t.width as f32 / t.height as f32) > 1.65) {
            return t.url.clone();
        }
        return format!("https://i.ytimg.com/vi/{}/mqdefault.jpg", v.id);
    }
    v.thumbs.last().map(|t| t.url.clone()).unwrap_or_default()
}

fn paint_thumb_16_9(ui: &Ui, rect: Rect, url: &str, radius: f32) {
    let r = radius.clamp(0.0, 20.0);
    ui.painter().rect_filled(rect, CornerRadius::same(r as u8), theme::glass(0.08));
    if !url.is_empty() {
        egui::Image::new(url)
            .corner_radius(CornerRadius::same(r as u8))
            .paint_at(ui, rect);
    }
}

// ------------------------------------------------------------------ Startup Picker

/// Full-window mode chooser shown on every launch (no saved preference).
pub(super) fn startup_picker(app: &mut App, ctx: &egui::Context) {
    if !app.startup_picker_open {
        return;
    }
    let screen = ctx.content_rect();
    egui::Area::new(egui::Id::unique("startup-mode-picker"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (bg_r, _) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(bg_r, 0.0, Color32::from_rgba_unmultiplied(10, 11, 16, 232));

            let modal_w = (screen.width() - 48.0).clamp(320.0, 680.0);
            let modal_h = 370.0_f32.min((screen.height() - 48.0).max(260.0));
            let modal_r = Rect::from_center_size(screen.center(), vec2(modal_w, modal_h));
            ui.painter().rect_filled(modal_r, CornerRadius::same(22), Color32::from_rgb(20, 22, 30));
            ui.painter().rect_stroke(modal_r, CornerRadius::same(22), egui::Stroke::new(1.0, theme::glass(0.14)), egui::StrokeKind::Inside);

            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(modal_r.shrink(28.0)));
            let ui = &mut child;
            ui.vertical_centered(|ui| {
                ui.add_space(4.0);
                ui.label(RichText::new("Hangi modda başlamak istersin?").font(theme::bold(24.0)).color(Color32::WHITE));
                ui.add_space(6.0);
                ui.label(RichText::new("İstediğin zaman sol menüden kapatmadan modlar arasında geçiş yapabilirsin.").font(theme::regular(13.5)).color(theme::text_dim()));
                ui.add_space(24.0);
            });

            let gap = 18.0;
            let card_w = ((ui.available_width() - gap) / 2.0).max(130.0);
            let card_h = (ui.available_height() - 10.0).clamp(160.0, 215.0);

            let mut pick: Option<AppMode> = None;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                if mode_card(
                    ui,
                    vec2(card_w, card_h),
                    icon::MUSIC,
                    Color32::from_rgb(255, 55, 95),
                    "YouTube Music",
                    "Şarkı sözleri, ErlikLyrics SMTC,\nDiscord Listening & ses odaklı",
                ) {
                    pick = Some(AppMode::Music);
                }
                if mode_card(
                    ui,
                    vec2(card_w, card_h),
                    icon::PLAY,
                    Color32::from_rgb(255, 42, 42),
                    "YouTube",
                    "Ana sayfa, abonelikler, arama,\nvideo izleme, Pop-Out PiP & Watching",
                ) {
                    pick = Some(AppMode::YouTube);
                }
            });

            if let Some(mode) = pick {
                app.startup_picker_open = false;
                app.switch_mode(mode);
            }
        });
}

fn mode_card(ui: &mut Ui, size: Vec2, glyph: char, badge_color: Color32, title: &str, subtitle: &str) -> bool {
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.14);
    let fill = Color32::from_rgb(28 + (12.0 * h) as u8, 30 + (12.0 * h) as u8, 40 + (16.0 * h) as u8);
    let border = if h > 0.05 { theme::lerp_color(theme::glass(0.12), badge_color, 0.7 * h) } else { theme::glass(0.12) };
    ui.painter().rect_filled(r, CornerRadius::same(16), fill);
    ui.painter().rect_stroke(r, CornerRadius::same(16), egui::Stroke::new(1.5, border), egui::StrokeKind::Inside);

    let circle_c = pos2(r.center().x, r.top() + 54.0);
    ui.painter().circle_filled(circle_c, 28.0, badge_color);
    widgets::icon_at(ui, circle_c, glyph, 24.0, Color32::WHITE);

    ui.painter().text(
        pos2(r.center().x, r.top() + 104.0),
        Align2::CENTER_TOP,
        title,
        theme::bold(18.0),
        Color32::WHITE,
    );
    ui.painter().text(
        pos2(r.center().x, r.top() + 136.0),
        Align2::CENTER_TOP,
        subtitle,
        theme::regular(12.5),
        theme::text_dim(),
    );
    resp.clicked()
}

// ------------------------------------------------------------------ Pages

pub(super) fn home(app: &mut App, ui: &mut Ui, _now: f64) {
    header_bar(ui, "YouTube Ana Sayfa");
    if ui.button("Yenile").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
        app.yt_state.home_loading = true;
        app.yt_state.home_error = None;
        app.backend.request(Req::YtHome { continuation: None });
    }
    ui.add_space(10.0);

    if let Some(err) = &app.yt_state.home_error {
        error_box(ui, err);
    }
    let page = app.yt_state.home.clone();
    match page {
        Some(feed) if !feed.videos.is_empty() => {
            video_grid(app, ui, &feed.videos);
            if let Some(cont) = feed.continuation {
                ui.add_space(12.0);
                if load_more_btn(ui, app.yt_state.home_loading) {
                    app.yt_state.home_loading = true;
                    app.backend.request(Req::YtHome { continuation: Some(cont) });
                }
            }
        }
        Some(_) => {
            widgets::note(ui, "Gösterilecek video bulunamadı.", theme::regular(14.0), theme::text_dim());
        }
        None if app.yt_state.home_loading => {
            loading_note(ui, "YouTube ana akışı yükleniyor…");
        }
        None => {
            loading_note(ui, "YouTube ana akışı hazırlanıyor…");
        }
    }
}

pub(super) fn subscriptions(app: &mut App, ui: &mut Ui, _now: f64) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("Abonelikler").font(theme::bold(24.0)).color(theme::text()));
        ui.add_space(12.0);
        if app.logged_in && widgets::pill(ui, "Yenile", None, false).clicked() {
            app.yt_state.subs_loading = true;
            app.yt_state.subs_error = None;
            app.backend.request(Req::YtSubscriptions { continuation: None });
        }
    });
    ui.add_space(12.0);

    if !app.logged_in {
        sign_in_prompt(app, ui, "Abone olduğun kanalların son videolarını görmek için Google hesabınla giriş yap.");
        return;
    }
    if let Some(err) = &app.yt_state.subs_error {
        error_box(ui, err);
    }
    let feed = app.yt_state.subscriptions.clone();
    match feed {
        Some(f) if !f.videos.is_empty() => {
            video_grid(app, ui, &f.videos);
            if let Some(cont) = f.continuation {
                ui.add_space(12.0);
                if load_more_btn(ui, app.yt_state.subs_loading) {
                    app.yt_state.subs_loading = true;
                    app.backend.request(Req::YtSubscriptions { continuation: Some(cont) });
                }
            }
        }
        Some(_) => { widgets::note(ui, "Abonelik akışında video bulunamadı.", theme::regular(14.0), theme::text_dim()); }
        None => loading_note(ui, "Abonelikler yükleniyor…"),
    }
}

pub(super) fn library(app: &mut App, ui: &mut Ui, kind: YtLibKind, _now: f64) {
    ui.label(RichText::new("YouTube Kitaplığı").font(theme::bold(24.0)).color(theme::text()));
    ui.add_space(10.0);

    let tabs = [
        (YtLibKind::History, "Geçmiş"),
        (YtLibKind::WatchLater, "Daha Sonra İzle"),
        (YtLibKind::Liked, "Beğenilen Videolar"),
        (YtLibKind::Playlists, "Oynatma Listeleri"),
    ];
    ui.horizontal_wrapped(|ui| {
        for (k, label) in tabs {
            if widgets::chip(ui, label, kind == k).clicked() && kind != k {
                app.actions.push(Action::Go(Page::YtLibrary(k)));
            }
        }
        if app.logged_in && widgets::chip(ui, "Yenile", false).clicked() {
            app.yt_state.lib_loading = true;
            app.yt_state.lib_error = None;
            app.backend.request(Req::YtLibrary { kind, continuation: None });
        }
    });
    ui.add_space(12.0);

    if !app.logged_in {
        sign_in_prompt(app, ui, "Geçmiş, Daha Sonra İzle ve Beğenilen Videolar için Google hesabınla giriş yap.");
        return;
    }
    if let Some(err) = &app.yt_state.lib_error {
        error_box(ui, err);
    }

    if kind == YtLibKind::Playlists {
        let lists = app.yt_state.lib_playlists.clone();
        match lists {
            Some(items) if !items.is_empty() => playlist_grid(app, ui, &items),
            Some(_) => { widgets::note(ui, "Kayıtlı YouTube oynatma listesi bulunamadı.", theme::regular(14.0), theme::text_dim()); }
            None => loading_note(ui, "Oynatma listeleri yükleniyor…"),
        }
        return;
    }

    let feed = app.yt_state.feed_for(kind).cloned();
    match feed {
        Some(f) if !f.videos.is_empty() => {
            video_grid(app, ui, &f.videos);
            if let Some(cont) = f.continuation {
                ui.add_space(12.0);
                if load_more_btn(ui, app.yt_state.lib_loading) {
                    app.yt_state.lib_loading = true;
                    app.backend.request(Req::YtLibrary { kind, continuation: Some(cont) });
                }
            }
        }
        Some(_) => { widgets::note(ui, "Bu bölümde video bulunamadı.", theme::regular(14.0), theme::text_dim()); }
        None => loading_note(ui, "Kitaplık yükleniyor…"),
    }
}

pub(super) fn search(app: &mut App, ui: &mut Ui, query: &str, _now: f64) {
    ui.label(RichText::new(format!("Arama: {query}")).font(theme::bold(22.0)).color(theme::text()));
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
                ui.label(RichText::new("Kanallar").font(theme::semibold(16.0)).color(theme::text()));
                ui.add_space(6.0);
                for ch in &res.channels {
                    channel_row(app, ui, ch);
                    ui.add_space(6.0);
                }
                ui.add_space(12.0);
            }
            if !res.playlists.is_empty() {
                ui.label(RichText::new("Oynatma Listeleri").font(theme::semibold(16.0)).color(theme::text()));
                ui.add_space(6.0);
                playlist_grid(app, ui, &res.playlists);
                ui.add_space(12.0);
            }
            if !res.videos.is_empty() {
                ui.label(RichText::new("Videolar").font(theme::semibold(16.0)).color(theme::text()));
                ui.add_space(6.0);
                video_grid(app, ui, &res.videos);
            } else if res.channels.is_empty() && res.playlists.is_empty() {
                widgets::note(ui, "Sonuç bulunamadı.", theme::regular(14.0), theme::text_dim());
            }
            if let Some(cont) = res.continuation {
                ui.add_space(12.0);
                if load_more_btn(ui, app.yt_state.search_loading) {
                    app.yt_state.search_loading = true;
                    app.backend.request(Req::YtSearch {
                        query: query.to_owned(),
                        filter: app.yt_state.search_filter,
                        continuation: Some(cont),
                    });
                }
            }
        }
        None => loading_note(ui, "YouTube'da aranıyor…"),
    }
}

pub(super) fn channel(app: &mut App, ui: &mut Ui, id: &str, _now: f64) {
    if let Some(err) = &app.yt_state.channel_error {
        error_box(ui, err);
    }
    let page = app.yt_state.channel.clone().filter(|c| c.id == id);
    match page {
        Some(ch) => {
            if let Some(banner) = &ch.banner {
                let bw = ui.available_width();
                let bh = (bw * 0.16).clamp(90.0, 170.0);
                let (br, _) = ui.allocate_exact_size(vec2(bw, bh), Sense::hover());
                paint_thumb_16_9(ui, br, banner, 12.0);
                ui.add_space(12.0);
            }
            ui.horizontal(|ui| {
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
            });
            if let Some(desc) = ch.description.as_deref().filter(|d| !d.trim().is_empty()) {
                ui.add_space(6.0);
                let short: String = desc.chars().take(180).collect();
                ui.label(RichText::new(short).font(theme::regular(12.5)).color(theme::text_dim()));
            }
            ui.add_space(16.0);
            ui.label(RichText::new("Videolar").font(theme::semibold(17.0)).color(theme::text()));
            ui.add_space(8.0);
            video_grid(app, ui, &ch.videos);
            if let Some(cont) = ch.continuation {
                ui.add_space(12.0);
                if load_more_btn(ui, app.yt_state.channel_loading) {
                    app.yt_state.channel_loading = true;
                    app.backend.request(Req::YtChannel {
                        id: id.to_owned(),
                        continuation: Some(cont),
                    });
                }
            }
        }
        None => loading_note(ui, "Kanal yükleniyor…"),
    }
}

pub(super) fn watch(app: &mut App, ui: &mut Ui, video_id: &str, _now: f64) {
    // Auto-start playback if navigated directly to Page::YtWatch(id) while something else (or nothing) is playing.
    let playing_this = app.current_id() == Some(video_id);
    if !playing_this {
        if let Some(wd) = app.yt_state.watch.as_ref().filter(|w| w.video.as_ref().is_some_and(|v| v.id == video_id)).cloned() {
            if let Some(v) = wd.video {
                let rel = wd.related.clone();
                app.yt_state.audio_only = false;
                let mut tracks = vec![v.into_track()];
                tracks.extend(rel.iter().map(YtVideo::into_track));
                app.picked = true;
                app.play_list(tracks, 0);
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
            };
            app.yt_state.audio_only = false;
            app.picked = true;
            app.play_list(vec![placeholder.into_track()], 0);
        }
    }

    let watch_data = app.yt_state.watch.clone().filter(|w| {
        app.yt_state.watch_id == video_id || w.video.as_ref().is_some_and(|v| v.id == video_id)
    });
    let wide = ui.available_width() >= 960.0;
    let right_w = if wide { 340.0 } else { ui.available_width() };

    if wide {
        let total_w = ui.available_width();
        let left_w = (total_w - right_w - 20.0).max(380.0);
        ui.horizontal_top(|ui| {
            ui.allocate_ui(vec2(left_w, ui.available_height()), |ui| {
                ui.set_max_width(left_w);
                watch_primary(app, ui, video_id, watch_data.as_ref());
            });
            ui.add_space(16.0);
            ui.allocate_ui(vec2(right_w, ui.available_height()), |ui| {
                ui.set_max_width(right_w);
                watch_related(app, ui, watch_data.as_ref());
            });
        });
    } else {
        watch_primary(app, ui, video_id, watch_data.as_ref());
        ui.add_space(18.0);
        watch_related(app, ui, watch_data.as_ref());
    }
}

fn watch_primary(app: &mut App, ui: &mut Ui, video_id: &str, wd: Option<&YtWatchData>) {
    let stage_w = ui.available_width().max(320.0);
    let stage_h = (stage_w * 9.0 / 16.0).clamp(180.0, 560.0);
    let (stage_rect, _) = ui.allocate_exact_size(vec2(stage_w, stage_h), Sense::hover());

    ui.painter().rect_filled(stage_rect, CornerRadius::same(12), Color32::BLACK);

    let track = app.current().cloned().unwrap_or_else(|| {
        wd.and_then(|d| d.video.as_ref())
            .map(YtVideo::into_track)
            .unwrap_or_else(|| crate::model::Track {
                id: video_id.to_owned(),
                video: true,
                ..Default::default()
            })
    });

    if !app.yt_state.audio_only {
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
            let loading = app.video.as_ref().is_some_and(|(id, p)| id == &track.id && p.as_ref().is_none_or(|pl| !pl.failed()));
            if loading {
                ui.painter().text(
                    stage_rect.center() + vec2(0.0, 32.0),
                    Align2::CENTER_CENTER,
                    "Video akışı hazırlanıyor…",
                    theme::regular(13.0),
                    Color32::from_rgba_unmultiplied(255, 255, 255, 220),
                );
            }
            widgets::icon_at(ui, stage_rect.center(), icon::PLAY, 38.0, Color32::from_rgba_unmultiplied(255, 255, 255, 210));
        }
    } else {
        let fallback_url = format!("https://i.ytimg.com/vi/{video_id}/hqdefault.jpg");
        paint_thumb_16_9(ui, stage_rect, &fallback_url, 12.0);
        ui.painter().rect_filled(stage_rect, CornerRadius::same(12), theme::shade(0.55));
        ui.painter().text(
            stage_rect.center(),
            Align2::CENTER_CENTER,
            "Sadece Ses Modu",
            theme::semibold(16.0),
            Color32::WHITE,
        );
    }

    // Keyboard shortcuts on YouTube Watch: K = play/pause, M = mute, F = fullscreen
    if !ui.ctx().egui_wants_keyboard_input() {
        let (k, m, f) = ui.input(|i| {
            let bare = !i.modifiers.ctrl && !i.modifiers.alt && !i.modifiers.command;
            (
                bare && i.key_pressed(egui::Key::K),
                bare && i.key_pressed(egui::Key::M),
                bare && i.key_pressed(egui::Key::F),
            )
        });
        if k {
            app.toggle();
        }
        if m {
            super::mini::toggle_mute(app, ui);
        }
        if f {
            app.np_open = true;
            app.set_video_fullscreen(ui.ctx(), true);
        }
    }

    // YouTube-style hover / paused bottom overlay bar
    let q_pop_id = ui.scope_id().with("yt-q-pop");
    let s_pop_id = ui.scope_id().with("yt-s-pop");
    let pop_open = ui.data(|d| d.get_temp::<bool>(q_pop_id).unwrap_or(false) || d.get_temp::<bool>(s_pop_id).unwrap_or(false));
    let hovered = ui.rect_contains_pointer(stage_rect) || pop_open;
    let show_controls = hovered || !app.playing() || app.buffering;
    let ov_alpha = theme::anim_bool(ui.ctx(), ui.scope_id().with("yt-ov-a"), show_controls, 0.16);

    let overlay_h = 60.0_f32.min(stage_rect.height() * 0.45);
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
        app.toggle();
    }

    if ov_alpha > 0.02 {
        ui.painter().rect_filled(
            overlay_r,
            CornerRadius { nw: 0, ne: 0, sw: 12, se: 12 },
            Color32::from_rgba_unmultiplied(0, 0, 0, (205.0 * ov_alpha) as u8),
        );

        let pos_secs = app.current_at().as_secs_f32();
        let total_secs = app.audio.status.duration().map(|d| d.as_secs_f32()).or_else(|| track.duration.map(|d| d as f32)).unwrap_or(0.0);

        // Red progress bar along the top edge of overlay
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
        if seek_resp.hovered() || seek_resp.dragged() {
            ui.painter().circle_filled(pos2(filled.right(), track_line.center().y), 6.5, yt_red);
        }
        if (seek_resp.clicked() || seek_resp.dragged()) && total_secs > 0.0 {
            if let Some(p) = seek_resp.interact_pointer_pos() {
                let t = ((p.x - track_line.left()) / track_line.width().max(1.0)).clamp(0.0, 1.0);
                app.seek_to(std::time::Duration::from_secs_f32(t * total_secs));
            }
        }

        // Control row
        let ctl_r = Rect::from_min_max(pos2(overlay_r.left() + 10.0, bar_hit.bottom()), pos2(overlay_r.right() - 10.0, overlay_r.bottom() - 4.0));
        let mut cui = ui.new_child(egui::UiBuilder::new().max_rect(ctl_r).layout(egui::Layout::left_to_right(egui::Align::Center)));
        cui.multiply_opacity(ov_alpha);
        cui.spacing_mut().item_spacing.x = 6.0;

        let play_glyph = if app.playing() || app.buffering { icon::PAUSE } else { icon::PLAY };
        if ov_icon_btn(&mut cui, "play", play_glyph, 18.0, "Oynat / Duraklat (K)", false) {
            app.toggle();
        }
        if ov_icon_btn(&mut cui, "next", icon::SKIP_FORWARD, 17.0, "Sonraki Video", false) {
            app.next();
        }
        let mut vol = app.audio.volume();
        let vol_glyph = if vol == 0.0 { icon::VOLUME_X } else if vol < 0.5 { icon::VOLUME_1 } else { icon::VOLUME_2 };
        if ov_icon_btn(&mut cui, "mute", vol_glyph, 17.0, "Sesi Aç / Kapat (M)", false) {
            super::mini::toggle_mute(app, &cui);
        }
        let vs = cui.add_sized(vec2(68.0, 18.0), egui::Slider::new(&mut vol, 0.0..=1.0).show_value(false));
        if vs.changed() {
            app.audio.set_volume(vol);
        }
        cui.add_space(4.0);
        cui.label(
            RichText::new(format!("{} / {}", fmt_time(pos_secs as u32), fmt_time(total_secs as u32)))
                .font(theme::regular(12.0))
                .color(Color32::WHITE),
        );

        // Right-aligned controls inside overlay
        cui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if ov_icon_btn(ui, "full", icon::EXPAND, 16.0, "Tam Ekran (F)", false) {
                app.np_open = true;
                app.set_video_fullscreen(ui.ctx(), true);
            }
            if ov_icon_btn(ui, "pip", icon::PICTURE_IN_PICTURE, 16.0, if app.pip_popup_open { "PiP Kapat" } else { "Pop-Out PiP" }, app.pip_popup_open) {
                app.pip_popup_open = !app.pip_popup_open;
            }
            if ov_icon_btn(ui, "audio-only", icon::HEADPHONES, 16.0, if app.yt_state.audio_only { "Videoyu Aç" } else { "Sadece Ses" }, app.yt_state.audio_only) {
                app.yt_state.audio_only = !app.yt_state.audio_only;
            }

            // Quality popup button
            let q_btn = ui.add(egui::Button::new(RichText::new(format!("{}p", app.video_quality)).font(theme::semibold(11.5)).color(Color32::WHITE)).fill(Color32::from_rgba_unmultiplied(255, 255, 255, 28)).corner_radius(CornerRadius::same(6)))
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text("Video Kalitesi");
            let mut q_open = false;
            widgets::menu_popup(&q_btn).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).align(egui::RectAlign::TOP_END).show(|ui| {
                q_open = true;
                for q in super::VIDEO_QUALITIES {
                    if ui.selectable_label(app.video_quality == q, format!("{q}p")).clicked() {
                        nowplaying::set_video_quality(app, q);
                        ui.close();
                    }
                }
            });
            ui.ctx().data_mut(|d| d.insert_temp(q_pop_id, q_open));

            // Speed popup button
            let sp_lbl = if (app.speed - 1.0).abs() < 0.01 { "1x".to_owned() } else { format!("{:.2}x", app.speed).trim_end_matches('0').trim_end_matches('.').to_owned() + "x" };
            let s_btn = ui.add(egui::Button::new(RichText::new(sp_lbl).font(theme::semibold(11.5)).color(Color32::WHITE)).fill(Color32::from_rgba_unmultiplied(255, 255, 255, 28)).corner_radius(CornerRadius::same(6)))
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text("Oynatma Hızı");
            let mut s_open = false;
            widgets::menu_popup(&s_btn).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).align(egui::RectAlign::TOP_END).show(|ui| {
                s_open = true;
                for s in [0.5_f32, 0.75, 1.0, 1.25, 1.5, 2.0] {
                    if ui.selectable_label((app.speed - s).abs() < 0.01, format!("{s}x")).clicked() {
                        app.speed = s;
                        ui.close();
                    }
                }
            });
            ui.ctx().data_mut(|d| d.insert_temp(s_pop_id, s_open));
        });
    }

    ui.add_space(12.0);
    let title = wd.and_then(|d| d.video.as_ref()).map(|v| v.title.as_str()).filter(|s| !s.is_empty()).unwrap_or(&track.title);
    ui.label(RichText::new(title).font(theme::bold(20.0)).color(theme::text()));
    ui.add_space(6.0);

    // Channel + stats row
    ui.horizontal_wrapped(|ui| {
        if let Some(ch_av) = wd.and_then(|d| d.channel_avatar.as_deref()) {
            let (ar, _) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::hover());
            paint_thumb_16_9(ui, ar, ch_av, 17.0);
        }
        let ch_name = wd.and_then(|d| d.video.as_ref()).map(|v| v.channel.as_str()).filter(|s| !s.is_empty()).unwrap_or_else(|| {
            track.artists.first().map(|a| a.name.as_str()).unwrap_or("YouTube")
        });
        let ch_id = wd.and_then(|d| d.video.as_ref()).and_then(|v| v.channel_id.clone()).or_else(|| track.first_artist_id().map(str::to_owned));
        if let Some(cid) = ch_id {
            if ui.link(RichText::new(ch_name).font(theme::semibold(14.5))).clicked() {
                app.actions.push(Action::Go(Page::YtChannel(cid)));
            }
        } else {
            ui.label(RichText::new(ch_name).font(theme::semibold(14.5)).color(theme::text()));
        }
        if let Some(subs) = wd.and_then(|d| d.subs.as_deref()) {
            ui.label(RichText::new(format!("({subs})")).font(theme::regular(12.5)).color(theme::text_dim()));
        }
        if let Some(views) = wd.and_then(|d| d.views.as_deref()) {
            ui.label(RichText::new(format!("• {views}")).font(theme::regular(12.5)).color(theme::text_dim()));
        }
        if let Some(date) = wd.and_then(|d| d.date.as_deref()) {
            ui.label(RichText::new(format!("• {date}")).font(theme::regular(12.5)).color(theme::text_dim()));
        }
        if let Some(likes) = wd.and_then(|d| d.likes.as_deref()) {
            ui.label(RichText::new(format!("• 👍 {likes}")).font(theme::regular(12.5)).color(theme::text_dim()));
        }
    });

    if let Some(desc) = wd.map(|d| d.description.as_str()).filter(|d| !d.trim().is_empty()) {
        ui.add_space(10.0);
        let box_r = ui.available_rect_before_wrap();
        egui::Frame::new()
            .fill(theme::glass(0.06))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::same(12))
            .show(ui, |ui| {
                ui.set_min_width((box_r.width() - 24.0).max(100.0));
                let shown: String = if app.yt_state.desc_expanded || desc.chars().count() <= 220 {
                    desc.to_owned()
                } else {
                    format!("{}…", desc.chars().take(220).collect::<String>())
                };
                ui.label(RichText::new(shown).font(theme::regular(13.0)).color(theme::text_dim()));
                if desc.chars().count() > 220 {
                    let lbl = if app.yt_state.desc_expanded { "Daha az göster" } else { "Daha fazla göster" };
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

    // Comments toggle & panel
    ui.add_space(12.0);
    if widgets::chip(ui, if app.yt_state.watch_comments_open { "Yorumları Gizle" } else { "Yorumları Göster" }, app.yt_state.watch_comments_open).clicked() {
        app.yt_state.watch_comments_open = !app.yt_state.watch_comments_open;
    }
    if app.yt_state.watch_comments_open {
        ui.add_space(8.0);
        super::comments::panel(app, ui);
    }
}

fn watch_related(app: &mut App, ui: &mut Ui, wd: Option<&YtWatchData>) {
    ui.label(RichText::new("Sıradaki Videolar").font(theme::semibold(16.0)).color(theme::text()));
    ui.add_space(8.0);
    let Some(data) = wd else {
        if app.yt_state.watch_loading {
            loading_note(ui, "Öneriler yükleniyor…");
        }
        return;
    };
    if data.related.is_empty() {
        widgets::note(ui, "Önerilen video bulunamadı.", theme::regular(13.0), theme::text_dim());
        return;
    }
    for (idx, v) in data.related.iter().enumerate() {
        let w = ui.available_width().max(200.0);
        let (r, resp) = ui.allocate_exact_size(vec2(w, 82.0), Sense::click());
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.hovered() {
            ui.painter().rect_filled(r, CornerRadius::same(8), theme::glass(0.08));
        }
        let thumb_r = Rect::from_min_size(r.min + vec2(4.0, 4.0), vec2(132.0, 74.0));
        paint_thumb_16_9(ui, thumb_r, &yt_video_thumb(v), 6.0);
        if let Some(dur) = &v.duration {
            paint_duration_badge(ui, thumb_r, dur, v.is_live);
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
        if resp.clicked() {
            play_yt_video(app, v.clone(), &data.related[idx + 1..]);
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

        // Background drag surface (double-click restores main window, drag moves window).
        let bg = ui.interact(screen, egui::Id::unique("yt-pip-drag"), Sense::click_and_drag());
        if bg.double_clicked() {
            return_main = true;
        } else if bg.drag_started_by(egui::PointerButton::Primary) {
            vctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }

        if alpha > 0.01 {
            // Top bar overlay
            let top_bar = Rect::from_min_max(screen.min, pos2(screen.right(), (screen.top() + 38.0).min(screen.bottom())));
            ui.painter().rect_filled(top_bar, 0.0, Color32::from_rgba_unmultiplied(0, 0, 0, (170.0 * alpha) as u8));
            widgets::text_at_elided(
                ui,
                pos2(top_bar.left() + 10.0, top_bar.center().y - 8.0),
                &track.title,
                theme::semibold(13.0),
                Color32::from_rgba_unmultiplied(255, 255, 255, (240.0 * alpha) as u8),
                (top_bar.width() - 88.0).max(40.0),
            );

            let close_r = Rect::from_center_size(pos2(top_bar.right() - 18.0, top_bar.center().y), Vec2::splat(26.0));
            let close_resp = ui.interact(close_r, egui::Id::unique("yt-pip-close"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Kapat");
            widgets::icon_at(ui, close_r.center(), icon::X, 15.0, Color32::WHITE);
            if close_resp.clicked() {
                close_pip = true;
            }

            let ret_r = Rect::from_center_size(pos2(top_bar.right() - 48.0, top_bar.center().y), Vec2::splat(26.0));
            let ret_resp = ui.interact(ret_r, egui::Id::unique("yt-pip-return"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Ana Pencereye Dön");
            widgets::icon_at(ui, ret_r.center(), icon::SHRINK, 15.0, Color32::WHITE);
            if ret_resp.clicked() {
                return_main = true;
            }

            // Bottom transport bar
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
            vctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
    });

    if toggle_play {
        app.toggle();
    }
    if let Some(secs) = seek_to {
        app.seek_to(std::time::Duration::from_secs_f32(secs));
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
                let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.14);
                if h > 0.0 {
                    ui.painter().rect_filled(rect.expand(4.0), CornerRadius::same(12), theme::glass(0.06 * h));
                }

                let thumb_r = Rect::from_min_size(rect.min, vec2(card_w, thumb_h));
                paint_thumb_16_9(ui, thumb_r, &yt_video_thumb(v), 10.0);
                if let Some(dur) = &v.duration {
                    paint_duration_badge(ui, thumb_r, dur, v.is_live);
                }
                if h > 0.05 {
                    ui.painter().circle_filled(thumb_r.center(), 20.0, theme::shade(0.65 * h));
                    widgets::icon_at(ui, thumb_r.center(), icon::PLAY, 19.0, Color32::from_rgba_unmultiplied(255, 255, 255, (240.0 * h) as u8));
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
                if resp.clicked() {
                    play_yt_video(app, v.clone(), videos);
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
                    paint_duration_badge(ui, thumb_r, cnt, false);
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

fn paint_duration_badge(ui: &Ui, thumb: Rect, label: &str, is_live: bool) {
    let g = ui.painter().layout_no_wrap(label.to_owned(), theme::semibold(11.0), Color32::WHITE);
    let pad = vec2(6.0, 3.0);
    let size = g.size() + pad * 2.0;
    let badge = Rect::from_min_size(pos2(thumb.right() - size.x - 6.0, thumb.bottom() - size.y - 6.0), size);
    let bg = if is_live { Color32::from_rgb(215, 30, 50) } else { Color32::from_rgba_unmultiplied(10, 10, 14, 210) };
    ui.painter().rect_filled(badge, CornerRadius::same(4), bg);
    ui.painter().galley(badge.min + pad, g, Color32::WHITE);
}

fn join_meta(v: &YtVideo) -> String {
    [v.views.as_deref(), v.published.as_deref()].into_iter().flatten().collect::<Vec<_>>().join(" • ")
}

fn header_bar(ui: &mut Ui, title: &str) {
    ui.label(RichText::new(title).font(theme::bold(24.0)).color(theme::text()));
    ui.add_space(8.0);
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

fn load_more_btn(ui: &mut Ui, loading: bool) -> bool {
    if loading {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new("Yükleniyor…").font(theme::regular(13.0)).color(theme::text_dim()));
        });
        false
    } else {
        widgets::pill(ui, "Daha Fazla Yükle", None, false).clicked()
    }
}

fn ov_icon_btn(ui: &mut Ui, id: &str, glyph: char, size: f32, tip: &str, active: bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip);
    if resp.hovered() || active {
        let fill = if active { Color32::from_rgba_unmultiplied(255, 48, 72, 160) } else { Color32::from_rgba_unmultiplied(255, 255, 255, 36) };
        ui.painter().circle_filled(r.center(), 14.0, fill);
    }
    widgets::icon_at(ui, r.center(), glyph, size, Color32::WHITE);
    let _ = id;
    resp.clicked()
}

/// Clean YouTube-only bottom mini bar shown when browsing other YouTube pages while a video plays.
pub(super) fn mini_bar(app: &mut App, ui: &mut Ui, _now: f64) {
    let Some(track) = app.current().cloned() else { return };
    let full = ui.max_rect();

    let pos_secs = app.current_at().as_secs_f32();
    let total_secs = app.audio.status.duration().map(|d| d.as_secs_f32()).or_else(|| track.duration.map(|d| d as f32)).unwrap_or(0.0);

    // Top clickable red progress line
    let prog_hit = Rect::from_min_max(full.min, pos2(full.right(), full.top() + 8.0));
    let pr = ui.interact(prog_hit, ui.scope_id().with("yt-mini-seek"), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let line = Rect::from_min_max(full.min, pos2(full.right(), full.top() + if pr.hovered() || pr.dragged() { 4.0 } else { 2.5 }));
    ui.painter().rect_filled(line, 0.0, theme::glass(0.14));
    let frac = if total_secs > 0.0 { (pos_secs / total_secs).clamp(0.0, 1.0) } else { 0.0 };
    ui.painter().rect_filled(Rect::from_min_max(line.min, pos2(line.left() + line.width() * frac, line.bottom())), 0.0, theme::RED);
    if (pr.clicked() || pr.dragged()) && total_secs > 0.0 {
        if let Some(p) = pr.interact_pointer_pos() {
            let t = ((p.x - line.left()) / line.width().max(1.0)).clamp(0.0, 1.0);
            app.seek_to(std::time::Duration::from_secs_f32(t * total_secs));
        }
    }

    let inner = Rect::from_min_max(pos2(full.left() + 14.0, full.top() + 8.0), pos2(full.right() - 14.0, full.bottom() - 4.0));
    let mut row = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::left_to_right(egui::Align::Center)));
    row.spacing_mut().item_spacing.x = 10.0;

    // Left: thumbnail + title/channel (click returns to YtWatch)
    let thumb_r = Rect::from_min_size(pos2(inner.left(), inner.center().y - 22.0), vec2(78.0, 44.0));
    let thumb_resp = row.allocate_rect(thumb_r, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Videoya Dön");
    let thumb_url = format!("https://i.ytimg.com/vi/{}/mqdefault.jpg", track.id);
    paint_thumb_16_9(&row, thumb_r, &thumb_url, 6.0);
    if thumb_resp.clicked() {
        app.actions.push(Action::Go(Page::YtWatch(track.id.clone())));
    }

    let title_w = (inner.width() * 0.34).clamp(110.0, 320.0);
    let (tr, t_resp) = row.allocate_exact_size(vec2(title_w, 40.0), Sense::click());
    let t_resp = t_resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Videoya Dön");
    widgets::text_at_elided(&row, pos2(tr.left(), tr.top() + 2.0), &track.title, theme::semibold(13.5), theme::text(), title_w);
    widgets::text_at_elided(&row, pos2(tr.left(), tr.top() + 21.0), &track.artist_line(), theme::regular(12.0), theme::text_dim(), title_w);
    if t_resp.clicked() {
        app.actions.push(Action::Go(Page::YtWatch(track.id.clone())));
    }

    // Center controls
    let play_glyph = if app.playing() || app.buffering { icon::PAUSE } else { icon::PLAY };
    if widgets::pill(&mut row, &play_glyph.to_string(), None, true).clicked() {
        app.toggle();
    }
    let next_r = row.allocate_exact_size(Vec2::splat(30.0), Sense::click()).1.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Sonraki");
    widgets::icon_at(&row, next_r.rect.center(), icon::SKIP_FORWARD, 17.0, theme::text());
    if next_r.clicked() {
        app.next();
    }
    row.label(RichText::new(format!("{} / {}", fmt_time(pos_secs as u32), fmt_time(total_secs as u32))).font(theme::regular(12.0)).color(theme::text_dim()));

    // Right controls
    row.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let close_r = ui.allocate_exact_size(Vec2::splat(30.0), Sense::click()).1.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Videoyu Kapat");
        if close_r.hovered() {
            ui.painter().circle_filled(close_r.rect.center(), 14.0, theme::glass(0.12));
        }
        widgets::icon_at(ui, close_r.rect.center(), icon::X, 16.0, theme::text_dim());
        if close_r.clicked() {
            app.stop_playback();
            return;
        }

        if widgets::chip(ui, "Videoya Dön", false).clicked() {
            app.actions.push(Action::Go(Page::YtWatch(track.id.clone())));
        }
        if widgets::chip(ui, if app.pip_popup_open { "PiP Açık" } else { "PiP" }, app.pip_popup_open).clicked() {
            app.pip_popup_open = !app.pip_popup_open;
        }

        let mut vol = app.audio.volume();
        ui.add_sized(vec2(70.0, 18.0), egui::Slider::new(&mut vol, 0.0..=1.0).show_value(false));
        if (vol - app.audio.volume()).abs() > 0.001 {
            app.audio.set_volume(vol);
        }
        let vol_glyph = if vol == 0.0 { icon::VOLUME_X } else if vol < 0.5 { icon::VOLUME_1 } else { icon::VOLUME_2 };
        let mr = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click()).1.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Sessiz");
        widgets::icon_at(ui, mr.rect.center(), vol_glyph, 17.0, theme::text_dim());
        if mr.clicked() {
            super::mini::toggle_mute(app, ui);
        }
    });
}
