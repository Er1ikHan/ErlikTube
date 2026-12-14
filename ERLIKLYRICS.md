# ErlikTube (ErlikTube + ErlikMusic) & ErlikLyrics Companion

Bu depo, **[grapedjuice/ytm-rs](https://github.com/grapedjuice/ytm-rs)** (**GPL-3.0**) native masaüstü istemcisinin **Er1ikHan** tarafından **ErlikTube** adıyla **tam native YouTube modu**, kaydırılabilir dikey **Shorts oynatıcı**, yerel **Whisper AI Türkçe altyazı**, **Pop-Out PiP** video penceresi, çift modlu **Discord Rich Presence** ve **Minecraft 26.2 Fabric** senkronize şarkı sözü modu **[ErlikLyrics](https://github.com/Er1ikHan/ErlikLyrics)** tam uyumluluğu ile genişletilmiş sürümüdür.

> **Önemli Bağlantılar / Official Links**
> - **ErlikTube Repo (GitHub):** https://github.com/Er1ikHan/ErlikTube
> - **ErlikTube Releases:** https://github.com/Er1ikHan/ErlikTube/releases
> - **ErlikLyrics Mod (Modrinth):** https://modrinth.com/mod/erliklyrics
> - **ErlikLyrics Mod (GitHub):** https://github.com/Er1ikHan/ErlikLyrics
> - **Upstream ytm-rs:** https://github.com/grapedjuice/ytm-rs (GPL-3.0)
> - **Temel Alınan Minecraft Modu:** LyricsPlus by FRK (MIT)

---

## `v0.5.1-erlik` ile Gelen Özellikler & İyileştirmeler (YouTube Desteği)

### 1. Açılışta Mod Seçimi, Anlık Geçiş & Temiz Durdurma
- Uygulama her açılışta **YouTube** veya **YouTube Music** modunu soran modern açılış ekranıyla başlar ("seçimi hatırla" kilidi olmadan her açılışta sorar).
- Uygulama açıkken kapatmaya gerek kalmadan sol kenar çubuğunun üstündeki **Music | YouTube** seçicisinden tek tıkla modlar arasında geçiş yapılır; önceki modun oynatması, video çözücüsü ve kuyruğu temizce durdurulur.

### 2. %100 Native Rust + `egui` + `OpenH264` YouTube Modu (`src/ytweb.rs`, `src/ui/youtube.rs`)
Tarayıcı veya WebView kullanmadan doğrudan YouTube'un `InnerTube WEB` API'sini mevcut Google oturum çerezleriyle (`SAPISIDHASH`) çalıştırır:
- **Ana Sayfa (`FEwhat_to_watch`):** Oturum açıldığında kişisel YouTube ana akışı; anonim kullanımda otomatik yerel popüler videolar yedeği ve sayfalama (*Daha Fazla Yükle*).
- **Abonelikler (`FEsubscriptions`):** Abone olunan kanalların güncel video akışı.
- **YouTube Kitaplığı:** **Geçmiş** (`FEhistory`), **Daha Sonra İzle** (`VLWL`), **Beğenilen Videolar** (`VLLL`) ve **Oynatma Listeleri** (`FEplaylist_aggregation`).
- **Tam YouTube Araması:** Müzik filtresi olmadan tüm YouTube'da **Tümü**, **Videolar**, **Kanallar** ve **Oynatma Listeleri** filtreleriyle arama.
- **Kanal Sayfaları (`UC...`):** Kanal başlığı, abone sayısı, avatar/banner, açıklama ve kanal video akışı.
- **Orijinal YouTube İzleme & Hover/Pause Overlay (`Page::YtWatch`):** Bir videoya tıklandığında video doğrudan açık olarak sol sütunda 16:9 canlı OpenH264 oynatıcı açılır; video üzerine gelindiğinde veya duraklatıldığında beliren oynatıcı katmanında kırmızı progress/seek çubuğu, ses, **Kalite seçici (360p–1080p)**, **Hız seçici (0.5x–2x)**, **Sadece Ses**, **Pop-Out PiP**, **Tam Ekran**, `K`/`M`/`F` kısayolları, video açıklaması ve **Yorumlar**; sağ sütunda ise **Sıradaki Videolar** bulunur.
- **Dinamik YouTube Alt Barı:** İzleme ekranında ve boştayken alt bar tamamen gizlenir; Ana Sayfa/Arama/Kanal sayfalarında video oynarken müzik butonlarından arındırılmış sade **YouTube Mini Barı** (küçük resim, kırmızı süre çubuğu, Oynat/Duraklat, Sonraki, Ses, PiP, Videoya Dön ve Kapat) görünür.

### 3. Bağımsız Her Zaman Üstte Pop-Out PiP Penceresi
- Oynatma çubuğundan veya YouTube izleme ekranından tek tıkla açılan **bağımsız yüzen (Always-on-Top) Pop-Out PiP penceresi** (`egui` secondary viewport).
- Sürükleyip yeniden boyutlandırılabilir, çift tıkla veya üst bar butonundan ana pencereye geri döner; ana uygulama simge durumuna küçültülse bile video kare çözme ve oynatma kesintisiz devam eder.

### 4. Çift Modlu Discord Rich Presence (`src/discord.rs`)
Discord RPC her iki modda da otomatik uyarlanır:
- **YouTube Music Modunda:** `Listening to ...` durumu ve **`Listen on YouTube Music`** (`music.youtube.com/watch?v=...`) bağlantısı.
- **YouTube Modunda:** `Watching ...` durumu (`ActivityType::Watching`) ve **`Watch on YouTube`** (`youtube.com/watch?v=...`) bağlantısı.

### 5. `ErlikLyrics` & Windows SMTC İzolasyonu
- Windows SMTC medya yayını **yalnızca YouTube Music modunda** aktiftir (`AppMode::Music`).
- **YouTube moduna geçildiğinde Windows SMTC otomatik kapatılır**; böylece YouTube videosu izlerken Minecraft içindeki **[ErlikLyrics](https://github.com/Er1ikHan/ErlikLyrics)** moduna yanlış video başlığı veya şarkı sözü düşmez. YouTube Music moduna dönüldüğünde SMTC ve `ErlikLyrics` entegrasyonu anında kaldığı yerden devam eder.

---

## `ErlikLyrics` + `ytm-rs` Müzik Özellikleri (Korunan Yetenekler)
- **Yerel `.json.gz` Şarkı Sözü Önbelleği Paylaşımı:** `ytm-rs` tarafından önbelleğe alınan senkronize sözler `ErlikLyrics` tarafından sıfır gecikmeyle okunur.
- **3 Katmanlı Söz & YouTube Otomatik Altyazı Motoru (`YtmRsClient`):** Better Lyrics Proxy (`videoId`) + Unison, akıllı LRCLIB eşleştirme (`Sped Up` / `Slowed` ölçekleme, `approx` elemesi) ve YouTube CC / Google Auto-Caption (`ASR`).
- **Kayma Önleme:** `10s+` melodi boşluk temizliği, `playbackRate` ekstrapolasyonu ve `[` / `]` tuşlarıyla şarkıya özel kalıcı `±30000 ms` offset kaydı.

---

## Hızlı Kurulum (Windows)

1. **ErlikTube Uygulaması (ErlikTube + ErlikMusic):**
   - [Releases](https://github.com/Er1ikHan/ErlikTube/releases) sayfasından güncel `ErlikTube-windows-x86_64.exe` dosyasını indirip çalıştırın.
2. **Minecraft Modu (`ErlikLyrics`):**
   - [Modrinth](https://modrinth.com/mod/erliklyrics) veya [GitHub Releases](https://github.com/Er1ikHan/ErlikLyrics/releases) sayfasından `ErlikLyrics-1.0.0+mc26.2.jar` dosyasını indirip Minecraft 26.2 Fabric (`mods/`) klasörüne ekleyin.

---

## English Summary

This fork extends **[grapedjuice/ytm-rs](https://github.com/grapedjuice/ytm-rs)** (**GPL-3.0**) with a **100% native Rust / egui / OpenH264 YouTube Mode**, a startup mode chooser asking **YouTube** vs **YouTube Music** on every launch, an instant sidebar mode toggle, an independent Always-on-Top **Pop-Out PiP** video window (`show_viewport_immediate`), dual **Discord Rich Presence** (`Watching` on YouTube / `Listening` on YouTube Music), and automatic **Windows SMTC isolation** so Minecraft's **[ErlikLyrics](https://github.com/Er1ikHan/ErlikLyrics)** ([Modrinth](https://modrinth.com/mod/erliklyrics)) only activates for **YouTube Music** and ignores regular YouTube videos.

---

## Lisans / License

- `ytm-rs`: **GNU General Public License v3.0 (GPL-3.0)** — tüm hakları ve lisans koşulları [LICENSE](LICENSE) dosyasında korunmuştur (upstream: [grapedjuice/ytm-rs](https://github.com/grapedjuice/ytm-rs)).
- `ErlikLyrics` Minecraft modu ayrı bir depo olarak **MIT** lisansıyla yayınlanır: https://github.com/Er1ikHan/ErlikLyrics
