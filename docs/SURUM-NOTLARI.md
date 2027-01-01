# Sürüm Notları

## v0.1.0 (Hazırlık)

İlk herkese açık Linux sürümü için hazırlık. Bu notlar özellikleri, uyumluluk değişikliklerini ve
doğrulanması gereken dağıtım adımlarını kapsar.
Uç ayrıntıları ve şema tanımları için [API-SOZLESMESI.md](API-SOZLESMESI.md) ve
[spec/openapi/kapi.json](../spec/openapi/kapi.json) dosyalarına bakın.

### Değişen API Davranışları (Uyumluluk Notları)

- **Katı sorgu parametresi doğrulaması:** `GET /v1/timeline`, `GET /v1/media/events/{event_id}/detail`,
  `GET /v1/reviews*`, `/public/reviews` ve `/v1/ingest/*` uçlarında bilinmeyen veya geçersiz sorgu
  parametreleri sessizce yok sayılmak yerine `400 QUERY_INVALID` ile reddedilir (izinli yinelenen
  parametrelerde son değer geçerlidir; `/v1/ingest/*` uçları hiçbir sorgu parametresini kabul etmez).
- **Eşleştirme `pair_id` bağlaması ve açık iptal (`POST /v1/sync/join-cancel`):**
  - `POST /v1/sync/invite` ve `POST /v1/sync/reject` uçları eşleştirme oturumunu `pair_id` ile bağlar.
  - Yeni `POST /v1/sync/join-cancel` ucu (`pair_id` zorunlu) katılan cihazdaki bekleyen eşleştirme denemesini
    açıkça iptal eder (`204`); eski veya uyuşmayan `pair_id` yeni denemeye dokunmaz ve `409` (`PAIR_UNKNOWN`,
    `PAIR_STATE` veya `PAIR_NO_JOIN`) döner.
- **Yalıtılmış yazma token kapsamları (`game_scrobble.write` ve `ingest:<name>`):**
  - `POST /v1/games/scrobble` ve `GET /v1/games/scrobble/validate` uçları yalnızca tek başına verilen
    `game_scrobble.write` kapsamıyla erişilebilir; `admin` dahil diğer kapsamlar veya çerez/yerel kontrol
    belirteçleri kabul edilmez.
  - `/v1/ingest/*` uçları yalnızca tek başına verilen `ingest:<name>` kapsamıyla erişilebilir
    (`<name>`: `^[a-z][a-z0-9_-]{1,31}$`). 15 ayrılmış yerleşik kaynak adı engellenir (`activitywatch`,
    `lastfm`, `listenbrainz`, `maloja`, `koito`, `trakt`, `steam`, `retroachievements`, `heroic`, `lutris`,
    `game_scrobble`, `scrobble`, `hardcover`, `superproductivity`, `jellyfin`) ve `admin` kapsamı bu uçlara
    erişim vermez. Eşleşen kanonik `media_items` kayıtları varsa olay mevcut metadata'yı ezmeden o kayda bağlanır.
- **`/v1/reviews*` ve `/public/reviews` kuralları:**
  - İncelemelerde varsayılan görünürlük her zaman `private`'dır.
  - `item_key` yalnızca ASCII `[A-Za-z0-9._~:-]{1,128}` biçimini kabul eder (`.` ve `..` reddedilir).
  - Sahip dışı görünümlerde `view.visible_event_types()` zorunludur (film ve dizi için `watch`, oyun için
    `game`, kitap için `read`).
  - `/public/reviews` süreç genelinde eşzamanlılık kotası uygular (kota dolduğunda `429` ve
    `Retry-After: 1`) ve listeleme istek başına `MAX_SCAN_ROWS = 4096` aday kayıt tavanıyla sınırlıdır.
- **`GET /v1/changes` görünüm izolasyonu:** Sahip dışı görünümlerde tam `ViewPolicy` gizleme kuralları
  uygulanır; politika eksikse uç kapalı başarısız olur.
- **Şema 34 (`webhooks.allow_local`):** Yerel/LAN teslimat izni webhook başına kalıcı olarak saklanır
  (mevcut kayıtlar varsayılan `0` ile taşınır). IPv4-uyumlu IPv6 (`::/96`), NAT64 (`64:ff9b::/96`,
  `64:ff9b:1::/48`) ve 6to4 (`2002::/16`) geçiş aralıkları `allow_local` açık olsa dahi reddedilir.
- **Şema 35 (webhook teslimi):** Teslim imleçleri ve yeniden deneme durumu, açılışta ayarlar kaydından
  ayrı bir tabloya taşınır. İmzalı teslimat ve yeniden deneme arka plan işçisi tarafından yürütülür.
- **Webhook ve MCP bağlantıları:** Webhook hedefinin adres denetimi DNS yanıtlarına da uygulanır.
  HTTP MCP istemcisi yerel döngü adresleriyle sınırlıdır. HTTPS MCP istemcisi engellenen hedefleri reddeder.
- **Güncelleme sıralaması:** Geliştirme için kullanılan `0.9.0-rc.1` derlemesi, SemVer açısından
  `0.1.0`'dan daha yenidir. Eski geliştirme derlemelerinden geçiş için şifreli kasa yedeği alıp
  yeni sürümü elle kurun.

### Güvenlik

- Çekirdek ve Tauri kilit dosyaları RustSec düzeltmelerini içeren `curve25519-dalek 4.1.4`,
  `serde_json 1.0.157`, `zbus 5.19.3` ve `zvariant 5.15.2` sürümlerine taşındı.

### Yeni Özellikler

- **Yönetim panelinde tam İngilizce desteği:** `/panel` arayüzünde Türkçe ve İngilizce dil eşitliği tamamlandı.
- **Heroic ve Lutris yerel oyun toplayıcıları:** Heroic Games Launcher ve Lutris (`steam` runner'ı hariç)
  için salt-okunur, masaüstü-özel oyun süresi ve kütüphane toplayıcıları ile panel kartları eklendi.
- **Jellyfin toplayıcısı:** Kendi barındırılan Jellyfin sunucusu için yerleşik toplayıcı ve `/panel` kaynak
  kartı eklendi (MPRIS kaldırıldı).
- **RetroAchievements ve IGDB zenginleştirmesi:** Bulut tabanlı ve devredilebilir RetroAchievements oyun
  kaynağı ile IGDB oyun metadata'sı/kapak zenginleştirmesi (ve panel ayar kartları) eklendi.
- **`game_scrobble` itme ucu ve `kapi game-wrap`:** Harici oyun başlatıcıları ve kabuk betikleri için canlı
  `playing_now` ve kesin oturum gönderen `POST /v1/games/scrobble` ucu ile `kapi game-wrap` CLI
  sarmalayıcısı eklendi.
- **Akıllı poll zamanlayıcısı ve kaynak sağlığı:** Uyarlanabilir poll zamanlayıcısı, `owner` + `admin`
  yetkili `GET /v1/sources/health` ucu ve `/panel` kaynak sağlık rozetleri eklendi.
- **Genel Ingest API, değişim akışı ve webhook'lar:** `POST /v1/ingest/{events,batch,now}` uçları,
  imleçli değişim akışı (Şema 33, `GET /v1/changes`) ve opt-in imzalı webhook'lar (`/v1/webhooks`, `/panel`
  webhook yönetimi) eklendi.
- **Kalıcı medya kataloğu (Şema 32) ve birleşik arama/detay uçları:** `media_items`, `media_identifiers`,
  `media_relations` tabloları ve `events.media_item_id` bağı ile `GET /v1/media/{id}`,
  `GET /v1/media/{id}/children`, `GET /v1/media/{id}/history` ve `GET /v1/search` uçları eklendi.
- **Tam sayfa medya detayı, evrensel arama ve katalog sayfası:** `/app` içinde modal yerine tam sayfa
  `/app/medya/:eventId` görünümü, `Ctrl+K` ile açılan `/app/ara` evrensel arama sayfası ve sezon/bölüm,
  albüm/parça hiyerarşisi ile imleçli kişisel zaman çizelgesi sunan `/app/katalog/:id` birleşik katalog
  detay sayfası eklendi.
- **E2EE incelemeler ve sıfır-CDN `/reviews` vitrini:** Uçtan uca şifreli senkron (`review.set`) ile cihazlar
  arası eşlenen dizi/film/oyun/kitap incelemeleri, `/app/incelemeler` sayfası ve `public` görünümüne bağlı,
  sıfır-CDN/katı CSP'li `/reviews` herkese açık vitrini eklendi.
- **Şifreli yedekleme ve sistem tanılaması:** `VACUUM INTO`, `0o600` izinleri, saklama temizleyici ve
  bütünlük doğrulaması içeren SQLCipher yedekleme yöneticisi, 7 yönetici ucu
  (`GET /v1/system/{health,storage,jobs,metrics}`, `GET/POST /v1/backups`, `POST /v1/backups/{id}/verify`)
  ve `/panel/#/veri` altında Sistem & Yedekler kartları eklendi.
- **`kapi mcp` ve `kapi query`:** Görünüme bağlı, salt-okunur stdio MCP sunucusu (`kapi mcp`) ve JSONL
  çıktılı yerel kasa sorgu komutu (`kapi query`) eklendi.
- **Tek seferlik geçmiş içe aktarma (`kapi import`):** Spotify, Goodreads, StoryGraph, Letterboxd, Backloggd
  ve HowLongToBeat dışa aktarım dosyaları için çevrimdışı, idempotent içe aktarıcılar eklendi.
- **Açık eşleştirme iptali:** Cihaz eşleştirme akışında bayat deneme korumalı `POST /v1/sync/join-cancel`
  desteği eklendi.
- **Çevrimdışı kurulum denetimi (`kapi doctor`):** Veri dizini izinlerini, kasa dosyalarını, masaüstü
  uygulamasını ve otomatik başlatma durumunu ağa çıkmadan ve kasayı açmadan denetleyen `kapi doctor` komutu
  eklendi (`--json` destekli).
- **İzole yapay demo modu (`kapi serve --demo`):** Gerçek kasa dizinine, keyring'e, `$XDG_RUNTIME_DIR`
  dizinine, ağa ve yerel toplayıcılara dokunmadan tamamen yapay verilerle önizleme yapmak için
  `kapi serve --demo --data-dir /tmp/kapi-demo --no-tray` komutu eklendi (`/panel` giriş parolası:
  `kapi-demo-passphrase`).

### Bilinen Sınırlamalar

- **Yalnız Linux:** Masaüstü, tepsi ve sunucu derlemeleri şu aşamada yalnızca Linux'ta desteklenir.
- **Dağıtım:** Hazır Linux paketleri ve Docker imajı, ilgili kurulum ve geri dönüş denemeleri
  tamamlandığında yayınlanabilir. [Paketleme ve yayın sırası](PAKETLEME.md).
- **Müzik scrobble:** ListenBrainz uyumlu alma ucu kodda bulunur. Panel kurulumu ve genişletilmiş
  istemci desteği 1.0 sonrasına planlandı.

---

### English Summary

**v0.1.0 (in preparation)**

- **API compatibility notes:**
  - Strict query validation (`400 QUERY_INVALID`) on timeline, media detail, reviews, and `/v1/ingest/*`
    endpoints (`/v1/ingest/*` rejects all query parameters).
  - Isolated `ingest:<name>` scope (blocks 15 reserved built-in source names, not implied by `admin`);
    links matching canonical `media_items` without overwriting existing metadata.
  - `pair_id` binding on sync invite/reject plus `POST /v1/sync/join-cancel` (`409` on stale cancel);
    isolated `game_scrobble.write` token scope.
  - `/v1/reviews*` defaults to `private` and enforces strict ASCII `item_key`; non-owner views on
    `/v1/reviews*` and `/public/reviews` enforce `view.visible_event_types()` (`watch`/`game`/`read`).
    `/public/reviews` applies a process-wide concurrency quota (`429`, `Retry-After: 1`) and
    `MAX_SCAN_ROWS = 4096`.
  - `GET /v1/changes` enforces full `ViewPolicy` hiding rules for non-owner views (missing policy fails
    closed).
  - Schema 34 (`webhooks.allow_local`): local/LAN delivery opt-in is stored per webhook (existing rows
    default to `0`); IPv4-compatible IPv6 (`::/96`), NAT64 (`64:ff9b::/96`, `64:ff9b:1::/48`), and 6to4
  (`2002::/16`) ranges are rejected even with `allow_local`.
- **Upgrade from development builds:** `0.9.0-rc.1` sorts above `0.1.0`. Back up the encrypted vault
  and install the new version manually when moving from that development build.
- **Schema 35:** Webhook delivery cursors and retry state move into a separate table at startup.
- **Security:** The core and desktop lockfiles update `curve25519-dalek`, `serde_json`, `zbus`,
  and `zvariant` to patched versions.
- **Highlights (as of `f97fd26`):** Full English parity in `/panel`; read-only Heroic and Lutris local game
  collectors; built-in Jellyfin collector and `/panel` card (MPRIS removed); RetroAchievements source and
  IGDB metadata/cover enrichment; `game_scrobble` intake API and `kapi game-wrap` CLI; adaptive poll
  scheduler, `GET /v1/sources/health`, and `/panel` source health badges; generic ingest API
  (`POST /v1/ingest/{events,batch,now}`), cursor change feed (Schema 33, `GET /v1/changes`), and opt-in
  signed webhooks (`/v1/webhooks` + `/panel` management); persistent media catalog (Schema 32) and unified
  endpoints (`GET /v1/media/{id}`, `/children`, `/history`, `/v1/search`); full-page `/app/medya/:eventId`
  (replacing modal), `/app/ara` (`Ctrl+K`) universal search, and `/app/katalog/:id` catalog detail page;
  E2EE reviews (`kind: "book"` supported), `/app/incelemeler`, and zero-CDN `/reviews` showcase; encrypted
  SQLCipher backup manager (`VACUUM INTO`, `0o600`, retention pruner, integrity verification) with 7 admin
  endpoints (`/v1/system/{health,storage,jobs,metrics}`, `/v1/backups*`) and `/panel/#/veri` cards;
  view-scoped `kapi mcp` and `kapi query`; offline `kapi import`; explicit pairing cancel; offline
  `kapi doctor`; isolated synthetic `kapi serve --demo --data-dir /tmp/kapi-demo --no-tray`.
- **Known limitations:** Linux-only.
