# ytm-rs + ErlikLyrics Companion Integration (Minecraft 26.2 Fabric)

Bu depo, **[grapedjuice/ytm-rs](https://github.com/grapedjuice/ytm-rs)** (**GPL-3.0**) masaüstü YouTube Music istemcisinin **Er1ikHan** tarafından sağlanan **Minecraft 26.2 Fabric** senkronize şarkı sözü modu **[ErlikLyrics](https://github.com/Er1ikHan/ErlikLyrics)** için hazırlanmış eşlikçi sürümü ve dokümantasyonudur.

> **Önemli Bağlantılar / Official Links**
> - **ErlikLyrics Mod (Modrinth):** https://modrinth.com/mod/erliklyrics
> - **ErlikLyrics Mod (GitHub):** https://github.com/Er1ikHan/ErlikLyrics
> - **ytm-rs Companion Repo (GitHub):** https://github.com/Er1ikHan/ytm-rs
> - **Upstream ytm-rs:** https://github.com/grapedjuice/ytm-rs (GPL-3.0)
> - **Temel Alınan Minecraft Modu:** LyricsPlus by FRK (MIT)

---

## Neden `ytm-rs` + `ErlikLyrics`?

Electron tabanlı masaüstü oynatıcılar yüksek bellek tüketirken ve şarkı geçişlerinde / otomatik altyazılarda senkron sorunları çıkarırken, **Rust + egui + rodio** mimarili **`ytm-rs`** hem ~130 MB bellek kullanımıyla son derece hafiftir hem de **ErlikLyrics** ile uçtan uca uyumlu çalışır:

### 1. `ytm-rs` Tarafında Yerleşik Kullanılan Özellikler
- **Yerel Windows SMTC Yayını:** Çalan parça adı, sanatçı, oynatma durumu ve gerçek zamanlı pozisyon bilgisini Windows System Media Transport Controls üzerinden anında yayınlar.
- **Dahili Discord Rich Presence (`src/discord.rs`):** Ayrı bir eklenti gerektirmeden çalan şarkıyı, sanatçıyı ve süreyi Discord profilinizde canlı gösterir.
- **Yerel `.json.gz` Şarkı Sözü Önbelleği:** `ytm-rs` tarafından indirilen senkronize şarkı sözleri yerel diskte `.json.gz` formatında önbelleğe alınır; **ErlikLyrics** bu önbelleği doğrudan okuyarak sıfır gecikmeyle gösterir.
- **Hafif Rust / egui / rodio Motoru:** Oyun açıkken FPS ve RAM kullanımını olumsuz etkilemez.

### 2. `ErlikLyrics` Tarafında Eklenen Ekstra Yetenekler
- **3 Katmanlı Akıllı Söz & Otomatik Altyazı Motoru (`YtmRsClient`):**
  1. **Katman 1 — `ytm-rs` `.json.gz` Disk Önbelleği + Better Lyrics Proxy & Unison:** `videoId` tabanlı senkronize sözleri çeker; TTML içindeki `x-translation` / `x-roman` bloklarını ayıklayarak temiz HUD satırları sunar.
  2. **Katman 2 — Çoklu Aday LRCLIB Eşleştirme & Speed-Edit Ölçekleme:** `feat.`, `prod.` ve parantez etiketlerini temizler; hayran yüklemelerini (`Artist - Title`) ayırır; `Sped Up` / `Slowed` / `Nightcore` sürümleri için zaman damgalarını otomatik yeniden ölçekler ve LRCLIB'in hatalı `approx` tahmini satırlarını eler.
  3. **Katman 3 — YouTube Resmi & Otomatik Oluşturulan Altyazı (CC / ASR):** Hiçbir şarkı sözü veritabanında kaydı bulunmayan parçalarda YouTube Innertube üzerinden resmi altyazıları veya Google'ın otomatik konuşmadan metne (Auto-Caption, `fmt=json3`) altyazılarını çekip senkronize eder.
- **Melodi / Enstrümantal Boşluk Koruması (`withMelodyGaps`):** 10 saniyeyi aşan sözsüz / melodi bölümlerinde `5500 ms` sonrasında eski satırı temizleyerek ekranda takılı kalmasını engeller.
- **`playbackRate` + `sampledAt` Ekstrapolasyonu:** Oynatma hızı ve SMTC / HTTP köprüsü örnekleme farklarını milisaniye hassasiyetinde telafi eder.
- **Şarkıya Özel Kalıcı Offset (`TrackOffsets`):** Oyun içinden `[` ve `]` tuşlarıyla parça başına `-30000 ms` ile `+30000 ms` arası ince ayar yapılabilir (`config/lyricsplus/offsets.json`).
- **Windows SMTC + Yerel HTTP Köprüsü (`127.0.0.1:8974`):** `ytm-rs` / `ytm-rs.exe` oturumlarını otomatik tanır ve `/update`, `/captions`, `/status` uç noktalarını destekler.

---

## Hızlı Kurulum (Windows)

1. **YouTube Music Uygulaması (`ytm-rs`):**
   - [Releases](https://github.com/Er1ikHan/ytm-rs/releases) sayfasından `ytm-rs-setup-0.4.2.exe` kurulum dosyasını indirip kurun ve YouTube Music hesabınızla şarkı başlatın.
2. **Minecraft Modu (`ErlikLyrics`):**
   - [Modrinth](https://modrinth.com/mod/erliklyrics) veya [GitHub Releases](https://github.com/Er1ikHan/ErlikLyrics/releases) sayfasından `ErlikLyrics-1.0.0+mc26.2.jar` dosyasını indirin.
   - **Minecraft 26.2** + **Fabric Loader (`>=0.18.0`)** + **Fabric API** + **Java 25+** ile `.minecraft/mods` klasörüne ekleyin.

---

## English Overview

This fork maintains **[grapedjuice/ytm-rs](https://github.com/grapedjuice/ytm-rs)** (**GPL-3.0**) alongside Windows releases and companion documentation for **[ErlikLyrics](https://github.com/Er1ikHan/ErlikLyrics)** ([Modrinth](https://modrinth.com/mod/erliklyrics)), a **Minecraft 26.2 Fabric** synced lyrics mod based on **LyricsPlus** (MIT) by **FRK**.

### What Works Out of the Box Together
- **From `ytm-rs` (Rust + egui + rodio):** Native Windows SMTC media/position updates, built-in **Discord Rich Presence** (`src/discord.rs`), lightweight ~130 MB memory footprint, and local `.json.gz` synced lyric caching.
- **From `ErlikLyrics`:** 3-tier fallback pipeline (`.json.gz` disk cache -> Better Lyrics Proxy `videoId` & Unison with TTML `x-translation`/`x-roman` stripping -> multi-candidate LRCLIB with `feat.` cleanup, fan-upload splitting, `Sped Up`/`Slowed`/`Nightcore` retiming, and `approx` rejection -> YouTube official & auto-generated CC/ASR `fmt=json3`), `>10s` instrumental gap clearing, `playbackRate` + `sampledAt` extrapolation, persistent per-track offsets (`±30000 ms` in `offsets.json`), and a local HTTP bridge (`127.0.0.1:8974`).

---

## Lisans / License

- `ytm-rs`: **GNU General Public License v3.0 (GPL-3.0)** — tüm hakları ve lisans koşulları [LICENSE](LICENSE) dosyasında korunmuştur (upstream: [grapedjuice/ytm-rs](https://github.com/grapedjuice/ytm-rs)).
- `ErlikLyrics` Minecraft modu ayrı bir depo olarak **MIT** lisansıyla yayınlanır: https://github.com/Er1ikHan/ErlikLyrics
