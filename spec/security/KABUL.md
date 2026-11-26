# Güvenlik kabul matrisi (Rust yeniden yazımı için)

Python sürümü şartnamedir. Her güvenlik düzeltmesi için: değişmez, Python
testleri, Rust fazı ve altın vaka referansı. Bir Rust fazı, kendi satırlarındaki
**değişmez** korunmadan ve ilgili vakalar birebir geçmeden kabul edilmez.
Altın vakalar [../golden/README.md](../golden/README.md) biçimindedir; `id`
ön ekleri dosya adıdır (`spec/golden/<faz>/<id>.json`). Hiçbir kayıt gerçek veri
içermez.

**Dürüst boşluk işareti:** "Altın yok" bir düzeltmenin altın sette kanıtlanmadığı
anlamına gelir; Rust fazı o değişmezi kendi yazılı testiyle (Python testinin
portu) kanıtlamak zorundadır. Boşluklar sonda toplanmıştır.

| # | Düzeltme | Değişmez | Python testleri | Rust fazı | Altın vakalar |
| --- | --- | --- | --- | --- | --- |
| F01 | SSE iptal / oturum ömrü | Jeton iptali, çıkış, boşta ve mutlak oturum süresi dolması **o oturumun** açık akışını kapatır; diğer akışlar yaşar; sonraki HTTP 401. | `tests/api/test_stream.py`, `test_panel_stream.py`, `test_views_stream.py` | R4 | Altın yok (canlı akış). Yan kanıt: `r4-revoked-token`, `r4-lock-and-reopen`, `r4-locked-*` |
| F02 | Yeni saklamama kuralı sonrası now | Eşleşen kural now yuvasını temizler; HTTP/overview/yeni hello `now` sızdırmaz. Pause sırasında gelen yazı reddedilir. | `tests/store/test_ingest.py`, `tests/api/test_views_stream.py` | R2, R3, R4 | `r2-f02-now-cleared`, `r2-pause-blocks-then-never-store-clears-now`, `r2-never-store-{app,artist,domain,game,show,title}`, `r4-now-*`, `r4-pause-*` |
| F03 | Startup cihaz açma tekrarı elle kilidi geri almaz | Elle `lock`, parola ile açma, kapanış bekleyen startup yeniden denemesini iptal eder; yetki kullanıcı kararı olmadan sürmez. | `tests/api/test_device_startup.py` | R1 (cihaz yuvası), R4 (yaşam döngüsü), R7 (servis) | Altın yok. Yan kanıt: `r4-lock-and-reopen`, `r4-unlock-limiter` |
| F04 | Tray doğrulanmamış yerel peer'e admin jeton göndermez | Kimlik kanıtı (`/v1/identity` kanıtı) geçmeden bearer **asla** gönderilmez; tekrar oynatılan/yanlış kanıt reddedilir; loopback dışı ve belirsiz URL reddedilir. | `tests/tray/test_tray_identity.py`, `test_model.py`, `test_lifecycle.py` | R7 (Rust tray) | Altın yok (masaüstü kabuğu) |
| F05 | Timeline iş bütçesi | Owner dışı okuma: en çok 4.096 aday satır, 2 000 000 SQL VM talimatı, sayfa ≤ 500; public tek eşzamanlı + token bucket (4, 1/s); `achievement` public'te çıkarılır; bütçe aşımı sabit hata, kısmi öğe/imleç yok. | `tests/api/test_timeline_budget.py`, `tests/store/test_timeline_budget.py` | R3, R4 | `r4-timeline-*`, `r4-public-*-timeline`, `r4-bad-cursor`, `r4-bad-limit`. Bütçe tükenmesi için altın yok |
| F06 | Hardcover `source_title` gizleme/saklamama | Yalnız Hardcover `read` olayında string `meta.source_title`, saklamama (alt dize) ve görünüm kuralı (tam eşitlik, normalize) adayıdır; eşleşen kural olayı HTTP/public/SSE'den çıkarır, kimlik/başlık/zaman korunur. | `tests/api/test_f06_hardcover_privacy.py`, `tests/sources/test_hardcover.py` | R2, R3, R5 | `r2-f06-source-title`, `r3-11-hide-title`, `r5-hardcover-library-scan-and-dedup` |
| F07 | Steam saklamama durum yazıları | Oyun adı `game` ve `title` kuralından geçer; engellenen oyunun baseline/kuyruk kaydı tutulmaz; kural kalkınca ilk gözlem yeni baseline olur, yapay süre olayı doğmaz; diğer oyunun deltası korunur. | `tests/sources/test_steam.py` | R2, R5 | `r5-steam-f07-never-store-game-rebaseline`, `r5-steam-f07-never-store-title-rebaseline`, `r2-never-store-game`, `r2-never-store-title` |
| F08 | Sandbox kaynak bağlama sembolik bağ | Üst düzey kaynak girişi `O_PATH\|O_NOFOLLOW` ile açılır, tür doğrulanır, bağlama `--ro-bind-fd` ile; sembolik bağ reddedilir; yol tabanlı geri dönüş yok. | `tests/test_agent_safe_run.py`, `scripts/check-agent-isolation.py` | Rust'a taşınmaz (geliştirme aracı); R0/H iskelet doğrulaması | Altın yok (ürün davranışı değil) |
| F09 | Kaynak yanıt bütçesi | Tüm kaynaklarda `Accept-Encoding: identity`; başka içerik kodlaması gövde okunmadan reddedilir (gzip bombası dahil); ham bayt sınırı kopyalamadan önce; yanlış/eksik `Content-Length` sınırı aşamaz; her yolda gövde kapanır. | `tests/sources/test_http_limits.py` | R5 | `r5-<kaynak>-budget-*` (7 kaynak × 11 = 77, ayrıca `r5-lastfm-pagination-budget-resume`: bad-length ×2, declared-oversize, encoding ×5, gzip-bomb, malformed-json, overflow-without-length) |
| F10 | Pause/saklamama sonrası eski SSE hello | Ingest/pause/yeni kural gizlilik nesli ilerletir (DB mutex altında); hello öncesi, dönüşümde ve kodlama sonrası nesil denetlenir; privacy bildirimi aboneleri kapatır, kuyruğu boşaltır; ACK yalnız bariyer tamamlanınca; sıradan now güncellemesi nesli bozmaz. | `tests/api/test_f10_stream_privacy.py` | R4 | Altın yok (canlı akış). Tetikleyiciler: `r2-pause-*`, `r2-never-store-*` |

## Diğer güvenlik ve gizlilik değişmezleri

| Konu | Değişmez | Python testleri | Rust fazı | Altın vakalar |
| --- | --- | --- | --- | --- |
| Scope / jeton ayrımı | `read`, `control`, `admin`, özel görünümlü jeton; yetkisiz 401/403; iptal edilmiş jeton reddedilir | `tests/api/test_api.py`, `test_control_scope.py`, `test_identity.py` | R4 | `r4-*-{none,read,control,admin,private}`, `r4-revoked-token` |
| Kilitli kasa | Kilitliyken veri uçları aynı kapalı yanıtı verir; sağlık dışında bilgi yok | `tests/api/test_api.py` | R1, R4 | `r4-locked-*`, `r4-health-unlocked`, `r4-public-locked-*` |
| Host / panel koruması | Yabancı `Host` ve CSRF'siz panel oturumu reddedilir; IPv6/port ana makine biçimleri doğru ayrışır | `tests/api/test_panel_auth.py`, `test_panel_endpoints.py` | R4 | `r4-foreign-host-*`, `r4-ipv6-and-port-host`, `r4-panel-session-csrf`, `r4-panel-html` |
| Kilit açma sınırlayıcı | Başarısız açma denemeleri hız sınırlıdır | `tests/api/test_api.py` | R4 | `r4-unlock-limiter` |
| Public politika | Kapalıyken yanıt yok; açıkken yalnız izinli türler; geçerli bearer public yanıtı genişletmez | `tests/api/test_views.py` | R3, R4 | `r4-public-*`, `r3-01-public` |
| Görünüm süzme / Unicode | İzin listesi + gizleme kuralları, NFKC + Türkçe casefold (İ/ı/ＩＮＣＩ), cihaz adı gizleme | `tests/core/test_text.py`, `tests/store/test_ingest.py` | R3 | `r3-*`, `r2-usage-case-fold-and-bounds` |
| Sahiplik devri sır sızdırmaz | `release` çıktısında token/refresh/bilinmeyen alan yok; sahte hedef/imleç reddedilir; yeniden claim reddedilir | `tests/sources/test_ownership.py` | R2 | `r2-checkpoint-*`, `r2-handoff-*`, `r2-handoff-rejections` |
| Özet işi iptali ve sınırlar | 4.1 parçalı iş, cache, iptal; hatalı yıl/ay/limit reddi | `tests/api/test_summary_jobs.py`, `tests/store/test_summary_jobs.py` | R6 (+R4) | `r4-summary-*`, `r6-*` |
| Kaynak hata sözleşmesi | 401/403/418/429/5xx/yönlendirme/ağ hatası → sabit neden, `Retry-After`, sızıntısız durum | `tests/sources/test_*.py` | R5 | `r5-<kaynak>-http-*`, `r5-<kaynak>-wire-failure` |

## Kapsam boşlukları (bilinçli)

* **Canlı SSE (F01, F10):** altın format istek/yanıt çiftidir; zamanlama ve
  eşzamanlılık içeren akış davranışı kodlanmadı. Rust R4 bu iki satırı kendi
  eşzamanlılık testiyle (`test_f10_stream_privacy.py` portu) kanıtlar.
* **F03, F04 (başlangıç yeniden denemesi, tray kimliği):** süreç/masaüstü
  katmanı; R1/R7'de port testi gerekir.
* **F05 bütçe tükenmesi:** 4.096 satır / SQL VM sınırı için büyük yapay veri
  ve sayaç gerekir; yalnız normal/public sayfalama vakaları var.
* **F08:** ürün çekirdeğinin parçası değil.
* **R1 (kasa/kripto) ve R7 (geçiş):** altın vaka yok; R1 kabulü Python↔Rust
  yapay kasa çapraz-açma (YOL-HARITASI), R7 kullanıcı onayıdır.
* R5 vakaları sahte `MockTransport` yanıtlarıdır; gerçek sağlayıcı şema
  kayması kapsam dışıdır. Medya zenginleştirme (TMDB/MB/CAA) ve Hyprland soketi
  kapsanmadı.
