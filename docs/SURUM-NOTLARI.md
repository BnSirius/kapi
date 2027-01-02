Türkçe | [English](en/RELEASE-NOTES.md)

# Sürüm Notları

## v0.1.0 (2027-01-02)

İlk herkese açık Linux sürümü (`linux/amd64`, glibc 2.35+). Hazır paketler GitHub Releases'ta, Docker imajı
`ghcr.io/bnsirius/kapi:0.1.0` adresinde yayımlandı. Bu notlar özellikleri, uyumluluk değişikliklerini ve
bilinen sınırlamaları kapsar.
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
  kartı eklendi.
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
- **Dağıtım:** `v0.1.0` Linux `x86_64` paketleri (`.deb`, `.rpm`, `.AppImage`, `desktop.tar.gz`,
  `linux.tar.gz`) GitHub Releases'ta ve Docker imajı `ghcr.io/bnsirius/kapi:0.1.0` adresinde yayımlandı;
  Arch Linux AUR (`kapi` / `kapi-bin`) paket dosyaları depoda hazır ve AUR yayını bekliyor.
  [Paketleme ve yayın rehberi](PAKETLEME.md).
- **Müzik scrobble:** ListenBrainz uyumlu alma ucu kodda bulunur. Panel kurulumu ve genişletilmiş
  istemci desteği 1.0 sonrasına planlandı.
