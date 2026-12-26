# Sürüm Notları

## v0.9.0-rc.1 (Sürüm Adayı)

Bu belge, Dalga 1–5 kapsamında eklenen özellikleri, uyumluluk notlarını ve bilinen sınırlamaları özetler.
Uç ayrıntıları ve şema tanımları için [API-SOZLESMESI.md](API-SOZLESMESI.md) ve
[spec/openapi/kapi.json](../spec/openapi/kapi.json) dosyalarına bakın.

### Değişen API Davranışları (Uyumluluk Notları)

- **Katı sorgu parametresi doğrulaması:** `GET /v1/timeline`, `GET /v1/media/events/{event_id}/detail` ve
  `GET /v1/reviews*` (ve `/public/reviews`) uçlarında bilinmeyen veya geçersiz sorgu parametreleri
  sessizce yok sayılmak yerine `400 QUERY_INVALID` ile reddedilir (yinelenen izinli parametrelerde son değer geçerlidir).
- **Eşleştirme `pair_id` bağlaması ve açık iptal (`POST /v1/sync/join-cancel`):**
  - `POST /v1/sync/invite` ve `POST /v1/sync/reject` uçları eşleştirme oturumunu `pair_id` ile bağlar.
  - Yeni `POST /v1/sync/join-cancel` ucu (`pair_id` zorunlu) katılan cihazdaki bekleyen eşleştirme denemesini
    açıkça iptal eder (`204`); eski veya uyuşmayan `pair_id` yeni denemeye dokunmaz ve `409` (`PAIR_UNKNOWN`,
    `PAIR_STATE` veya `PAIR_NO_JOIN`) döner.
- **Yalıtılmış `game_scrobble.write` token kapsamı:** `POST /v1/games/scrobble` ve
  `GET /v1/games/scrobble/validate` uçları yalnızca tek başına verilen `game_scrobble.write` kapsamıyla
  erişilebilir; `admin` dahil diğer kapsamlar veya çerez/yerel kontrol belirteçleri kabul edilmez.
- **`/v1/reviews*` varsayılanları ve `item_key` kuralları:**
  - İncelemelerde varsayılan görünürlük her zaman `private`'dır.
  - `item_key` yalnızca ASCII `[A-Za-z0-9._~:-]{1,128}` biçimini kabul eder (`.` ve `..` reddedilir).

### Yeni Özellikler (Dalga 1–5)

- **Yönetim panelinde tam İngilizce desteği:** `/panel` arayüzünde Türkçe ve İngilizce dil eşitliği tamamlandı.
- **Heroic ve Lutris yerel oyun toplayıcıları:** Heroic Games Launcher ve Lutris (`steam` runner'ı hariç)
  için salt-okunur, masaüstü-özel oyun süresi ve kütüphane toplayıcıları ile panel kartları eklendi.
- **RetroAchievements ve IGDB zenginleştirmesi:** Bulut tabanlı ve devredilebilir RetroAchievements oyun
  kaynağı ile IGDB oyun metadata'sı/kapak zenginleştirmesi (ve panel ayar kartları) eklendi.
- **`game_scrobble` itme ucu ve `kapi game-wrap`:** Harici oyun başlatıcıları ve kabuk betikleri için canlı
  `playing_now` ve kesin oturum gönderen `POST /v1/games/scrobble` ucu ile `kapi game-wrap` CLI
  sarmalayıcısı eklendi.
- **`kapi mcp` ve `kapi query`:** Görünüme bağlı, salt-okunur stdio MCP sunucusu (`kapi mcp`) ve JSONL
  çıktılı yerel kasa sorgu komutu (`kapi query`) eklendi.
- **Tek seferlik geçmiş içe aktarma (`kapi import`):** Spotify, Goodreads, StoryGraph, Letterboxd, Backloggd
  ve HowLongToBeat dışa aktarım dosyaları için çevrimdışı, idempotent içe aktarıcılar eklendi.
- **E2EE incelemeler ve sıfır-CDN `/reviews` vitrini:** Uçtan uca şifreli senkron (`review.set`) ile cihazlar
  arası eşlenen dizi/film/oyun incelemeleri, `/app/incelemeler` sayfası ve `public` görünümüne bağlı,
  sıfır-CDN/katı CSP'li `/reviews` herkese açık vitrini eklendi.
- **Scrob tarzı medya detay penceresi ve inceleme arşivi:** `/app` içinde dizi, film, bölüm, oyun veya
  kitaplara tıklandığında önbellekteki metadata/özeti (`GET /v1/media/events/{event_id}/detail`) ve kişisel
  geçmişi gösteren detay penceresi, elle `item_key` girmeden yerinde 1–10 puanlama/inceleme düzenleme ve
  `/app/incelemeler` arşivi eklendi.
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
- **Kitaplarda inceleme desteği yok:** Medya detay penceresi kitaplar (`read`) için yalnızca önbellekteki
  metadata ve kişisel okuma geçmişini gösterir (`review_target: null`); incelemeler ve 1–10 puanlama
  yalnızca dizi (`show`), film (`movie`) ve oyunları (`game`) kapsar.

---

### English Summary

**v0.9.0-rc.1 (Release Candidate)**

- **API compatibility notes:** Strict query validation (`400 QUERY_INVALID`) on timeline, media detail and
  reviews endpoints; `pair_id` binding on sync invite/reject plus `POST /v1/sync/join-cancel` (`409` on
  stale cancel); isolated `game_scrobble.write` token scope; `/v1/reviews*` defaults to `private` and
  enforces strict ASCII `item_key`.
- **Highlights (Waves 1–5):** Full English parity in `/panel`; read-only Heroic and Lutris local game
  collectors; RetroAchievements source and IGDB metadata/cover enrichment; `game_scrobble` intake API and
  `kapi game-wrap` CLI; view-scoped `kapi mcp` and `kapi query` CLI; offline `kapi import` (Spotify,
  Goodreads, StoryGraph, Letterboxd, Backloggd, HLTB); E2EE reviews, `/app/incelemeler` archive and
  zero-CDN `/reviews` showcase; Scrob-style media detail modal (`GET /v1/media/events/{event_id}/detail`)
  with in-place 1–10 rating/reviewing; explicit pairing cancel; offline read-only `kapi doctor`;
  isolated synthetic `kapi serve --demo --data-dir /tmp/kapi-demo --no-tray` preview mode.
- **Known limitations:** Linux-only; books are metadata/history-only in the detail modal (reviews cover shows, movies
  and games).
