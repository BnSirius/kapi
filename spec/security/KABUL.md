# Güvenlik kabul matrisi

Türkçe | [English](#english)

Her güvenlik düzeltmesi için: değişmez, Rust fazı ve altın vaka referansı. Bir Rust fazı, kendi satırlarındaki
**değişmez** korunmadan ve ilgili vakalar birebir geçmeden kabul edilmez.
Altın vakalar [../golden/README.md](../golden/README.md) biçimindedir; `id`
ön ekleri dosya adıdır (`spec/golden/<faz>/<id>.json`). Hiçbir kayıt gerçek veri
içermez.

**Dürüst boşluk işareti:** "Altın yok" bir düzeltmenin altın sette kanıtlanmadığı
anlamına gelir; Rust fazı o değişmezi kendi yazılı testiyle
kanıtlamak zorundadır. Boşluklar sonda toplanmıştır.

| # | Düzeltme | Değişmez | Rust fazı | Altın vakalar |
| --- | --- | --- | --- | --- |
| F01 | SSE iptal / oturum ömrü | Jeton iptali, çıkış, boşta ve mutlak oturum süresi dolması **o oturumun** açık akışını kapatır; diğer akışlar yaşar; sonraki HTTP 401. | R4 | Altın yok (canlı akış). Yan kanıt: `r4-revoked-token`, `r4-lock-and-reopen`, `r4-locked-*` |
| F02 | Yeni saklamama kuralı sonrası now | Eşleşen kural now yuvasını temizler; HTTP/overview/yeni hello `now` sızdırmaz. Pause sırasında gelen yazı reddedilir. | R2, R3, R4 | `r2-f02-now-cleared`, `r2-pause-blocks-then-never-store-clears-now`, `r2-never-store-{app,artist,domain,game,show,title}`, `r4-now-*`, `r4-pause-*` |
| F03 | Startup cihaz açma tekrarı elle kilidi geri almaz | Elle `lock`, parola ile açma, kapanış bekleyen startup yeniden denemesini iptal eder; yetki kullanıcı kararı olmadan sürmez. | R1 (cihaz yuvası), R4 (yaşam döngüsü), R7 (servis) | Altın yok. Yan kanıt: `r4-lock-and-reopen`, `r4-unlock-limiter` |
| F04 | Tray doğrulanmamış yerel peer'e admin jeton göndermez | Kimlik kanıtı (`/v1/identity` kanıtı) geçmeden bearer **asla** gönderilmez; tekrar oynatılan/yanlış kanıt reddedilir; loopback dışı ve belirsiz URL reddedilir. | R7 (Rust tray) | Altın yok (masaüstü kabuğu) |
| F05 | Timeline iş bütçesi | Owner dışı okuma: en çok 4.096 aday satır, 2 000 000 SQL VM talimatı, sayfa ≤ 500; public tek eşzamanlı + token bucket (4, 1/s); `achievement` public'te çıkarılır; bütçe aşımı sabit hata, kısmi öğe/imleç yok. | R3, R4 | `r4-timeline-*`, `r4-public-*-timeline`, `r4-bad-cursor`, `r4-bad-limit`. Bütçe tükenmesi için altın yok |
| F06 | Hardcover `source_title` gizleme/saklamama | Yalnız Hardcover `read` olayında string `meta.source_title`, saklamama (alt dize) ve görünüm kuralı (tam eşitlik, normalize) adayıdır; eşleşen kural olayı HTTP/public/SSE'den çıkarır, kimlik/başlık/zaman korunur. | R2, R3, R5 | `r2-f06-source-title`, `r3-11-hide-title`, `r5-hardcover-library-scan-and-dedup` |
| F07 | Steam saklamama durum yazıları | Oyun adı `game` ve `title` kuralından geçer; engellenen oyunun baseline/kuyruk kaydı tutulmaz; kural kalkınca ilk gözlem yeni baseline olur, yapay süre olayı doğmaz; diğer oyunun deltası korunur. | R2, R5 | `r5-steam-f07-never-store-game-rebaseline`, `r5-steam-f07-never-store-title-rebaseline`, `r2-never-store-game`, `r2-never-store-title` |
| F08 | Sandbox kaynak bağlama sembolik bağ | Üst düzey kaynak girişi `O_PATH\|O_NOFOLLOW` ile açılır, tür doğrulanır, bağlama `--ro-bind-fd` ile; sembolik bağ reddedilir; yol tabanlı geri dönüş yok. | Rust'a taşınmaz (geliştirme aracı); R0/H iskelet doğrulaması | Altın yok (ürün davranışı değil) |
| F09 | Kaynak yanıt bütçesi | Tüm kaynaklarda `Accept-Encoding: identity`; başka içerik kodlaması gövde okunmadan reddedilir (gzip bombası dahil); ham bayt sınırı kopyalamadan önce; yanlış/eksik `Content-Length` sınırı aşamaz; her yolda gövde kapanır. | R5 | `r5-<kaynak>-budget-*` (7 kaynak × 11 = 77, ayrıca `r5-lastfm-pagination-budget-resume`: bad-length ×2, declared-oversize, encoding ×5, gzip-bomb, malformed-json, overflow-without-length) |
| F10 | Pause/saklamama sonrası eski SSE hello | Ingest/pause/yeni kural gizlilik nesli ilerletir (DB mutex altında); hello öncesi, dönüşümde ve kodlama sonrası nesil denetlenir; privacy bildirimi aboneleri kapatır, kuyruğu boşaltır; ACK yalnız bariyer tamamlanınca; sıradan now güncellemesi nesli bozmaz. | R4 | Altın yok (canlı akış). Tetikleyiciler: `r2-pause-*`, `r2-never-store-*` |

## Diğer güvenlik ve gizlilik değişmezleri

| Konu | Değişmez | Rust fazı | Altın vakalar |
| --- | --- | --- | --- |
| Scope / jeton ayrımı | `read`, `control`, `admin`, özel görünümlü jeton; yetkisiz 401/403; iptal edilmiş jeton reddedilir | R4 | `r4-*-{none,read,control,admin,private}`, `r4-revoked-token` |
| Kilitli kasa | Kilitliyken veri uçları aynı kapalı yanıtı verir; sağlık dışında bilgi yok | R1, R4 | `r4-locked-*`, `r4-health-unlocked`, `r4-public-locked-*` |
| Host / panel koruması | Yabancı `Host` ve CSRF'siz panel oturumu reddedilir; IPv6/port ana makine biçimleri doğru ayrışır | R4 | `r4-foreign-host-*`, `r4-ipv6-and-port-host`, `r4-panel-session-csrf`, `r4-panel-html` |
| Kilit açma sınırlayıcı | Başarısız açma denemeleri hız sınırlıdır | R4 | `r4-unlock-limiter` |
| Public politika | Kapalıyken yanıt yok; açıkken yalnız izinli türler; geçerli bearer public yanıtı genişletmez | R3, R4 | `r4-public-*`, `r3-01-public` |
| Görünüm süzme / Unicode | İzin listesi + gizleme kuralları, NFKC + Türkçe casefold (İ/ı/ＩＮＣＩ), cihaz adı gizleme | R3 | `r3-*`, `r2-usage-case-fold-and-bounds` |
| Sahiplik devri sır sızdırmaz | `release` çıktısında token/refresh/bilinmeyen alan yok; sahte hedef/imleç reddedilir; yeniden claim reddedilir | R2 | `r2-checkpoint-*`, `r2-handoff-*`, `r2-handoff-rejections` |
| Özet işi iptali ve sınırlar | Parçalı iş, cache, iptal; hatalı yıl/ay/limit reddi | R6 (+R4) | `r4-summary-*`, `r6-*` |
| Kaynak hata sözleşmesi | 401/403/418/429/5xx/yönlendirme/ağ hatası → sabit neden, `Retry-After`, sızıntısız durum | R5 | `r5-<kaynak>-http-*`, `r5-<kaynak>-wire-failure` |

## Kapsam boşlukları (bilinçli)

* **Canlı SSE (F01, F10):** altın format istek/yanıt çiftidir; zamanlama ve
  eşzamanlılık içeren akış davranışı kodlanmadı. Rust R4 bu iki satırı kendi
  eşzamanlılık testiyle kanıtlar.
* **F03, F04 (başlangıç yeniden denemesi, tray kimliği):** süreç/masaüstü
  katmanı; R1/R7'de port testi gerekir.
* **F05 bütçe tükenmesi:** 4.096 satır / SQL VM sınırı için büyük yapay veri
  ve sayaç gerekir; yalnız normal/public sayfalama vakaları var.
* **F08:** ürün çekirdeğinin parçası değil.
* **R1 (kasa/kripto) ve R7 (geçiş):** altın vaka yok; R1 kabulü dondurulmuş
  yapay kasa çapraz-açma, R7 kullanıcı onayıdır.
* R5 vakaları sahte `MockTransport` yanıtlarıdır; gerçek sağlayıcı şema
  kayması kapsam dışıdır. Medya zenginleştirme (TMDB/MB/CAA) ve Hyprland soketi
  kapsanmadı.

---

## English

### Overview

This security acceptance matrix maps each core security invariant (`F01`–`F10` plus general privacy/auth invariants) to its Rust implementation phase and its corresponding synthetic fixtures in [../golden/README.md](../golden/README.md). Items marked as having no golden fixture (such as live concurrent SSE streams, desktop startup retry, and tray identity proof) must be proven by dedicated Rust integration and concurrency tests.

### Core Security Invariants (`F01`–`F10`)

- **F01 — SSE revocation & session expiry:** Revoking a token, logging out, or hitting idle/absolute session timeouts closes that principal's SSE streams immediately while keeping other streams alive; subsequent HTTP requests return `401`.
- **F02 — Never-store clears `now`:** Adding a matching never-store rule clears the affected `now` slot and prevents leakage via HTTP, overview, or new SSE `hello` frames; writes during pause are rejected.
- **F03 — Manual lock cancels startup device unlock:** Explicit lock, passphrase unlock, or shutdown cancels pending startup keyring unlock retries.
- **F04 — Tray identity verification:** The desktop tray/shell never sends local control credentials until `/v1/identity` HMAC proof succeeds; non-loopback or ambiguous URLs are rejected.
- **F05 — Timeline work budget:** Non-owner reads cap at 4,096 candidate rows, 2,000,000 SQLite VM steps, and page size ≤ 500; public timeline enforces 1 concurrent request + token bucket (burst 4, 1/s) and strips `achievement` events; budget exhaustion returns a fixed `422` error with no partial items.
- **F06 — Hardcover `source_title` filtering:** `meta.source_title` participates in both never-store (substring) and view hide rules (normalized exact match) across HTTP, public, and SSE outputs.
- **F07 — Steam never-store rebaselining:** Blocked games do not retain baseline/queue state; removing a rule establishes a fresh baseline without synthesizing artificial playtime deltas.
- **F08 — Sandbox symlink safety:** The isolated runner opens top-level source mounts with `O_PATH|O_NOFOLLOW` and binds via `--ro-bind-fd`, rejecting symlinks.
- **F09 — Source response budgets:** Upstream source fetchers send `Accept-Encoding: identity`, reject unexpected content encodings (including gzip bombs) before reading the body, enforce raw byte caps regardless of `Content-Length`, and always close response bodies.
- **F10 — Privacy generation & SSE ACK barrier:** Pause, new never-store rules, device rename, and source data deletion increment the privacy generation under the DB mutex, close active SSE streams, and hold the HTTP ACK until in-flight SSE writes finish.

Additional invariants in the matrix cover token/scope isolation, locked-vault opacity, Host/CSRF enforcement, unlock rate limiting, public view isolation, Unicode NFKC + Turkish casefold normalization, secret-free ownership handoff, summary job cancellation/limits, and source error contracts.
