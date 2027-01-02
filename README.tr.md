<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.svg">
    <img src="assets/logo-light.svg" height="72" alt="kapi">
  </picture>
</p>

<p align="center">
  <b>Last.fm, Trakt ve ActivityWatch istatistiklerin tek şifreli API'de, kendi makinende.</b><br>
  Dinleme, izleme, oyun, okuma, bilgisayar etkinliği ve görevler; denetimi sende olan tek bir kasada.
</p>

<p align="center">
  <a href="#kurulum">Kurulum</a> ·
  <a href="docs/DOCKER.md">Docker</a> ·
  <a href="#api">API</a> ·
  <a href="SECURITY.md#güvenlik-politikası-türkçe">Güvenlik</a> ·
  <a href="#yapay-zekâ-ile-geliştirildi">Yapay zekâ</a> ·
  <a href="LICENSE">Lisans</a>
</p>

<p align="center">
  <a href="README.md">English</a> | Türkçe
</p>

kapi, zaten kullandığın servislerden (Last.fm, ListenBrainz, Trakt, Steam, Hardcover, ActivityWatch ve
diğerleri) geçmişini çeker, şifreli tek bir kasada tutar ve tek bir API ile sunar. Her token bir görünüme
bağlıdır; kişisel siten, bir widget ya da bir arkadaşın yalnız paylaşmayı seçtiğin kısmı görür.

Bilgisayarında, kendi sunucunda ya da ikisinde birden çalışır. Senin açtığın servisler dışında hiçbir yere veri
gönderilmez.

> **Durum:** `v0.1.0` Linux `x86_64` (glibc 2.35+) için yayımlandı. Hazır paketler (`.deb`, `.rpm`,
> `.AppImage`, `desktop.tar.gz`, `linux.tar.gz`)
> [GitHub Releases](https://github.com/BnSirius/kapi/releases/tag/v0.1.0) sayfasında, sunucu imajı ise
> GHCR'de (`ghcr.io/bnsirius/kapi:0.1.0`).

<p align="center">
  <img src="docs/screenshots/overview.png" alt="Özet uygulamasının genel bakış sayfası: şu an çalan, son medyalar rafı ve aylık aktivite ritmi" width="100%">
</p>

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/music.png" alt="Müzik sayfası: en çok dinlenen sanatçı, dinleme süresi ve dinleme sayısı"></td>
    <td width="50%"><img src="docs/screenshots/year-in-review.png" alt="Yıl özeti: her kaynağın toplamları"></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/screenshots/wrapped.png" alt="Dinleyici tipini gösteren Wrapped kartı"></td>
    <td width="50%"><img src="docs/screenshots/panel.png" alt="Yönetim paneli: kaynak sağlığı ve günün özeti"></td>
  </tr>
</table>

<p align="center"><sub>Özet uygulaması (genel bakış, müzik, yıl özeti, Wrapped) ve yönetim paneli. Görüntülerdeki tüm veriler uydurmadır.</sub></p>

## Ne yapar

**Toplar**
- **Yerleşik kaynaklar (tümü varsayılan kapalı):** ActivityWatch, Super Productivity, Heroic Games Launcher,
  Lutris, Last.fm, ListenBrainz, Maloja, Koito, Trakt, Jellyfin, Steam, RetroAchievements ve Hardcover.
- **İtme (push) uçları:** ListenBrainz uyumlu müzik scrobble ucu (`scrobble`), oyun scrobble ucu
  (`kapi game-wrap` + `POST /v1/games/scrobble`) ve yalıtılmış `ingest:<name>` token'larıyla genel ingest
  API'si (`POST /v1/ingest/{events,batch,now}`).
- **Çevrimdışı geçmiş aktarımı (`kapi import`):** Spotify, Goodreads, StoryGraph, Letterboxd, Backloggd ve
  HowLongToBeat dışa aktarımları.
- **Medya zenginleştirme:** TMDB, IGDB, MusicBrainz ve Cover Art Archive'den afiş, kapak ve metadata
  (kapak yedeği olarak Last.fm).

**Saklar**
- **Şifreli kasa:** Parolan ve tek seferlik kurtarma anahtarıyla korunan SQLCipher veritabanı; dizi, sezon,
  bölüm, film, oyun, kitap ve müzik olaylarını bağlayan kalıcı medya kataloğu.
- **Şifreli yedekler ve tanılama:** Bütünlük doğrulamalı ve saklama sınırlı SQLCipher yedekleri ile `/panel`
  altında sahip-özel sağlık/depolama tanılaması.
- **Cihazlar arası senkron:** Ortak klasör (Syncthing, Nextcloud, USB) veya kendi sunucuna HTTPS üzerinden
  uçtan uca şifreli paket gönderimi.
- **Temiz dışa aktarma:** Sırları asla içermeyen okunabilir JSON/CSV dışa aktarımı (`kapi export`,
  `GET /v1/export`).

**Gösterir**
- **Görünüme bağlı API:** Her token, hangi olay türlerini, gizleme kurallarını ve "şu an" alanlarını
  okuyacağını belirleyen bir görünüme bağlıdır.
- **Gömülü web arayüzleri (TR/EN):** `/app` altında özet, Wrapped, evrensel arama (`Ctrl+K`), medya/katalog
  sayfaları ve inceleme arşivi; `/panel` altında yönetim paneli.
- **Otomasyon ve yapay zekâ:** İmleçli değişim akışı (`GET /v1/changes`), opt-in imzalı webhook'lar
  (`/v1/webhooks`), yerel JSONL sorgu aracı (`kapi query`) ve görünüme bağlı salt-okunur MCP sunucusu
  (`kapi mcp`).
- **İsteğe bağlı herkese açık paylaşım:** Tokensız `/public/*` JSON uçları (varsayılan kapalı, origin izin
  listeli), sıfır-CDN `/reviews` vitrini ve `examples/` altında hazır örnekler.
- **Linux masaüstü:** Sistem tepsisi, systemd kullanıcı servisi, XDG autostart ve isteğe bağlı Tauri penceresi.

## Kurulum

Nasıl çalıştıracağını seç:

- **Masaüstü:** kasa senin makinende durur; yerel kaynaklar (ActivityWatch, Super Productivity, Heroic, Lutris)
  orada toplanır.
- **Sunucu:** kapi `--role server` ile TLS ters vekilin arkasında çalışır; bulut kaynakları ve web paneli için.
- **İkisi birden:** masaüstü verisini sunucuna gönderir, tek kasa her yerden erişilir
  ([docs/SENKRON-KULLANIM.md](docs/SENKRON-KULLANIM.md)).

### Masaüstü

[GitHub Releases (`v0.1.0`)](https://github.com/BnSirius/kapi/releases/tag/v0.1.0) sayfasından Linux `x86_64`
(glibc 2.35+) için hazır paketi indir:

- **Debian / Ubuntu (`.deb`):** `sudo apt install ./kapi-0.1.0-amd64.deb`
- **Fedora / RHEL (`.rpm`):** `sudo dnf install ./kapi-0.1.0-x86_64.rpm`
- **AppImage (`.AppImage`):** `chmod +x kapi-0.1.0-x86_64.AppImage && ./kapi-0.1.0-x86_64.AppImage`
- **Arşivler:** `kapi-0.1.0-x86_64-desktop.tar.gz` (`kapi` çekirdeği + `kapi-app` masaüstü penceresi) veya
  `kapi-0.1.0-x86_64-linux.tar.gz` (`kapi` çekirdeği + `kapi-tray`, penceresiz/CLI kullanım).

Kurmadan önce sağlama toplamlarını (`SHA256SUMS`, `SHA256SUMS-bundles`, `SHA256SUMS-desktop`) ve kaynak
doğrulama belgesini denetle:

```sh
sha256sum -c --ignore-missing SHA256SUMS-bundles
gh attestation verify kapi-0.1.0-amd64.deb --repo BnSirius/kapi
```

Kasayı oluştur ve sunucuyu başlat:

```sh
kapi init --data-dir ~/kapi-data      # yeni kasa; parola sorar, kurtarma anahtarını gösterir
kapi serve --data-dir ~/kapi-data     # kilitli başlar; panelden açılır
```

Paneli <http://127.0.0.1:8765/panel> adresinde aç ve kasayı açmak için parolanı gir. Kurtarma anahtarını
güvenli bir yerde sakla: parola ve anahtar olmadan veri kurtarılamaz.

Oturumla birlikte başlatmak için:

```sh
kapi device enroll --data-dir ~/kapi-data              # isteğe bağlı: Secret Service ile açma
kapi autostart enable --data-dir ~/kapi-data --port 8765
```

Bu bir systemd kullanıcı birimi yazar (`kapi.service`, şablonu `packaging/systemd/` altında). Bağımsız
çekirdek arşivini kullanıyorsan tepsiyi `kapi-tray autostart enable` ile ya da kendi masaüstü ortamından
başlat. Çevrimdışı, salt-okunur kurulum denetimi (veri dizini izinleri, kasa dosyaları, masaüstü uygulaması
ve otomatik başlatma durumu) için:

```sh
kapi doctor [--data-dir ~/kapi-data] [--json]
```

### Sunucu (Docker)

`deploy/docker/compose.yaml` yalnızca `127.0.0.1:8765` üzerinde dinleyen `kapi` kapsayıcısını GHCR'deki hazır
imajla (`ghcr.io/bnsirius/kapi:0.1.0`) çalıştırır; HTTPS ters vekilini veya tünelini (Caddy, Nginx, Traefik,
Cloudflare Tunnel, Tailscale Serve) kendin seçersin. Depo klonlamak gerekmez:

```sh
mkdir -p ~/kapi && cd ~/kapi
curl -fsSLO https://raw.githubusercontent.com/BnSirius/kapi/v0.1.0/deploy/docker/compose.yaml
curl -fsSL  https://raw.githubusercontent.com/BnSirius/kapi/v0.1.0/deploy/docker/env.ornek -o .env
# .env içine KAPI_DOMAIN, KAPI_IMAGE=ghcr.io/bnsirius/kapi:0.1.0 ve KAPI_TRUSTED_PROXIES yaz
docker compose up -d
docker compose exec kapi kapi setup-code --data-dir /data   # ilk kurulum kodu
```

Sonra kendi ters vekilin/tünelin üzerinden `https://KAPI_DOMAIN/panel` adresini açıp kasayı oluştur. Ters
vekil örnekleri, yeniden başlatma, güncelleme ve kilit davranışı [docs/DOCKER.md](docs/DOCKER.md) içinde.

### Kaynaktan derleme

Gereksinimler:

- Linux, `rust-toolchain.toml`'daki Rust sürümü (1.100.0; `rustup` kendiliğinden seçer), `git`.
- C derleyicisi, `make` ve `perl`: SQLCipher ve OpenSSL kaynaktan derlenip ikiliye gömülür.
- Sistem tepsisi için bir StatusNotifier sunucusu (KDE, waybar tray modülü, GNOME AppIndicator eklentisi, ...).
- Kasayı Secret Service'teki cihaz anahtarıyla açmak istersen `secret-tool` (libsecret).
- `shell/tauri` altındaki isteğe bağlı Tauri penceresi için WebKitGTK 4.1, GTK 3 ve libsoup 3 ile geliştirme
  paketleri.

Depoda `vendor/` yok, ama `.cargo/config.toml` crates.io'yu ona yönlendirir. `Cargo.lock`'tan bir kez üret
(ağ gereken tek adım budur; bu sırada yapılandırma dosyası kenara alınır) ve çevrimdışı derle:

```sh
git clone https://github.com/BnSirius/kapi && cd kapi
cfg=$(mktemp) && mv .cargo/config.toml "$cfg"
cargo vendor --locked vendor > /dev/null; status=$?
mv "$cfg" .cargo/config.toml
[ "$status" -eq 0 ] || echo "cargo vendor başarısız" >&2

cargo build --release --locked --offline -p kapi-server -p kapi-desktop
```

İkililer `target/release/kapi` ve `target/release/kapi-tray` olarak üretilir. Docker imajını GHCR'den çekmek
yerine yerelde kaynaktan derlemek için
[Docker rehberindeki kaynaktan derleme bölümüne](docs/DOCKER.md#kaynaktan-derleme-yedek-yol) bak.

## Kaynaklar

Ayarları panelde Kaynaklar sayfasından gir. Aynı anda yalnız bir müzik kaynağı açık olabilir.

| Kaynak | Ne alır | Ne gerekir |
| --- | --- | --- |
| ActivityWatch | Pencere, AFK ve tarayıcı etkinliği | Aynı makinede çalışan ActivityWatch (varsayılan `http://127.0.0.1:5600`); site süreleri için `aw-watcher-web` |
| Super Productivity | Görevler ve günlük çalışma kayıtları | Yerel REST API'si açık Super Productivity masaüstü uygulaması (varsayılan `http://127.0.0.1:3876`) ve API token'ı |
| Last.fm | Dinleme geçmişi, şu an çalan | Last.fm kullanıcı adı ve <https://www.last.fm/api/account/create> adresinden API anahtarı; Aralık 2026'dan beri Last.fm API'si Pro üyelik ister (ücretsiz seçenek ListenBrainz) |
| ListenBrainz | Herkese açık dinleme geçmişi | ListenBrainz kullanıcı adı ve User-Agent için iletişim adresi; anahtar gerekmez |
| Maloja | Maloja sunucundaki scrobble'lar | Sunucu adresi; sunucun istiyorsa API anahtarı |
| Koito | Koito sunucundaki scrobble'lar ve şu an çalan | Sunucu adresi; giriş kapısı açıksa API anahtarı |
| Scrobble alma | İstemcilerin gönderdiği dinlemeler (ListenBrainz protokolü) | `scrobble.write` yetkili bir kapi token'ı |
| Trakt | İzleme geçmişi ve puanlar | Trakt uygulama Client ID'si (<https://app.trakt.tv/settings/apps/api/new>); cihaz koduyla yetkilendirilir |
| Jellyfin | Kendi barındırılan izleme ve dinleme geçmişi | Jellyfin sunucu adresi ve API anahtarı / erişim belirteci |
| Steam | Kütüphane, oynama süresi, şu anki oyun, başarımlar | Steam Web API anahtarı (<https://steamcommunity.com/dev>) ve SteamID64 |
| RetroAchievements | Son oynanan oyunlar ve kazanılan başarımlar (bulut, devredilebilir) | RetroAchievements kullanıcı adı ve Web API anahtarı |
| Heroic | Yerel oynama süresi ve oyun kütüphanesi (Epic/Legendary, GOG, Amazon/Nile, Sideload; salt-okunur, yalnız masaüstü) | Aynı makinede Heroic Games Launcher (`store/timestamp.json` ve mağaza metadata'sı; XDG/Flatpak altında otomatik bulunur veya `/v1/sources/heroic` ile `config_dir` verilir) |
| Lutris | `steam` runner'ı hariç yerel oynama süresi ve oyun kütüphanesi (salt-okunur, yalnız masaüstü) | Aynı makinede Lutris (`pga.db` kesinlikle salt-okunur açılır; XDG/Flatpak altında otomatik bulunur veya `/v1/sources/lutris` ile `db_path` verilir) |
| Oyun scrobble alma | Başlatıcılar veya `kapi game-wrap` tarafından itilen canlı `playing_now` durumu ve kesin oyun oturumları | `game_scrobble.write` yetkili bir kapi token'ı |
| Genel ingest API | Özel olaylar, toplu gönderim ve canlı durum (`POST /v1/ingest/{events,batch,now}`) | Yalıtılmış `ingest:<name>` yetkili bir kapi token'ı |
| Hardcover | Kitaplar ve okuma durumu | Hardcover API token'ı (bkz. <https://docs.hardcover.app/api/getting-started/>) |
| Medya zenginleştirme | Afişler, kapaklar, oyun ve müzik metadata'sı | İsteğe bağlı: TMDB okuma token'ı; IGDB Twitch `client_id` + `client_secret`; iletişim adresli MusicBrainz User-Agent'ı; kapak yedeği için Last.fm anahtarı |

Heroic ve Lutris yerel/masaüstü kaynaklarıdır: cihazlar arasında devredilemezler ve `--role server`
örneklerinde kapalıdırlar. İkisi de taban çizgisi (baseline) sonrası pozitif oynama süresi farklarından tahmini
`game` olayları üretir. RetroAchievements ve `game_scrobble` devredilebilir kaynaklardır ve sunucu örneklerinde
çalışabilir; `game_scrobble` Steam veya diğer oyun kaynaklarıyla birlikte açık kalabilir.

### Oyun sarmalayıcısı (`kapi game-wrap`)

`kapi game-wrap`, harici bir oyun komutunu (Lutris, Heroic, Steam özel başlatma seçenekleri veya kabuk betikleri)
sarmalar; `playing_now` bildirir, duvar saati süresini ölçer, `stopped` bildirir ve geçen süre `--min-seconds`
değerine ulaşırsa `POST /v1/games/scrobble` ucuna kesin bir `session` olayı gönderir:

```sh
KAPI_GAME_TOKEN="kapi_..." kapi game-wrap \
  --game "Hades II" [--platform Lutris] [--external-id <id>] \
  [--url http://127.0.0.1:8765] [--token-env KAPI_GAME_TOKEN | --token-file <dosya>] \
  [--min-seconds 30] [--dry-run] -- <komut...>
```

- Token asla CLI bayrağı olarak kabul edilmez (`--token` reddedilir); `--token-env` (varsayılan `KAPI_GAME_TOKEN`)
  veya `--token-file` (≤ 4096 bayt normal dosya; `--token-env` ile birlikte kullanılamaz) kullan.
- `--url` varsayılanı `http://127.0.0.1:8765`'tir; yalnız loopback `http://` veya uzak `https://` adreslerine izin
  verilir.
- `--min-seconds` varsayılanı `30` (en çok `604800` / 7 gün). İstekler kısa zaman aşımlarıyla en iyi çaba
  ilkesiyle gönderilir ve sarmalanan komutun çıkış kodunu asla değiştirmez.

### Tek seferlik geçmiş içe aktarma

`kapi import`, geçmiş dışa aktarımları yerel kasaya çevrimdışı (ağa çıkmadan) aktarır. Parolayı gizli istemden
okur, mevcut `never-store` kurallarını uygular ve `dedup_key` ile tekilleştirme yaptığı için yinelemeli
çalıştırmada idempotent'tir:

```sh
kapi import --data-dir ~/kapi-data --format <biçim> --input <dosya> [--dry-run] [--json]
```

Desteklenen `--format` değerleri:
- `spotify` — Spotify Extended Streaming History JSON (`Streaming_History_Audio_*.json`; 30 sn altı atlanır)
- `goodreads` — Goodreads kütüphane dışa aktarımı CSV
- `storygraph` — StoryGraph dışa aktarımı CSV
- `letterboxd` — Letterboxd CSV (`diary.csv`, `watched.csv`, `ratings.csv`)
- `backloggd` — Backloggd dışa aktarımı CSV
- `hltb` — HowLongToBeat CSV veya JSON dışa aktarımı

Yazmadan önce ayrıştırılan, yinelenen ve kurala takılan sayıları görmek için `--dry-run`, makine okunur rapor
için `--json` kullan. Girdi dosyaları 64 MiB ve 500.000 kayıt ile sınırlıdır.

## API

Bir token oluştur ve bir uca istek at:

```sh
kapi token create --data-dir ~/kapi-data --name demo --scope read
curl -H "Authorization: Bearer kapi_..." http://127.0.0.1:8765/v1/now
```

Yetkiler `read`, `control`, `admin`, `scrobble.write`, `game_scrobble.write` ve `ingest:<name>` (yazma/ingest
alma kapsamları yalnız tek başına verilebilir ve `admin` tarafından kapsanmaz). Yanıtlar token'a bağlı görünüme
göre süzülür. Uçlar, hatalar ve olay akışı için [docs/API-SOZLESMESI.md](docs/API-SOZLESMESI.md); makine okunur
şema `spec/openapi/kapi.json`.

### Sorgu CLI (JSONL)

`kapi query`, şifreli kasayı doğrudan (gizli parola istemiyle) açar ve her satıra sıkıştırılmış bir JSON nesnesi
yazar; çıktılar kesinlikle `--view` görünümüne göre süzülür (varsayılan `owner`; bilinmeyen veya devre dışı
görünümler `owner`'a düşmeden hata verir):

```sh
kapi query --data-dir ~/kapi-data --kind timeline|usage|now [--view <ad>] [--type <türler>] [--start <iso>] [--end <iso>] [--limit <1..1000>]
```

- `--type` virgülle ayrılmış tür listesi alır (`listen,watch,read,game,achievement,rating,work`) ve yalnız
  `--kind timeline` ile kullanılır.
- `--start` ve `--end` saat dilimli ISO-8601 zamanlarıdır (`--kind now` ile kullanılamaz).

### MCP sunucusu (stdio)

`kapi mcp`, yerel yapay zekâ istemcileri için stdio üzerinden görünüme bağlı, salt-okunur bir JSON-RPC 2.0 MCP
sunucusu çalıştırır:

```sh
KAPI_MCP_TOKEN="kapi_..." kapi mcp [--url http://127.0.0.1:8765] [--token-env KAPI_MCP_TOKEN | --token-file <dosya>]
```

- **Güvenlik sınırı:** `kapi mcp` kasayı asla doğrudan açmaz; çalışan `kapi` sunucusuna `read` yetkili bir
  bearer token ile yalnız `GET` istekleri atar, böylece istemci yalnız o token'ın görünümünün izin verdiği
  verileri görür (görünüme bağlı token'ı `/panel` veya `POST /v1/tokens` ile oluştur; `kapi token create`
  `owner` görünümüne bağlar).
- **Token ve URL kuralları:** token asla CLI argümanı olarak alınmaz; yalnız `--token-env` (varsayılan
  `KAPI_MCP_TOKEN`) veya `--token-file` (sembolik bağ olmayan normal dosya) ile verilir. `--url` varsayılanı
  `http://127.0.0.1:8765`'tir; yalnız kimlik bilgisiz loopback `http://` veya `https://` adresleri kabul
  edilir. Hata mesajları token, URL veya ham HTTP gövdesi sızdırmaz.
- **Sunulan araçlar (tümü salt-okunur):** `kapi_status`, `kapi_now`, `kapi_timeline`, `kapi_summary`,
  `kapi_stats_top`, `kapi_wrapped`, `kapi_search`, `kapi_media`, `kapi_reviews`.

## Belgeler ve örnekler

- [Docker ve sunucu rehberi](docs/DOCKER.md) — yalın Docker Compose, ters vekil/tünel örnekleri, yedekleme ve kilit açma
- [Senkron kullanım rehberi](docs/SENKRON-KULLANIM.md) — cihaz eşleştirme, ortak klasör ve HTTPS gönderimi
- [Paketleme ve yayın rehberi](docs/PAKETLEME.md) — Linux arşivleri, AppImage, `.deb`/`.rpm`, AUR (`kapi` / `kapi-bin`) ve imza
- [API sözleşmesi](docs/API-SOZLESMESI.md) ve [OpenAPI şeması](spec/openapi/kapi.json) — uçlar, yetkiler, hatalar ve SSE akışı
- [Sürüm notları](docs/SURUM-NOTLARI.md) — v0.1.0 özeti ve uyumluluk notları
- [Örnekler](examples/) — sıfır bağımlılıklı [site kartı](examples/site-karti/README.md) ve [ingest/webhook istemcisi](examples/ingest-ve-webhook/README.md)

## Gizlilik ve güven

- Verin, çalıştırdığın kasada diskte şifreli durur. Kasa anahtarını parolan ve isteğe bağlı olarak Secret
  Service'teki cihaz anahtarı korur.
- kapi'de analitik ve telemetri yoktur. Dış servislere açtığın kaynaklar ve yapılandırdığın medya
  sağlayıcıları için istek gider. Ayrıca yeni sürümleri denetler: günde yaklaşık bir kez bu deponun GitHub
  sürümünden küçük imzalı bir dosya (`latest.json`) alır ve imzayı doğrular. GitHub IP adresini ve kapi
  sürümünü görür; kasa verisi, hesap ya da cihaz kimliği gitmez. Denetim hiçbir şey kurmaz. Panelden
  kapatabilirsin (ya da veri dizinindeki `update.json` içinde `enabled` değerini `false` yap); kapalıyken hiç
  istek atılmaz.
- API anahtarları ve token'lar kasada şifreli saklanır; düz yapılandırma dosyalarına ya da loglara yazılmaz.
- Sunucu varsayılan olarak `127.0.0.1`'i dinler (Docker Compose dahil). Uzaktan erişim için kendi TLS ters
  vekilinin veya tünelinin (Caddy, Nginx, Traefik, Cloudflare Tunnel, Tailscale) arkasına koy.
- Bir güvenlik açığı mı buldun? Lütfen gizli bildir: [SECURITY.md](SECURITY.md#güvenlik-politikası-türkçe).

## Katkı

Issue ve pull request'ler açık; bkz. [CONTRIBUTING.md](CONTRIBUTING.md#katkı-rehberi-türkçe). Temel kontroller:

```sh
cargo test --workspace --locked --offline
for f in panel/tests/*.mjs; do node "$f"; done      # panel testleri; her dosya ayrı süreçte çalışır
```

Yapı: `crates/` (Rust çalışma alanı; `kapi-server` `kapi` ikilisini, `kapi-desktop` `kapi-tray`'i derler),
`panel/` (yönetim paneli, ikiliye gömülü düz HTML/CSS/JS), `app/` (özet uygulaması, React + Vite + TypeScript;
derlenmiş `app/dist` depodadır), `shell/tauri/` (isteğe bağlı masaüstü penceresi), `spec/` (API şeması ve
fixture'lar), `deploy/docker/`, `docs/`.

## Neden bu teknolojiler

Low-level programlamayı seviyorum ve kapi'ye biraz da kendimi bu alanda geliştirmek için başladım; bu yüzden
teknoloji seçimleri depolamayı, şifrelemeyi ve senkron protokolünü bir servisin arkasına saklamak yerine o
katmanlara kadar iniyor. kapi ayrıca gün boyu arka planda çalışıyor, anahtarlarını ve geçmişini tutuyor.
Seçimler bu yüzden küçük ayak izi, az parça ve şifreli kalan veri yönünde yapıldı.

- **Çekirdek için Rust.** Kendi kendine yeten tek ikili, boşta düşük bellek ve CPU, ağdan gelen veriyi işleyen
  ve anahtarlara dokunan kodda bellek güvenliği; tepsi ve masaüstü penceresiyle aynı dil.
- **SQLite ve SQLCipher.** Kişisel ölçekte veri için veritabanı sunucusu gerekmez. SQLCipher dosyanın tamamını
  diskte şifreler ve ikilinin içine derlenir; sistem kütüphanesine bağımlılık yoktur. Kasa anahtarı, parolandan
  Argon2id ile türetilen anahtarla ve bir kez gösterilen kurtarma anahtarıyla korunur.
- **İmzalı ve şifreli senkron paketleri.** Aradaki ortak klasör (Syncthing, Nextcloud, ...) ya da sunucu
  güvenilmeyen depolama sayılır. Paketler XChaCha20-Poly1305 ile şifrelenir ve her cihazın Ed25519 anahtarıyla
  imzalanır; tahrif ve tekrar gönderim reddedilir. Veritabanı dosyasının kendisi asla eşitlenmez.
- **hyper, tokio ve rustls, üstünde küçük elle yazılmış yönlendirici.** Denetlenecek ve güncel tutulacak daha
  az bağımlılık.
- **Yönetim paneli düz HTML, CSS ve JavaScript.** Derleme adımı ve CDN yok; ikiliye gömülüdür, internetsiz
  çalışır. Anahtarlarını yöneten araç okunması kolay kalır.
- **Özet uygulaması React + Vite.** Grafikler, animasyonlar ve Wrapped daha zengin bir arayüz istiyor. Bir kez
  yazılır, statik dosyalara derlenir, `/app` altında sunulur ve masaüstü penceresinde aynen gösterilir.
  Bağımlılıklar bir grafik ve bir animasyon kütüphanesiyle sınırlıdır, `package-lock.json` ile kilitlenir.
- **Masaüstü penceresi için Tauri 2.** Chromium taşımak yerine sistemin WebView'unu kullanır: kabuk ikilisi
  yaklaşık 3,3 MiB, açılışı yaklaşık 350–420 ms. Seçilmeden önce bir Wayland bileşikleyicisinde (Hyprland)
  denendi.
- **Sunucu için yalın Docker Compose.** Yalnızca `127.0.0.1:8765`'e bağlı sertleştirilmiş `kapi` kapsayıcısını
  verir; ters vekilini veya tünelini kendin bağlarsın.
- **Vendor'lanmış bağımlılıklar ve `--locked --offline` derleme.** Vendor adımından sonra derleme ağ istemez ve
  tam olarak `Cargo.lock`'taki sürümleri kullanır; `cargo deny` ve `npm audit` CI'da denetler.
- **AGPL-3.0.** kapi bir sunucu. AGPL'de değiştirilmiş bir sürümü hizmet olarak çalıştıran herkes kaynağını
  paylaşmak zorundadır; GPL bunu istemez.

## Yapay zekâ ile geliştirildi

kapi tamamen yapay zekâ ile geliştiriliyor. Kod, testler ve belgeler yapay zekâ kodlama ajanları tarafından
yazıldı; hiçbiri elle yazılmadı. kapi'ye low-level programlamayı sevdiğim ve kendimi geliştirebileceğim bir
proje istediğim için başladım; yönü ben belirliyorum, ürün ve gizlilik kararlarını veriyorum, sonuçları
inceliyorum ve kapi'yi her gün kullanıyorum.

Bunun senin için anlamı:

- Otomatik kontroller (Rust testleri, panel testleri, cargo-deny, clippy) her değişiklikte geçer ve ajanlar
  koda karşı güvenlik incelemeleri yaptı. Bunların hiçbiri bağımsız, insan eliyle yapılmış bir güvenlik
  denetimi değildir.
- kapi'yi erken aşama yazılım olarak gör. Kurtarma anahtarını ve yedeklerini sakla; TLS ters vekil olmadan
  internete açma.
- Sen de yapay zekâ araçlarıyla katkı yapıyorsan pull request'te bunu ve kendin neyi kontrol ettiğini belirt.

## Lisans

AGPL-3.0-or-later. Bkz. [LICENSE](LICENSE).
