# kapi dış API sözleşmesi (Rust R4/R5 için)

> **Rust notu (18 Kasım 2026).** Rust sunucusu bu sözleşmeye uyar ve R4–R6'da karşılaştırmalı testlerle doğrulandı (`crates/kapi-api`; yönlendirici elle, hyper 1; 58 OpenAPI işlemi + panel sayfaları). Kaynak için `crates/kapi-api/src/` (`app.rs`, `handlers*.rs`, `sessions.rs`, `stream.rs`, `bus.rs`, `identity.rs`, `summary.rs`) bak. **Bilinçli sapmalar:** `/openapi.json` Rust'ta **404** (aşağıdaki G3 ilk öneride "açık" der); `Retry-After` yalnız IMF-fixdate biçimini kabul eder; `Content-Length` yalnız ASCII rakam biçiminde; sürüm `0.1.0`; görsel codec olmadığından Rust'ta poster/kapak saklanmaz (`/media/.../image` yalnız görsel varsa döner).

> **Makine-okunur şema (P.1).** [spec/openapi/kapi.json](../spec/openapi/kapi.json), Rust sunucusunun
> **güncel** OpenAPI 3.1 şemasıdır: yönlendiricideki 105 yöntem+yolun her biri için `operationId`, kimlik
> (`x-kapi-auth` + `security`), parametreler, istek gövdesi şeması ve sınırı (`x-kapi-body-limit`), başarılı yanıt
> şeması ve dönebilen hata durum kodları vardır; sonradan eklenen uçlar (senkron, hesap, scrobble, istatistik,
> keşif, görsel proxy, `/app`) dahildir. `spec/openapi/openapi.json` ilk sürümden **dondurulmuş** bir
> kanıt dosyasıdır ve artık güncellenmez (`/openapi.json` ucu sunulmaz). Yeni uç eklerken `kapi.json` da güncellenmezse
> `cargo test -p kapi-api --test integration contract` düşer (yönlendirici ↔ şema eşitliği, gövde sınırları, `$ref` bütünlüğü ve
> temsilî canlı yanıtların şemaya uyumu). Emin olunamayan alanlar `x-kapi-unverified: true` ile işaretlidir. Hata
> gövdesi tek `Error` şemasıdır (`{detail, code}`, P.2); ListenBrainz uyumlu uçlar `LbError`, HTTPS senkron alıcısı
> `SyncReject` (`{detail, code, expected_*?}`) kullanır. `spec/openapi/kapi.json` doğrudan tek kaynak olarak düzenlenir.
> Aşağıdaki bölümlerde bulunmayan Rust dönemi ayrıntıları için "Rust dönemi ekleri (P.1)" bölümüne bak.

Bu belge Rust sunucusunun **dışarıdan gözlenen** davranışını tanımlayan dış API
sözleşmesidir; panel, tray, CLI ve üçüncü taraf istemciler bu sözleşmeye göre çalışır.
Bir davranış burada yazılı değilse veya Rust kaynağıyla çelişiyorsa **güncel Rust
kaynağı geçerlidir** ve burası düzeltilir.

Üretim yöntemi: yalnız repo kaynakları, yapay (sentetik) geçici kasa ve süreç içi
taşıyıcı. Gerçek kasa, ActivityWatch, keyring, hesap, log, masaüstü soketi veya çalışan
kapi servisi **hiç** açılmadı/sorgulanmadı. Kanıt dosyaları:

| Dosya | İçerik |
|---|---|
| [spec/openapi/openapi.json](../spec/openapi/openapi.json) | İlk sürümün ürettiği ham OpenAPI 3.1 (deterministik, sıralı anahtar; dondurulmuş) |
| [spec/openapi/wire-models.json](../spec/openapi/wire-models.json) | OpenAPI'de görünmeyen veri modellerinin JSON Schema'sı (Event, NowState, kaynak ayarları…) |
| [spec/openapi/panel-assets.json](../spec/openapi/panel-assets.json) | Statik panelin 36 dosyası: URL, boyut, sha256, Content-Type |
| [spec/openapi/app-assets.json](../spec/openapi/app-assets.json) | `/app` için gömülen `app/dist` dosyaları (7.0.4; şimdilik yer tutucu): URL, boyut, sha256, Content-Type |

## İçindekiler

1. [Taşıma, adresler, genel kurallar](#1-taşıma-adresler-genel-kurallar)
2. [Kimlik türleri, scope ve görünüm bağlama](#2-kimlik-türleri-scope-ve-görünüm-bağlama)
3. [İstek sınırları, hız sınırları, kilit davranışı](#3-istek-sınırları-hız-sınırları-kilit-davranışı)
4. [Uç envanteri (tek tablo)](#4-uç-envanteri)
5. [Uç ayrıntıları](#5-uç-ayrıntıları)
6. [Hata kodu kataloğu](#6-hata-kodu-kataloğu)
7. [SSE `/v1/stream`](#7-sse-v1stream)
8. [Panel](#8-panel)
9. [Medya uçları](#9-medya-uçları)
10. [Özet işleri (200/202/409)](#10-özet-işleri)
11. [Cihaz ve kaynak sahipliği](#11-cihaz-ve-kaynak-sahipliği)
12. [Kaynaklar: ayarlar, bağlantı testi, Trakt yetkisi](#12-kaynaklar)
13. [Tray, yerel kontrol kanalı, CLI](#13-tray-yerel-kontrol-kanalı-cli)
14. [Ayarlar, ortam değişkenleri, varsayılanlar](#14-ayarlar-ortam-değişkenleri-varsayılanlar)
15. [Rust uygulayıcısı için davranış tuzakları](#15-rust-uygulayıcısı-için-davranış-tuzakları)
16. [Tutarsızlıklar ve karar noktaları](#16-tutarsızlıklar-ve-karar-noktaları)

---

## 1. Taşıma, adresler, genel kurallar

* **Protokol**: HTTP/1.1. TLS yok; uzak erişim için HTTPS reverse proxy gerekir
  (CLI loopback dışı `--host`'ta stderr'e uyarı basar). Çalıştırıcı ayarları: `access_log=False`,
  `log_level=warning`, `server_header=False`, **`proxy_headers=False`** (X-Forwarded-* yok sayılır).
* **Varsayılan adres**: `127.0.0.1:8765`. Yol öneki yok, `redirect_slashes=False`
  (`/v1/status/` → 404, ama `/panel` ve `/panel/` ikisi de panel). Etkileşimli API belge sayfaları kapalı;
  `/openapi.json` **açık** (bkz. G3).
* **Yöntemler**: Yalnızca tabloda yazılı yöntem vardır. Başka yöntem `405` +
  `{"detail":"yöntem desteklenmiyor"}` ve `Allow` başlığı. `HEAD` ve `OPTIONS` hiçbir uçta yoktur
  (`HEAD /health` → 405); CORS başlığı hiç gönderilmez, preflight yoktur. Bilinmeyen yol `404`
  `{"detail":"bulunamadı"}` (kilitliyken `503`, bkz. §3). **`/public/*` altında** yanlış yöntem,
  kasa kilitli/açık ve public görünüm kapalı/açık olsun, hep aynı `405` + `Allow: GET` olur;
  yöntem denetimi kilit ve görünüm denetiminden önce yapılır (kilit durumu sızmaz). Bilinmeyen
  `/public/*` yolu her durumda `404`.
* **Gövde/yanıt kodlaması**: JSON, UTF-8, `Content-Type: application/json`. İstek gövdesi
  olan uçlar `Content-Type: application/json` (parametreler `;` sonrası yok sayılır) ister,
  aksi `400`. Fazla alan (`extra="forbid"` modellerde) `400`. Katı tipler (`StrictStr`,
  `StrictInt`, `StrictBool`): `"5"` bir tamsayı yerine geçmez, `1` bir bool yerine geçmez.
* **Sorgu parametreleri metindir**: `limit`, `year`, `month` metin alınıp tamsayıya
  çevrilir (bkz. §15). Geçersiz değer `400`.
* **Zaman biçimleri (üç ayrı biçim vardır, birbirinin yerine kullanılamaz)**:
  1. Veri modelleri (`Event`, `NowState`, `SourceStatus.last_sync`, medya vb.):
     `YYYY-MM-DDTHH:MM:SS[.ffffff]Z`; mikrosaniye **yalnız sıfırdan farklıysa** yazılır.
  2. Depolama/kullanım/imleç/duraklatma (`usage[].hour`, `status.kapi.paused_until`, imleç içeriği):
     `YYYY-MM-DDTHH:MM:SS.ffffffZ` (**her zaman** 6 hane mikrosaniye).
  3. `GET /v1/tokens` (`created_at`, `last_used_at`, `revoked_at`): `datetime` çıktısı,
     `YYYY-MM-DDTHH:MM:SS[.ffffff]+00:00` (mikrosaniye yalnız ≠0 ise; `Z` değil).
  Girdi zamanları (`start`, `end`) **saat dilimli** olmalıdır; saat dilimsiz → `400`.
* **Her yanıtta (hata, SSE, statik dahil)** `Cache-Control: no-store`,
  `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer` bulunur; uygulama aynı adlı
  başlığı ezer. `/panel` ve `/panel/*` yollarına ek olarak `Content-Security-Policy` ve
  `X-Frame-Options: DENY` eklenir (bkz. §8). **`/v1/panel/*` JSON uçlarına CSP eklenmez.**
* **Gizlilik**: İstek/yanıt gövdeleri, tokenlar ve parolalar günlüğe yazılmaz; ham istisna
  metni istemciye çıkmaz (`500` → sabit `{"detail":"işlem tamamlanamadı"}`; `/public/*` altında
  her iç hata `404`/`bulunamadı`).
* **Hata gövdesi**: her zaman `{"detail": "<sabit Türkçe metin>"}`; **`error` alanı yoktur**
  (bkz. §6, G1).

## 2. Kimlik türleri, scope ve görünüm bağlama

### 2.1 Kimlik türleri

| Kısaltma | Tür | Nasıl sunulur | Etkin scope | Görünüm |
|---|---|---|---|---|
| **B** | Bearer token | `Authorization: Bearer kapi_<43 karakter>` (toplam 48; sha256 ile aranır, düz metin saklanmaz) | token'ın `scopes` | token'ın `view` (varsayılan `owner`) |
| **L** | Yerel kontrol (loopback) | `Authorization: Bearer kapi_local_<43 karakter>` (§13.2) | yalnız `control` | `owner` |
| **C** | Panel çerezi | `kapi_session` çerezi + (GET dışı) CSRF çifti (§8.3) | `admin` | `owner` |
| **P** | Public | kimlik yok; yalnız `/public/*` | — | yerleşik `public` görünümü |
| **A0** | Anonim | kimlik yok | — | — |

Kurallar (`authorize`, bu sırayla):

1. Kilitliyse `503` (middleware zaten yakalar).
2. `Authorization` başlığı **varsa** yalnız o değerlendirilir; çerez yok sayılır (bearer + çerez
   birlikte gelirse bearer belirler ve CSRF aranmaz). Başlık yinelenmişse, bölünce tam iki parça
   (`bearer`, token; şema adı büyük/küçük harf duyarsız) vermiyorsa veya token bilinmiyor/iptalse:
   `401` + `WWW-Authenticate: Bearer`.
   Önce L kimliği sabit zamanlı karşılaştırılır, sonra token deposu.
3. Başlık yoksa ve `kapi_session` çerezi varsa Host denetimi (`400`), oturum aranır, GET dışında
   CSRF denetlenir (`403`). Oturum yoksa `401`.
4. Hiçbiri yoksa `401` + `WWW-Authenticate: Bearer`.
5. Scope yetmezse `403`. `admin` her scope'u karşılar (`allows`: `scope in scopes or "admin" in scopes`).
6. Token son kullanımı (`last_used_at`) en çok dakikada bir güncellenir.

`401` gövdesi `yetkisiz erişim` (`/v1/unlock`'ta `kilit açılamadı`); `403` `erişim reddedildi`.

### 2.2 Scope'lar

`admin`, `read`, `control`, `scrobble.write` (S.3, §5.8) ve `game_scrobble.write` (§5.8a; `kapi-store` `tokens::SCOPES`).
Token oluştururken sunucu yalnız bu beş değeri kabul eder (CLI `--scope`, `POST /v1/tokens`, panel). Eski `ingest`
scope'u hiçbir ucu açmadığı için kaldırıldı (G4, K17); gerçek bir veri yazma ucu gelince yeniden eklenir.

| Scope | Açtığı uçlar |
|---|---|
| `read` | `/v1/now`, `/v1/timeline`, `/v1/usage`, `/v1/status`, `/v1/stream`, `/v1/productivity*`, `/v1/summary*`, `/v1/panel/overview`, `/v1/media/events/*` (GET), `/v1/image/events/*` (GET), `/v1/image/discover/*` (GET), `/v1/discover/*` (GET; takip listesi dahil), `/v1/titles/*` (GET), `/v1/reviews*` (GET) |
| `control` | `/v1/lock`, `/v1/pause`, `/v1/resume`, `/v1/status` (yalnız bunlar; `read` değildir: `/v1/now` ve `/v1/stream` `403`) |
| `admin` | yukarıdakilerin tümü + `/v1/sources*`, `/v1/tokens*`, `/v1/rules`, `/v1/views*`, `/v1/device`, `/v1/media` yönetimi, `/v1/reviews/*` (`PUT`/`DELETE`) |
| `scrobble.write` | yalnız `/apis/listenbrainz/1/*` (§5.8). **`admin` bunu kapsamaz** (`TokenInfo::has_explicit`) ve bu scope başka hiçbir ucu açmaz. Yalnız tek başına verilebilir: başka bir kapsamla birlikte oluşturma isteği reddedilir |
| `game_scrobble.write` | yalnız `/v1/games/scrobble` ve `/v1/games/scrobble/validate` (§5.8a). **`admin` bunu kapsamaz** (`TokenInfo::has_explicit`) ve bu scope başka hiçbir ucu açmaz. Yalnız tek başına verilebilir: başka bir kapsamla birlikte oluşturma isteği reddedilir |

### 2.3 Görünüm (view) bağlama

Her okuma ucu yanıtı, çağıranın **bağlı olduğu görünümle** süzer. Görünüm token'da (`view`)
saklanır; çerez oturumu her zaman `owner`'dır. İstemci görünüm seçemez: sorgu parametresi,
`Authorization`, çerez veya yol ile `public` seçilemez; `/public/*` her zaman `public`
görünümünü kullanır (`read_view`).

* Görünüm alanları: `event_types`, `now_slots`, `usage_kinds`, `rules` (gizleme),
  `show_device_names`, `enabled`, `builtin`, `revision`. Yerleşik: `owner` (hepsi açık, kural
  eklenemez/silinemez/düzenlenemez, cihaz adı gösterir) ve `public` (**varsayılan kapalı**).
* Token'ın görünümü silinmiş/devre dışıysa okuma uçları `403` (`view_for`); `/public/*` `404`.
* `status`: `owner` olmayan görünüm yalnız `{"kapi": {...}, "sources": {}}` görür
  (`filtered_status`). `now`: görünümde olmayan slotlar `null`, gizleme kuralıyla eşleşen
  slot `null`. `timeline`: `event_types` dışındaki ve kuralla gizlenen olaylar sayfadan
  **çıkarılır** (imleç yalnız dönen olaydan türer). `public` görünümünde `achievement` her zaman gizli.
* Gizleme kuralı eşleşmesi: kural değeri ve olay alanı `normalize()` edilir (NFKC → casefold →
  `ı`→`i` → `i̇`→`i` → boşlukları teke indir) ve **tam eşitlik** aranır; `[gizlendi]` gibi
  işaretçi yoktur. Kural alanları: `artist`, `title`, `show`, `app`,
  `domain`, `game`.
* Cihaz adı: `show_device_names` açıksa olay ve kullanım yanıtlarına `device_name` eklenir.

### 2.4 CORS (yalnız `/public/*`, 6.8)

Varsayılan: **CORS yok** (`OPTIONS` bugünkü gibi `405`; hiçbir yanıtta `Access-Control-*` ya da
`Vary: Origin` yok). Sunucuya allowlist verilirse (`--public-cors-origin`, `KAPI_PUBLIC_CORS_ORIGINS`,
`public_cors_origins`):

* Yalnız `/public/*` yolları etkilenir; `/v1/*`, `/app`, `/panel`, `/health` ve diğerleri
  başlık almaz. Origin tam eşleşir (`scheme://host[:port]`, yol yok); `*` ve `null` verilemez.
* `GET` yanıtı (200 ve hata yanıtları: 400 Host, 404, 405, 422, 429 dahil), tek bir `Origin`
  başlığı allowlist'teki bir değerle birebir eşleşirse `Access-Control-Allow-Origin: <aynı origin>`
  ve `Access-Control-Expose-Headers: Retry-After` taşır. Allowlist boş değilken **her** `/public/*`
  yanıtı `Vary: Origin` taşır. `Access-Control-Allow-Credentials` ve
  `Access-Control-Allow-Private-Network` hiçbir koşulda gönderilmez.
* Ön kontrol (`OPTIONS /public/…`, `Origin` + `Access-Control-Request-Method` ile): izinli origin,
  yöntem tam `GET` ve istek başlıkları boş ya da yalnız `Accept`, `Accept-Language`,
  `Content-Language` ise `204` (`Allow-Origin`, `Allow-Methods: GET`, `Max-Age: 600`, varsa
  istenen güvenli başlıkların yankısı). Diğer her durum (başka origin, başka yöntem, özel başlık,
  `Access-Control-Request-Private-Network`) CORS başlığı olmadan sabit `405` `Allow: GET` olur.
  Ön kontrol yalnız istek başlıklarından yanıtlanır: kasaya dokunmaz, kabul kovası harcamaz,
  kilit/public durumunu ayırt ettirmez; yalnız Host allowlist'i (`400`) uygulanır. `HEAD` yoktur.
* CORS Host denetimini, kabul kovalarını ya da "kilitli/kapalı → `404`" eşitliğini değiştirmez.

## 3. İstek sınırları, hız sınırları, kilit davranışı

### 3.1 Middleware sırası (Rust'ta aynı sıra korunmalı)

1. **Güvenlik başlıkları** yanıtın başladığı her noktada eklenir.
2. **Host denetimi** (yalnız `/panel*`, `/v1/panel/*`, `/public/*` ve çerezle kimlik doğrulayan,
   `Authorization`'sız istekler): tam bir `Host` başlığı, izinli ad (`127.0.0.1`, `localhost`,
   `[::1]`; küçük harfe çevrilir), isteğe bağlı ≤5 haneli ASCII rakam port (0–65535). Aksi `400`
   `geçersiz istek`. **Bearer ile `/v1/*` çağrılarında Host denetlenmez.**
3. **Public timeline/usage kabulü** (`GET /public/timeline`, `GET /public/usage`; her biri kendi
   kovasından): süreç genelinde jeton kovası (patlama 4, saniyede 1 jeton) + aynı anda tek istek.
   Reddedilince, `public` görünümü kapalı/kilitli ise `404`, değilse `429` + `Retry-After: 1`.
4. **Kilit**: kilitliyken `/health`, `/v1/identity`, `/v1/unlock`, `/v1/panel/login`,
   `/v1/panel/logout`, `/v1/panel/session` ve `/panel*` dışındaki **her** yol — bilinmeyen
   yollar ve `/openapi.json` dahil — `503` `{"detail":"kapi kilitli"}`; `/public/*` kilitliyken
   `404`.
5. **Medya okuma kabulü** (yol `/media/events/` içeren GET, `/v1/image/events/*` GET ve `/v1/image/discover/*` GET; aynı kova): süreç genelinde kova (patlama 32,
   saniyede 8) + en çok 4 eşzamanlı. Reddedilince `429` + `Retry-After: 1`; `public` yolunda
   görünüm kapalı/kilitliyse `404`. Kabul kimlik doğrulamadan **önce** yapılır.
6. **Gövde sınırı** (aşağıdaki tablo). Sıra: `Content-Length` geçersiz/negatif → `400`; sınırı
   aşıyor → `413` (gövde okunmadan); `Content-Type` JSON değil → `400` (istisna: gövdesiz
   `POST /v1/resume` ve `POST /v1/sources/*/test`, `Content-Length: 0` ve `Transfer-Encoding`
   yokken tip aranmaz); gövde parça parça okunur, birikmiş bayt sınırı aşarsa `413`; istemci
   koparsa sessizce çıkılır.
7. **İlke değiştiren çağrıların ACK bariyeri** (§7.5): POST/PUT/PATCH/DELETE ile `/v1/device`,
   `/v1/views`, `/v1/views/*`, `/v1/tokens`, `/v1/tokens/*`, `/v1/lock`, `/v1/pause`,
   `/v1/rules`, `/v1/panel/login`, `/v1/panel/logout`.
8. Yakalanan her iç hata → `500`/`işlem tamamlanamadı` (`/public/*`: `404`/`bulunamadı`).

### 3.2 Gövde boyut sınırları (bayt)

| Yol / yöntem | Sınır |
|---|---|
| `POST /v1/identity` | 256 |
| `POST /v1/unlock`, `POST /v1/panel/login`, `POST /v1/setup`, `POST /v1/setup/resume` | 4 096 |
| `POST /v1/app/setup-login`, `POST /v1/setup/device-key`, `POST /v1/setup/finish`, `POST /v1/device/key`, `PUT /v1/update` | 256 |
| `PUT /v1/setup/wizard` | 1 024 |
| `PUT /v1/media/config` | 8 192 |
| `POST /v1/media/tmdb/test`, `POST /v1/media/igdb/test`, `POST /v1/media/events/{id}/enrich` | 256 |
| `PUT /v1/reviews/{kind}/{item_key}` | 65 536 (64 KiB) |
| `POST /v1/sync/invite`, `POST /v1/sync/reject`, `POST /v1/sync/join-cancel` | 512 |
| `POST /v1/pause`, `POST /v1/resume`, `PUT /v1/sources/{name}` | 16 384 |
| `POST,DELETE /v1/tokens`, `POST,DELETE /v1/rules` | 16 384 |
| `POST,PUT /v1/views`, `/v1/views/{id}`; `POST,DELETE /v1/views/{id}/rules` | 16 384 (`DELETE /v1/views/{id}` gövdesiz, sınır yok) |
| `POST /v1/sources/{name}/test` | 2 048 |
| `PUT /v1/device` | 1 024 |
| `POST /v1/sources/{name}/release` | 1 024 |
| `POST /v1/sources/{name}/claim` | 2 000 000 |
| `POST /apis/listenbrainz/1/submit-listens` | 2 097 152 (2 MiB); `single`/`playing_now` için ayrıca 16 384, tek dinleme 10 240 (§5.8) |
| `POST /v1/games/scrobble` | 262 144 (256 KiB; `import` en çok 100 oturum, §5.8a) |
| Diğer (örn. `POST /v1/lock`, `POST /v1/sources/trakt/auth`, `DELETE /v1/tokens/{id}`) | sınır yok, gövde okunmaz/yok sayılır |

### 3.3 Hız sınırları ve eşzamanlılık

| Sınır | Değer | Aşılınca |
|---|---|---|
| Parola denemesi (`/v1/unlock`, `/v1/panel/login`; ortak sayaç) | istemci başına 5 başarısızlık / 15 dk (900 sn kayan pencere; IPv4 tam adres, IPv6 /64 öneki); panel sınırlayıcısında tüm istemciler toplam 200 (scrobble sınırlayıcısında 20) | `429` `çok fazla deneme`, `Retry-After: <sn>` (en az 1) |
| `GET /public/timeline` | patlama 4, 1/sn, eşzamanlı 1 | `429`/`Retry-After: 1` |
| `GET /public/usage` | patlama 4, 1/sn, eşzamanlı 1 (timeline'dan ayrı kova) | `429`/`Retry-After: 1` |
| `GET …/media/events/*`, `GET /v1/image/events/*`, `GET /v1/image/discover/*` | patlama 32, 8/sn, eşzamanlı 4 (ortak kova) | `429`/`Retry-After: 1` |
| Görsel proxy: dış sunucuya eşzamanlı çekim | 4 (süreç geneli; önbellek isabeti hakkı harcamaz) | `429`/`Retry-After: 1` |
| SSE `/v1/stream` | kimlik (token id veya oturum) başına 4 eşzamanlı | `429` (`Retry-After` yok) |
| `POST /v1/sources/{name}/test` | kaynak adı başına 3 sn (süreç geneli, kimliğe bağlı değil) | `429` `Retry-After: 3` |
| Medya işleri (`tmdb/test`, `igdb/test`, `enrich`) | patlama 4, 1/sn, eşzamanlı 1 (süreç geneli) | `429` `Retry-After: 1` |
| Özet çalışması | tek işçi (kuyruk yok); en çok 4 canlı iş | `429` `Retry-After: 1` |
| `POST /apis/listenbrainz/1/submit-listens` (kimliği doğrulanmış) | patlama 30, 2/sn, eşzamanlı 4 (süreç geneli) | `429` `Retry-After: 1` (LB gövdesi) |
| `POST /v1/games/scrobble` (kimliği doğrulanmış) | patlama 30, 2/sn, eşzamanlı 4 (süreç geneli); başarısız kimlik denemeleri için ayrı IP sınırlayıcısı | `429` `Retry-After: 1` |
| Sorgu bütçesi (timeline/usage/özet/üretkenlik) | bkz. §5 | `422` |

### 3.4 Kilit davranışı özeti

* `GET /health` kilitliyken `200` (`locked:true`).
* Kilitliyken `/v1/*` (yukarıdaki istisnalar hariç) `503` `kapi kilitli`; kilit açıkken bile
  `POST /v1/lock` tekrarı yoktur (kilitliyken `503`).
* Kilit, canlı SSE akışlarını son çerçeve `event: locked` ile kapatır (§7).
* `POST /v1/unlock` kilit açıkken de parolayı doğrular (G6, 6.9 V11 ile değişti): doğru `204`, yanlış `401` ve sayaca yazılır. Uç Host izin listesine tabidir.
* Panel statik dosyaları kilitliyken de sunulur.

## 4. Uç envanteri

**Kimlik** sütunu: B bearer, L yerel kontrol, C panel çerezi, P public, A0 anonim (bkz. §2.1).
**Gövde** = boyut sınırı (§3.2). **Başarı** = durum kodu. Tüm kimlikli uçlar ek olarak kilitliyken
`503`, kimliksiz `401`, scope yetersizse `403` döner (aşağıda yeniden yazılmaz). Her satırın
ayrıntısı §5'te, gruplanmış ve test referanslıdır. OpenAPI'de **bulunmayan** uçlar `*` ile işaretlidir.

| # | Yöntem ve yol | Kimlik | Scope | Görünüm | Gövde | Başarı |
|---|---|---|---|---|---|---|
| 1 | `GET /health` | A0 | — | — | — | 200 |
| 2 | `POST /v1/identity` | A0 | — | — | 256 | 200 |
| 3 | `POST /v1/unlock` | A0 | — | — | 4096 | 204 |
| 4 | `POST /v1/lock` | B,L,C | control | — | — | 204 |
| 5 | `GET /v1/status` | B,L,C | read\|control | token | — | 200 |
| 6 | `GET /v1/stream` | B,C | read | token | — | 200 SSE |
| 7 | `POST /v1/pause` | B,L,C | control | — | 16K | 204 |
| 8 | `POST /v1/resume` | B,L,C | control | — | 16K | 204 |
| 9 | `GET /v1/now` | B,C | read | token | — | 200 |
| 10 | `GET /public/now` | P | — | public | — | 200 |
| 11 | `GET /v1/timeline` | B,C | read | token | — | 200 |
| 12 | `GET /public/timeline` | P | — | public | — | 200 |
| 13 | `GET /v1/usage` | B,C | read | token | — | 200 |
| 14 | `GET /public/usage` | P | — | public | — | 200 |
| 15 | `GET /v1/productivity` | B,C | read | token | — | 200 |
| 16 | `GET /v1/productivity/worklog` | B,C | read | token | — | 200 |
| 17 | `GET /v1/summary` | B,C | read | token | — | 200 / 202 |
| 18 | `GET /v1/summary/jobs/{id}` | B,C | read | token | — | 200 / 202 |
| 19 | `DELETE /v1/summary/jobs/{id}` | B,C | read | token | — | 204 |
| 20 | `GET /v1/media/events/{event_id}` | B,C | read | token | — | 200 |
| 20a | `GET /v1/media/events/{event_id}/detail` | B,C | read | token | — | 200 |
| 21 | `GET /v1/media/events/{event_id}/image` | B,C | read | token | — | 200 `image/jpeg` |
| 22 | `GET /public/media/events/{event_id}` | P | — | public | — | 200 |
| 23 | `GET /public/media/events/{event_id}/image` | P | — | public | — | 200 `image/jpeg` |
| 24 | `GET /v1/media/config` | B,C | admin+owner görünümü | — | — | 200 |
| 25 | `PUT /v1/media/config` | B,C | admin+owner görünümü | — | 8192 | 200 |
| 26 | `DELETE /v1/media/tmdb/token` | B,C | admin+owner görünümü | — | — | 204 |
| 27 | `POST /v1/media/tmdb/test` | B,C | admin+owner görünümü | — | 256 | 200 |
| 28 | `POST /v1/media/events/{event_id}/enrich` | B,C | admin+owner görünümü | — | 256 | 200 |
| 29 | `GET /v1/sources` | B,C | admin | — | — | 200 |
| 30 | `GET /v1/sources/{name}` | B,C | admin | — | — | 200 |
| 31 | `PUT /v1/sources/{name}` | B,C | admin | — | 16K | 200 |
| 32 | `DELETE /v1/sources/{name}/data` | B,C | admin | — | — | 200 |
| 33 | `POST /v1/sources/{name}/test` | B,C | admin | — | 2048 | 200 |
| 34 | `GET /v1/sources/trakt/auth` | B,C | admin | — | — | 200 |
| 35 | `POST /v1/sources/trakt/auth` | B,C | admin | — | — | 200 |
| 36 | `DELETE /v1/sources/trakt/auth` | B,C | admin | — | — | 200 |
| 37 | `GET /v1/sources/{name}/handoff` | B,C | admin+owner görünümü | — | — | 200 |
| 38 | `POST /v1/sources/{name}/release` | B,C | admin+owner görünümü | — | 1024 | 200 |
| 39 | `POST /v1/sources/{name}/claim` | B,C | admin+owner görünümü | — | 2M | 200 |
| 40 | `GET /v1/device` | B,C | admin+owner görünümü | — | — | 200 |
| 41 | `PUT /v1/device` | B,C | admin+owner görünümü | — | 1024 | 200 |
| 42 | `GET /v1/tokens` | B,C | admin | — | — | 200 |
| 43 | `POST /v1/tokens` | B,C | admin | — | 16K | 201 |
| 44 | `DELETE /v1/tokens/{id}` | B,C | admin | — | — | 204 |
| 45 | `GET /v1/rules` | B,C | admin | — | — | 200 |
| 46 | `POST /v1/rules` | B,C | admin | — | 16K | 201 |
| 47 | `DELETE /v1/rules` | B,C | admin | — | 16K | 204 |
| 48 | `GET /v1/views` | B,C | admin | — | — | 200 |
| 49 | `POST /v1/views` | B,C | admin | — | 16K | 201 |
| 50 | `GET /v1/views/{id}` | B,C | admin | — | — | 200 |
| 51 | `PUT /v1/views/{id}` | B,C | admin | — | 16K | 200 |
| 52 | `DELETE /v1/views/{id}` | B,C | admin | — | — | 204 |
| 53 | `POST /v1/views/{id}/rules` | B,C | admin | — | 16K | 201 |
| 54 | `DELETE /v1/views/{id}/rules` | B,C | admin | — | 16K | 204 |
| 55 | `POST /v1/panel/login` | A0 (Host denetimli) | — | — | 4096 | 204 |
| 56 | `POST /v1/panel/logout` | C veya B(admin) veya A0 | — | — | — | 204 |
| 57 | `GET /v1/panel/session` | A0/C (Host denetimli) | — | — | — | 200 |
| 58 | `GET /v1/panel/overview` | B,C | read | token | — | 200 |
| 59\* | `GET /openapi.json` | A0 (Host denetimsiz) | — | — | — | 200 |
| 60\* | `GET /panel`, `GET /panel/` | A0 (Host denetimli) | — | — | — | 200 `text/html` |
| 61\* | `GET /panel/assets/{path}` | A0 (Host denetimli) | — | — | — | 200 / 206 |
| İ1\* | `GET /v1/stats/summary` | B,C | read | token | — | 200 / 202 |
| İ2\* | `GET /v1/stats/detail/{section}` | B,C | read | token | — | 200 / 202 |
| İ3\* | `GET /v1/stats/series` | B,C | read | token | — | 200 / 202 |
| İ4\* | `GET /v1/stats/top` | B,C | read | token | — | 200 / 202 |
| İ5\* | `GET /v1/wrapped/{year}` | B,C | read | token | — | 200 / 202 (bkz. WRAPPED.md) |
| İ5b\* | `GET /v1/wrapped/{year}/monthly-top` | B,C | read | token | — | 200 / 202 (K19, bkz. WRAPPED.md) |
| İ5c\* | `GET /v1/wrapped/{year}/day-parts` | B,C | read | token | — | 200 / 202 (K19, bkz. WRAPPED.md) |
| İ5d\* | `GET /v1/wrapped/{year}/busiest-days` | B,C | read | token | — | 200 / 202 (K19, bkz. WRAPPED.md) |
| İ5e\* | `GET /v1/wrapped/{year}/genres` | B,C | read | token | — | 200 / 202 (K19, bkz. WRAPPED.md) |
| G1\* | `GET /v1/image/events/{event_id}` | B,C | read | token | — | 200 `image/jpeg\|png\|webp\|gif` |
| G2\* | `GET /v1/image/discover/{kind}/{tmdb_id}` | B,C | read | token | — | 200 `image/jpeg\|png\|webp\|gif` |
| K1\* | `GET /v1/discover/continue` | B,C | read | token | — | 200 |
| K2\* | `GET /v1/discover/calendar` | B,C | read | token | — | 200 |
| K3\* | `GET /v1/discover/recommendations` | B,C | read | token | — | 200 |
| K4\* | `GET /v1/discover/similar` | B,C | read | token | — | 200 |
| K5\* | `GET /v1/discover/follows` | B,C | read | token | — | 200 |
| K6\* | `PUT /v1/discover/follows/{kind}/{tmdb_id}` | B,C; yerel `/app` oturumu | admin+owner görünümü | — | 1024 (gövde isteğe bağlı) | 200 |
| K7\* | `DELETE /v1/discover/follows/{kind}/{tmdb_id}` | B,C; yerel `/app` oturumu | admin+owner görünümü | — | — | 200 |
| K8\* | `GET /v1/titles/{kind}/{tmdb_id}` | B,C | read | token | — | 200 |
| Ku1\* | `GET /v1/setup` | A0 (Host denetimli) | — | — | — | 200 / 404 (yalnız kurulum kipinde var) |
| Ku2\* | `POST /v1/setup` | A0 (Host denetimli); masaüstü sihirbazında kurulum oturumu | — | — | 4096 | 200 / 404 (yalnız kurulum kipinde var) |
| Ku3\* | `POST /v1/setup/resume` | kurulum oturumu | — | — | 4096 | 200 / 404 (yalnız masaüstü sihirbazı) |
| Ku4\* | `GET /v1/setup/environment` | kurulum oturumu | — | — | — | 200 / 404 (yalnız masaüstü sihirbazı) |
| Ku5\* | `POST /v1/setup/device-key` | kurulum oturumu | — | — | 256 | 200 / 404 (yalnız masaüstü sihirbazı) |
| Ku6\* | `GET`, `PUT /v1/setup/wizard` | kurulum oturumu | — | — | 1024 | 200 / 404 (yalnız masaüstü sihirbazı) |
| Ku7\* | `POST /v1/setup/finish` | kurulum oturumu | — | — | 256 | 200 / 404 (yalnız masaüstü sihirbazı) |
| Ku8\* | `POST /v1/app/setup-login` | yerel denetim kimliği | — | — | 256 | 200 / 404 (yalnız masaüstü sihirbazı) |
| Ku9\* | `GET`, `POST /v1/device/key` | B,C | admin | owner | 256 | 200 (7.4d onarım) |
| Gu1\* | `GET`, `PUT /v1/update` | B,C | admin | owner | 256 (`PUT`) | 200 / 404 (güncelleme hizmeti yok) |
| Gu2\* | `POST /v1/update/check` | B,C | admin | owner | — | 200 / 404 / 409 `UPDATE_DISABLED` / 429 + `Retry-After` |
| Dk1\* | `GET /v1/changes` | B,C | read | token | — | 200 / 400 `QUERY_INVALID` / 409 `CURSOR_EXPIRED` |
| Wh1\* | `GET /v1/webhooks` | B,C | admin | owner | — | 200 (secret dönmez) |
| Wh2\* | `POST /v1/webhooks` | B,C | admin | owner | 16384 | 201 (secret yalnız burada 1 kez döner) |
| Wh3\* | `DELETE /v1/webhooks/{id}` | B,C | admin | owner | — | 204 / 404 |
| Sy1\* | `GET /v1/system/health` | B,C | admin | owner | — | 200 (kişisel içerik/sır yok) / 404 |
| Sy2\* | `GET /v1/system/storage` | B,C | admin | owner | — | 200 / 404 |
| Sy3\* | `GET /v1/system/jobs` | B,C | admin | owner | — | 200 (kişisel içerik yok) / 404 |
| Sy4\* | `GET /v1/system/metrics` | B,C | admin | owner | — | 200 (kişisel içerik/sır yok) / 404 |
| Yd1\* | `GET /v1/backups` | B,C | admin | owner | — | 200 / 404 |
| Yd2\* | `POST /v1/backups` | B,C | admin | owner (parola) | 1024 | 200 / 409 / 404 |
| Yd3\* | `POST /v1/backups/{id}/verify` | B,C | admin | owner (parola) | 256 | 200 / 400 / 404 / 422 |

OpenAPI'deki işlem sayısı **58** (`spec/openapi/openapi.json`, 45 farklı yol); tablo 1–58 bunlardır.
Şema dışı kalan üç satır (59–61) toplam **4 kayıtlı rota** ekler: `/openapi.json` (`GET`
ve `HEAD` kaydedilir), `/panel`, `/panel/` ve `/panel/assets/{path:path}`. Böylece uygulama toplam
**62 kayıtlı rota** içerir (`inventory.json: registered_routes`); gerçek davranışta `HEAD /openapi.json`
da `GET` ile aynı yanıtı verir, ayrıca bkz. G3.

## 5. Uç ayrıntıları

Ortak: hata gövdesi `{"detail": …}`; "422" yalnız sorgu bütçesi aşımıdır (§6); doğrulama hataları
`400`. "Kilit" satırı her uçta `503` (anılmaz).

### 5.1 Yaşam döngüsü ve kimlik

**`GET /health`** — kilitli/değil her zaman `200`:
`{"status":"ok"}` (V5: anonim çağırana sürüm ve kilit durumu verilmez; kilit durumu
`GET /v1/panel/session` ve `GET /v1/status` ile okunur. Tray hem bu en küçük biçimi hem eski üç
anahtarlı biçimi kabul eder; fazla anahtar tray'i `unverified` yapar).

**`POST /v1/identity`** — gövde `{"nonce": "<43 karakter base64url, dolgusuz>"}` (`[A-Za-z0-9_-]`,
tam 43; çözülünce 32 bayt ve yeniden kodlanınca aynı olmalı). Yanıt `200 {"proof":
base64url(HMAC-SHA256(secret, "kapi-identity-v1" ‖ nonce[32] ‖ port[2, big-endian]))}`.
Hatalar: `400` (nonce biçimi; `HTTPException(400)`), `503` (kimlik sırrı yok: runtime dizini
yok/güvensiz; detay metni `kapi kilitli` — yanıltıcı, G6). Kilit gerekmez.

**`POST /v1/unlock`** — `{"password": str}` (başka alan `400`). `204`; kilit zaten açıksa da parola
doğrulanır (V11): doğru parola `204`, yanlış `401`. Yanlış parola `401` `kilit açılamadı` (başarısızlık IP sayacına yazılır).
Sayaç doluysa `429` + `Retry-After`. Parola dışı açılış hataları sayaca yazılmaz: `409`
`{"detail":"Kasa eski bir kapi sürümüyle oluşturulmuş; bu sürüm açamıyor. Parolan doğru olabilir.","code":"VAULT_KEYFILE_OLD"}`
(anahtar dosyası eski biçimde; dosya parola işinden önce okunduğu için parola kestirimi sağlamaz) ve `503`
`{"detail":"Kasa açılamadı (parola sorunu değil). Kayıtlara bak.","code":"VAULT_OPEN_FAILED"}`. Aynı iki yanıt
`POST /v1/panel/login` ve `POST /v1/setup/resume` için de geçerlidir. Başarıyla açılınca runner başlar, `startup_device_unlock_allowed`
kapanır. Panel ile aynı kilit/yaşam döngüsü mutex'i kullanılır (seri).

**`POST /v1/lock`** — gövde yok sayılır. `204`; tüm panel oturumları silinir, SSE akışları
`locked` ile kapanır, runner durur, kasa kilitlenir. Kullanıcı isteğiyle kilit, açılış cihaz
kilit açma iznini kalıcı iptal eder. Kilitliyken `503`.

### 5.2 Durum ve denetim

**`GET /v1/status`** (read veya control):
```json
{"kapi":{"locked":false,"paused":false,"paused_until":null,"version":"0.0.1"},
 "sources":{"<ad>":{ /* SourceStatus */ }}}
```
`paused_until` mikrosaniyeli `Z` metni veya `null` (süresiz). `owner` olmayan görünümde
`sources` `{}`. `SourceStatus`: `name`, `enabled`, `state` (`off|ok|degraded|unreachable|error`),
`last_sync` (zaman veya `null`), `reason` (makine kodu, §6.3) veya `null`, `watchers`
(`{ad: {…}}`), `handover` (aşağıda), bkz. `wire-models.json`.

`handover` (K17, 23 Kasım 2026): toplayıcı kaynakların durumunda her zaman bulunur. Müzik
kaynaklarında (`lastfm`, `listenbrainz`, `scrobble`, `maloja`, `koito`) **bu kaynak hariç** diğer müzik
kaynakları içinde son dinlemesi en yeni olanı verir: `{"source": "<ad>", "last_event_at": <zaman>}`
(`last_sync` ile aynı biçim: `Z` ekli ISO metni); hiçbirinde dinleme yoksa `null`. Müzik dışı
kaynaklarda her zaman `null`. Sunucu rolünde yerel toplayıcıların sabit durumunda (`reason:
"server_role"`) alan yoktur. Sorgu kaynak başına tek indeks bakışıdır (`events_source_type_time`);
kaynağın açık/kapalı olması fark etmez, saklı olaylara bakılır. Arayüz bunu kaynak değiştirirken "eski kaynak
en son şu zamana kadar veri verdi, çift sayım olabilir" uyarısı ve `previous_source` önerisi için kullanır.

**`POST /v1/pause`** — `{"minutes": 1..1440 | null}` (alan **zorunlu**; `null` = ben açana kadar;
`0`, `1441`, bool, metin → `400`). `204`; toplamayı durdurur, "şimdi" durumunu temizler, duraklatma
aralığındaki üretkenlik günlerini siler, gizlilik nesli artar ve **tüm SSE akışları kapanır**
(§7.4), durum yayımlanır.

**`POST /v1/resume`** — gövde yok veya bir JSON nesnesi (içeriği yok sayılır); nesne olmayan JSON
`400`. `204`; duraklatmayı kaldırır, durum yayımlanır (SSE kapatılmaz).

### 5.3 Anlık durum, zaman çizelgesi, kullanım

**`GET /v1/now`**, **`GET /public/now`** → `NowState` (görünümle süzülmüş):
```json
{"listening":{"title","artist","album?","since"}|null,
 "watching":{"title","episode?","since","type?","show?","season?","episode_number?","started_at?","expires_at?"}|null,
 "app":{"name","since"}|null,"game":{"name","since"}|null,"updated_at":"…Z"}
```
(`wire-models.json: NowState`).

**`GET /public/timeline` olay biçimi (beyaz liste projeksiyonu, 24 Kasım 2026).** `/v1/timeline` olayının
yalnız `id`, `kind`, `type`, `source`, `title`, `subtitle`, `started_at`, `duration_s`, `meta` ve
görünüm izin veriyorsa `device_name` alanları döner. **`device_id` ve `dedup_key` public yanıtta hiç
yoktur** (`dedup_key` Last.fm/Steam gibi kaynaklarda hesap özeti taşır). `meta` olay türüne göre
beyaz listeden süzülür: `listen` → `artist`, `album`; `watch` → `type`, `show`, `season`, `episode`,
`episode_title`, `year`, `genres`; `rating` → `watch` alanları + `rating`; `read` → `status`, `rating`,
`rating_scale`; `game` → `game`, `appid`, `estimated`. Değerler düz metin (≤300 karakter), tamsayı,
mantıksal ya da kısa metin listesi olmalıdır; bilinmeyen anahtar, hesap/kullanıcı adı, profil URL'si,
sağlayıcı/iç kimlikler (`trakt_id`, `tmdb_id`, `hardcover_*`, `mbid`) ve ham yük düşer. Şema:
OpenAPI `PublicEvent` / `PublicTimelinePage`. `GET /public/media/events/{id}` meta yanıtı da yalnız
görüntüleme alanlarını (`status`, `provider`, `kind`, `genres`, `overview`, `show_overview`, `tagline`,
`episode_name`, `seasons_count`, `episodes_count`, `release_year`, `developer`, `duration_s`,
`duration_scope`, `image*`, `attribution`, `reason`, `image`) taşır; `poster_path`, `release_mbid`
gibi sağlayıcı alanları düşer. `/v1/*` (owner ve kişisel görünümler) değişmedi. `/public/now` zaten
yalnız yazılı slot alanlarını taşır.

**`image_event` (yalnız `GET /v1/now`).** `listening`, `watching` ve `game` nesnelerine isteğe bağlı `image_event`
(string) eklenir: slotla eşleşen, **görünümün izin verdiği** (`event_allowed`) en yeni kayıtlı olayın kimliği
(`/v1/image/events/{id}` ile kullanılır, bkz. §5.10); eşleşen yoksa alan yoktur. `app` slotunda yoktur.
`/public/now`, `/v1/panel/overview` ve SSE `now`/`hello` çerçeveleri **değişmez** (saklanan `NowState` biçimi).
Eşleşme (metinler `normalize`: NFKC + casefold + boşluk sadeleştirme): `listening` → `listen` olayı, sanatçısı
(`meta.artist`, yoksa `subtitle`) eşit **ve** slotta albüm varsa `meta.album` eşit, albüm yoksa olay başlığı = parça;
`watching` → slotta `show` varsa (ya da `type=episode` ise başlık) `watch` olayı `meta.type` ∈ {show, episode} ve dizi
adı (`meta.show` → `subtitle` → başlık) eşit, aksi halde `meta.type=movie` ve başlık eşit; `game` → `game` olayı,
başlığı = oyun adı (slot appid taşımaz). Sıralama `started_at` sonra id azalan; seçim süzgeçten sonra olduğundan gizli
olay asla seçilmez (eşleşen tek olay gizliyse alan yoktur). Maliyet: türün en yeni en çok 200 olayı (50'lik sayfalar,
`events_type_time`), ilk eşleşmede durur; boş slotta sorgu yok. OpenAPI: `NowStateImages` (yalnız `/v1/now`).

**`GET /v1/timeline`**, **`GET /public/timeline`** — sorgu:

| Parametre | Kural |
|---|---|
| `start`, `end` | saat dilimli ISO-8601 (`datetime.fromisoformat`); ikisi varsa `start < end`; biri saat dilimsiz/bozuk → `400` |
| `type` | virgülle ayrılmış `EventType` listesi (`listen,watch,read,game,achievement,rating,work`); bilinmeyen/boş eleman → `400` |
| `limit` | tamsayı metni, 1…500, varsayılan `"50"` |
| `cursor` | opak; ≤8192 karakter, base64url (dolgusuz) → JSON `{"started_at","id","v":1}` tam bu üç anahtar, `started_at` mikrosaniyeli kanonik `Z` olmalı |

Yanıt `200 {"items":[Event+device_name?…], "next_cursor": str|null}`; sıralama `started_at DESC, id DESC`
(`start` dahil, `end` hariç; kaynak: `queries.timeline`); `Event` alanları `wire-models.json`. Sayfa başına satır tarama bütçesi
4096 satır / 2 000 000 SQLite adımı; aşılınca `422` `Sorgu bütçesi aşıldı; tarih aralığını daralt.`

**`GET /v1/usage`**, **`GET /public/usage`**:

| Parametre | Kural |
|---|---|
| `start`, `end` | saat dilimli ISO; varsayılan: bugün 00:00 – yarın 00:00 (kasa/`?tz=` saat dilimi, varsayılan UTC); `start<end` ve aralık ≤ 366 gün |
| `kind` | `app` veya `domain` (yoksa ikisi) |
| `group` | `total` (varsayılan) veya `hour` |
| `limit` | 1…500, varsayılan 50 (yalnız `total`'da uygulanır) |
| `device_id` | 1…128 karakter, denetim karakteri yok; filtre |

`total`: `[{"kind","name","seconds"}]` (saniye azalan, sonra `kind`, ad anahtarı). `hour`:
`[{"hour":"…Z(6 hane)","kind","name","seconds"}]`. Cihaz adı gösteren görünümde ve `device_id`
verilmişse her öğeye `device_name`. Kilitli/geçersiz → `400`/`404` kuralları yukarıdaki gibi.

**`GET /v1/panel/overview`** (read): `{"status": <status süzülmüş>, "now": <NowState>,
"today":{"apps":[{kind,name,seconds}≤10],"domains":[…≤10]}}` (bugün: kasa/`?tz=` saat diliminde).

### 5.4 Üretkenlik (Super Productivity anlık görüntüleri)

* **`GET /v1/productivity?limit=1..100(50)&cursor=`** → `{"items":[ProductivityTask…],"next_cursor"}`.
  Duraklatılmışken her öğede `is_current=false`. Görünümde `work` olay türü yoksa `{"items":[],"next_cursor":null}`.
* **`GET /v1/productivity/worklog?start=YYYY-MM-DD&end=YYYY-MM-DD&limit=1..100(50)&cursor=`** →
  `{"items":[ProductivityDay…],"next_cursor"}`; `start`/`end` **zorunlu**, katı `date.isoformat()`
  biçimi, `1 ≤ (end-start).days ≤ 366` (`end` hariç). Eksik/bozuk → `400`.
* Gizleme: `title`, `project_title`, `parent_title` kuralla eşleşen kayıtlar çıkarılır.
* Bütçe aşımı `422`. Model alanları: `wire-models.json: ProductivityTask/ProductivityDay`.

### 5.5 Token, saklamama kuralı, görünüm yönetimi

**Tokenlar** (admin)
* `GET /v1/tokens` → `[{"id","name","scopes":[sıralı],"view","created_at","last_used_at","revoked_at"}]`,
  ada göre sıralı, **iptal edilmişler dahil**; zaman biçimi §1 (3). Gizli değer yok.
* `POST /v1/tokens` `{"name":1..200 boşluk dışı karakter içeren,"scopes":[…dört değerden, ≥1],
  "view": 1..200 (varsayılan "owner")}` → `201 {"token":"kapi_…","id","name","view"}`; düz token
  **yalnız bu yanıtta** vardır. `view` mevcut **ve etkin** olmalı. Ad çakışması, bilinmeyen scope,
  bilinmeyen görünüm → `400`.
* `DELETE /v1/tokens/{id}` → `204`; yalnız tam `id` (ad çözümlemesi yok); yok veya zaten iptal → `404`.
  İptal, token'ın açık SSE akışlarını kapatır.

**Saklamama kuralları** (admin; ham veri depoya hiç yazılmaz)
* `GET /v1/rules` → `[{"field","value"}]` — `value` **normalize edilmiş** (§2.3), alan+değer sıralı.
* `POST /v1/rules` `{"field":<altı alan>,"value":str}` → `201` gövde `{}`; normalize sonrası
  boşsa `400`; eklenmişse veya "şimdi" durumunu sildiyse gizlilik nesli artar → SSE kapanır.
  Kural zaten varsa yine `201`.
* `DELETE /v1/rules` gövde `{"field","value"}` → `204`; yoksa `404`. (Silme gizlilik nesli artırmaz.)

**Görünümler** (admin) — `View.payload()`:
`{"id","name","event_types":[sıralı],"now_slots":[…],"usage_kinds":[…],"show_device_names":bool,
"enabled":bool,"builtin":bool,"rules":[{"field","value"}]}`.
* `GET /v1/views` → liste (`id` sıralı; `owner`, `public` dahil). `GET /v1/views/{id}` → tek; yok `404`.
* `POST /v1/views` `{"name":1..200,"event_types":[…=[]],"now_slots":[…=[listening,watching,app,game]],
  "usage_kinds":[…=[]],"show_device_names":bool=false}` → `201` görünüm. Değer kümeleri:
  `event_types` ⊂ EventType, `now_slots` ⊂ {listening,watching,app,game}, `usage_kinds` ⊂ {app,domain}.
* `PUT /v1/views/{id}` aynı alanlar (**hepsi zorunlu**: `name`,`event_types`,`now_slots`,`usage_kinds`)
  + `enabled: bool|null` (`null` = değiştirme), `show_device_names` (varsayılan false). `owner` →
  `409`. `public` güncellenebilir (açma/kapama burada: `enabled`).
* `DELETE /v1/views/{id}` → `204`; yerleşik veya aktif token'ı olan → `409`; yok `404`.
* `POST /v1/views/{id}/rules` `{"field","value"≤500 karakter}` → `201 {"field","value":<normalize>}`;
  `owner` → `409`; `DELETE` aynı gövdeyle `204`, yoksa `404`.
* Her görünüm değişikliği tüm SSE akışlarını kapatır (`views_changed`).

### 5.6 Cihaz (bkz. §11), kaynaklar (bkz. §12), medya (§9), özet (§10)

### 5.7 Senkron ve Hesap uçları (panel sayfaları; Rust'a özgü)

`kapi sync …`, `kapi password` ve `kapi recovery-key rotate` komutlarının HTTP karşılığı. Hepsi **owner görünümünde
`admin`** ister (panel oturumu veya admin token; çerezle yazma uçlarında CSRF). Gövde yalnız JSON nesnesi (`{}` bile
gönderilir), bilinmeyen anahtar `400`. Sırlar (davet, eşleştirme mesajları, kurtarma anahtarı, parola) yalnız gövdede
taşınır; URL'ye, loga ve hata metnine girmez. Her yanıt genel `Cache-Control: no-store` taşır. Hatalar sabittir:
`{"detail": <duruma ait sabit metin>, "code": "<SABİT_KOD>"}`; istek değeri asla geri yansımaz.

| Uç | Gövde (sınır) | Yanıt |
|---|---|---|
| `GET /v1/sync/status` | | `enabled` ve `instance_role` (`"server"`\|`"desktop"`, bu sürecin rolü; senkron grubu yokken de her durumda döner; diğer senkron uçlarının döndüğü durum nesnesinde de aynıdır); açıksa `worker_on, folder, fingerprint, device_id, owner, control_revision, key_epoch, devices[{device_id,name,role,status,is_self,fingerprint,left}], leave, leave_options, leave_requests, queue{head,sealed_through,published_through,records,bytes,privacy_blocked}, worker{scan_at,applied_total,error}, waits, halted, fork_revision, baseline, backfill, activitywatch_missing`; yalnız sunucu rolünde (VDS) ayrıca `relay{packets,bytes,disk_free_bytes,disk_total_bytes,near_full}` (K47: sakladığı üye paketleri ve veri dizininin diski; `near_full`: boş alan 2 GiB ya da %10'un altında; hiçbir veri silinmez; diğer rollerde alan yok); her durumda `pairing` (owner açık davet) ve `join` (bekleyen katılım) `{state,attempts}`\|null. `join` durumu `requested` iken ve davet süresi dolmamışsa `join` nesnesi ayrıca `request` (armorlu istek metni), `owner_fingerprint`, `sign_fingerprint`, `kx_fingerprint` alanlarını da içerir; bunlar sır değildir (yanıt owner-only ve `no-store`), böylece panel sayfa değişse de istek metnini yeniden gösterebilir. Anahtar yok. |
| `POST /v1/sync/enable` | `folder`, `recovery_key` (8 KiB) | Grup yoksa genesis (kurtarma anahtarı kanıtlanır; yanlışsa `RECOVERY_WRONG` + unlock limiter, 6.'da `429`); grup varsa yalnız klasörü ayarlayıp çalıştırıcıyı açar (anahtar gerekmez). Durum döner. |
| `POST /v1/sync/resume`, `/disable` | `{}` (256) | Çalıştırıcıyı sürdür/durdur; durum döner. |
| `PUT /v1/sync/folder` | `folder` (8 KiB) | Klasörü değiştirir (mutlak yol, sunucu makinesinde, `0700` oluşturulur). |
| `POST /v1/sync/invite` | `url?` (512) | `pair_id`, `invite`, `owner_fingerprint`, `expires_at` (unix sn); `url` verilmişse (panelin `location.origin` değeri) ek olarak `connect` (K59, aşağıda). |
| `POST /v1/sync/request` | `request` (16 KiB) | `pair_id, device_id, device_name, sign_fingerprint, kx_fingerprint` (yalnız açar, yetki vermez). |
| `POST /v1/sync/approve` | `pair_id`, `fingerprint` (1 KiB) | `offer`. Parmak izi yazılı olarak karşılaştırılır. |
| `POST /v1/sync/reject` | `pair_id?` (512) | `204`; `pair_id` verilirse yalnız o eşleştirmeyi reddeder (eski `pair_id` yeni denemeye dokunmaz, `409 PAIR_UNKNOWN` / `PAIR_STATE` / `PAIR_EXPIRED`); verilmezse/null ise mevcut canlı daveti reddeder (`409 PAIR_UNKNOWN` yoksa). |
| `POST /v1/sync/finalize` | `confirm` (380 KB) | `device_id, revision, complete`. |
| `POST /v1/sync/join` | `folder?, name?` + (`invite`, `fingerprint`) **ya da** `connect` (380 KB) | `pair_id`, `request, owner_fingerprint, sign_fingerprint, kx_fingerprint, folder`; `connect` ile ek olarak `auto: true` (K59). |
| `POST /v1/sync/join-cancel` | `pair_id` (512, zorunlu) | `204`; katılan cihazdaki bekleyen (`requested`\|`confirmed`) eşleştirme denemesini `failed` yapar, geçici anahtarı ve `sync.join_url` ayarını siler (kurulum oturumuna da açık). Eski/uyuşmayan `pair_id` yeni denemeye dokunmaz ve `409` (`PAIR_UNKNOWN` / `PAIR_STATE` / `PAIR_NO_JOIN`) döner. |
| `POST /v1/sync/join-confirm` | `offer` (380 KB) | `confirm`. |
| `POST /v1/sync/join-finish` | `complete` (380 KB) | `head_revision, key_epoch, reconciled_sources`. |
| `POST /v1/sync/join-step` | gövde yok ya da `{}` (256) | K59: otomatik katılımı bir adım ilerletir: `{"state": "waiting"}`, `{"state": "done", head_revision, key_epoch, reconciled_sources, push}` ya da `{"state": "failed", "code"}`. |
| `GET /v1/panel/onboarding`, `PUT` | `step`, `skipped?` (1 KiB) | K59: VDS panel sihirbazının kaldığı adım `{"step", "skipped"}`. |
| `POST /v1/sync/revoke` | `device_id` (1 KiB) | `revoked_device_id, revision, new_epoch, capsules[{device_id,name,capsule}]`. |
| `POST /v1/sync/leave` | `handoff?` (`{kaynak: cihaz}`), `release?` (`[kaynak]`), `force?` (4 KiB) | **Bu cihaz** gruptan ayrılır (K6b). `handed_off[{source,to_device_id}], released, leave{…}`. Ayrıntı: Rust dönemi ekleri 12. |
| `POST /v1/sync/leave-approve` | `device_id` (1 KiB) | Owner: `device_id, granted[{source,to_device_id}], taken_over[], revoked` (`/revoke` yanıtı ya da `null`). |
| `POST /v1/sync/capsule` | `device_id` (1 KiB) | `device_id, capsule` (güncel dönem). |
| `POST /v1/sync/capsule-install` | `capsule` (16 KiB) | `epoch, installed`. |
| `POST /v1/sync/grant-activitywatch` | `{}` | `granted` (eski gruplar için; owner değilse `PAIR_NOT_OWNER`). |
| `POST /v1/account/password` | `current`, `new` (4 KiB) | `204`. `new` en az 8 karakter (`ACCOUNT_PASSWORD_SHORT`); yanlış mevcut parola `ACCOUNT_PASSWORD_WRONG` + unlock limiter. Veri anahtarı (DEK) ve kurtarma anahtarı değişmez; isteği yapan panel oturumu sürer, diğer tüm panel oturumları kapanır (API tokenları etkilenmez). |
| `POST /v1/account/recovery-key` | `password` (4 KiB) | `{"recovery_key"}` (**yalnız bir kez**). Tek işlemde sync owner kök tohumu yeniden sarılır ve anahtar dosyasındaki recovery slotu değişir; eski anahtar çalışmaz. |

Kodlar: `PAIR_*`, `LEAVE_*`, `WAIT_CONTROL`, `CONTROL_DEVICE_NOT_ACTIVE` (store'dan), `SYNC_OFF` (409), `SYNC_INPUT`, `SYNC_FOLDER`,
`SYNC_FOLDER_MISSING` (409), `SYNC_FAILED`, `SYNC_QUEUE_FULL` (409), `RECOVERY_WRONG`, `ACCOUNT_PASSWORD_WRONG`,
`ACCOUNT_PASSWORD_SHORT`, `ACCOUNT_INPUT`. Yanlış parola/anahtar `401` değil `400` döner (panel `401`'de oturumu düşürür).
Cihaz anahtarı ve otomatik başlatma (`kapi device`, `kapi autostart`) bilerek panelde yoktur.

### 5.8 ListenBrainz uyumlu scrobble alma ucu (S.3; Rust'a özgü)

multi-scrobbler'ın ListenBrainz hedefi, Navidrome, Web Scrobbler, Pano Scrobbler ve Koito aktarımı kapi'ye
doğrudan dinleme yazabilsin diye ListenBrainz'in **protokolü** izlenir (kamusal belgeler; sunucu kodu
alınmadı). Panel kurulumu ve istemci rehberi 1.0 sonrasına planlandı. Taban adres
`<kapi>/apis/listenbrainz`.

* **Kimlik:** `Authorization: Token <kapi token>` (`Bearer` şeması da kabul). Token **açıkça** `scrobble.write`
  taşımalıdır; `admin`, çerez, yerel kontrol belirteci ve diğer scope'lar kabul edilmez. Token URL'de taşınmaz
  (`?token=` yok sayılır). Bu scope'lu token her `/v1/*` ucunda `403` alır.
* **Kaynak anahtarı:** alma ucu `scrobble` adlı bir müzik kaynağıdır. Varsayılan **kapalı**:
  `PUT /v1/sources/scrobble {"enabled":true}` (admin). Ayarlar: `enabled`(false), `username`(`kapi`; 1–64, `/ \ ? # %`
  ve kontrol karakteri yok; `validate-token` ve `user/<ad>/…` için sabit etiket, gerçek kimlik değil). Aynı anda tek
  müzik kaynağı kuralı geçerlidir (`lastfm`, `listenbrainz`, `scrobble`, `maloja`, `koito`). Kapalıyken veya kaynak başka cihazdaysa
  `403`. Alınan veriler yerel cihaz kimliğiyle yazılır, `ownership` kalıbına `is_local` ile bağlıdır.
* **Hata gövdesi** (bu yol önekinin tamamında, sınır katmanı hataları dahil): `{"code":<durum>,"error":"<metin>"}`.
  Metin sabit ya da yapıdan üretilir (`payload[3]: listened_at is required …`); gönderilen içerik veya sır yansımaz.

| Uç | Gövde | Yanıt |
|---|---|---|
| `POST /apis/listenbrainz/1/submit-listens` | `{"listen_type":"single"\|"playing_now"\|"import","payload":[…]}` (yalnız bu iki anahtar) | `200 {"status":"ok"}` |
| `GET /apis/listenbrainz/1/validate-token` | | geçerli: `200 {"code":200,"message":"Token valid.","valid":true,"user_name":<ad>}`; geçersiz/scope'suz: `200 {"code":200,"message":"Token invalid.","valid":false}`; başlık yok `400`; kaynak kapalıysa (geçerli token) `403` |
| `GET /apis/listenbrainz/1/user/<ad>/listens`, `…/playing-now` | | **Her zaman boş sayfa** (`{"payload":{"count":0,"listens":[],"user_id":<ad>}}`; `playing-now`'da `"playing_now":true`). multi-scrobbler yinelenen denetimi için çağırır; yazma-yalnız token geçmişi **okuyamaz**. `<ad>` ayarlı `username`'e eşit değilse `404` |

Doğrulama (hepsi `400`, aksi belirtilmedikçe; tek hata tüm isteği reddeder, kısmi yazım yok):

| Kural | Sınır |
|---|---|
| `single`, `playing_now` | tam 1 dinleme; gövde ≤ 16 384 bayt (aşım `413`) |
| `import` | 1–1000 dinleme (aşım `413`); gövde ≤ 2 MiB |
| tek dinleme | seri hale getirilmiş ≤ 10 240 bayt (aşım `413`) |
| `listened_at` | `single`/`import`'ta zorunlu tamsayı, 1 033 430 400 ≤ değer ≤ şimdi + 24 sa; `playing_now`'da **bulunmamalı** |
| `track_metadata.artist_name`, `track_name` | zorunlu metin; kontrol karakterleri boşluğa çevrilir, kırpılır, boş olamaz, ≤ 500 karakter |
| `release_name` | isteğe bağlı metin (≤ 500); `null` yok sayılır |
| `additional_info` | isteğe bağlı nesne; **saklanmaz**, yalnız `duration_ms`/`duration` okunur ve ListenBrainz biçiminde bu **parçanın uzunluğudur**, dinlenen süre değil (2 Aralık kullanıcı kararı): `playing_now` ömrü için kullanılır; `single`/`import`'ta dinleme **an olayı** kalır, uzunluk (1 sn–24 sa; aksi halde yok sayılır) yalnız `track_lengths` önbelleğine `source=client` ile yazılır ve özet/istatistikte **tahmini süre** (`estimated_count`) olur. Önbellekte bulunmuş bir uzunluk (MusicBrainz/Last.fm/önceki istemci) ezilmez, bulunamadı kaydı ezilir; yalnız gerçekten saklanan (duraklatma/kural/gelecek tarih nedeniyle atlanmayan) dinlemenin uzunluğu yazılır |
| diğer üst düzey anahtar | reddedilir; dinleme düzeyindeki ek anahtarlar (`inserted_at`, `user_name` …) yok sayılır |

Veri: `single`/`import` dinlemeleri mevcut müzik olay şekliyle yazılır (`type=listen`, `kind=instant` (istemci `duration_ms`/`duration` gönderse bile; süre bilinen süre olmaz), `source=scrobble`,
başlık=parça, `subtitle`=sanatçı, `meta{artist,album}`). Tekilleştirme anahtarı `sha256([listened_at, sanatçı, parça])`
(albüm dahil değil): aynı dinleme tekrarında çift kayıt oluşmaz, ilk yazılan kalır. Duraklatma, "saklama" kuralları ve
24 saatten ileri tarih diğer kaynaklarla aynı biçimde sessizce `skipped` olur (yanıt yine `ok`). `playing_now`
**saklanmaz**: `/v1/now` `listening` alanına (`source=scrobble`) yazılır, parça uzunluğu kadar (30 sn–30 dk, yoksa
5 dk) sonra süreç içi zamanlayıcıyla silinir; kilit/yeniden başlatmada silinir.

Senkron: `scrobble` diğer bulut kaynakları gibi `ownership::SOURCES` / `TRANSFERABLE` ve senkron kaynak listelerindedir
(`source_owners` satırı migration 16'da tohumlanır; olaylar `event.put` ile `artist,album` anahtarlarıyla senkronlanır;
devir imleci boştur). Alma ucu yalnız kaynağın sahibi olan cihazda kabul eder; sahibi başka cihazsa `403`
(`Scrobbles are collected on another device.`). Senkron grubu `scrobble`'dan önce kurulmuşsa sahip cihazın worker'ı
eksik kaynağın `initial` devrini otomatik verir.

### 5.8a Oyun scrobble alma ucu (`game_scrobble`; Rust'a özgü)

Harici oyun başlatıcıları (Lutris, Heroic, Steam özel başlatma seçenekleri), eklentiler veya `kapi game-wrap` CLI
sarmalayıcısı canlı oyun durumunu ve kesin oyun oturumlarını doğrudan kapi'ye itebilsin diye sunulur.

* **Kimlik:** `Authorization: Bearer <kapi token>` veya `Authorization: Token <kapi token>`. Token **açıkça**
  `game_scrobble.write` taşımalıdır (`admin`, çerez, yerel kontrol belirteci ve diğer scope'lar kabul edilmez).
  Token URL'de taşınmaz (`?token=` sorgusu `400 QUERY_INVALID` ile reddedilir). Bu scope'lu token diğer tüm API
  uçlarında `403` alır. Başarısız kimlik denemeleri ayrı IP sınırlayıcısından geçer (`429`).
* **Kaynak anahtarı:** `game_scrobble` adlı itme kaynağıdır (`TRANSFERABLE`, müzik kaynaklarından bağımsızdır; Steam
  veya diğer oyun kaynaklarıyla birlikte açık kalabilir). Varsayılan **kapalı**: `PUT /v1/sources/game_scrobble
  {"enabled":true}` (admin). Ayarlar: `enabled` (`false`), `now_ttl_seconds` (`60..=43200`, varsayılan `7200`),
  `poll_seconds` (`15..=3600` kabul edilir ama etkisizdir). `POST /v1/games/scrobble` kaynağın etkin ve bu cihaza
  ait (`ownership::is_local`) olmasını ister, aksi `403`.
* **Kabul kapısı ve sınırlar:** gövde sınırı **262 144 bayt (256 KiB)**, `additionalProperties: false`; kimlik ve
  kaynak kontrolü gövde okunmadan önce yapılır (`preauth`), kabul kovası patlama 30 / saniyede 2 / eşzamanlı 4 (`429`).

| Uç | Gövde / Sorgu | Yanıt |
|---|---|---|
| `POST /v1/games/scrobble` | `kind`: `"playing_now"` \| `"stopped"` \| `"session"` \| `"import"` | `200 {"status": "ok"}` |
| `GET /v1/games/scrobble/validate` | sorgu parametresi yasak | `200 {"valid": true, "enabled": bool, "source": "game_scrobble"}` |

İstek biçimleri (`POST /v1/games/scrobble`):
* **`playing_now`:** `game` (1–300 karakter metin; veya `null` ise temizler), isteğe bağlı `platform` (1–64),
  `external_id` (1–128). `now_state.game` alanını `source: "game_scrobble"` ile doldurur ve `now_ttl_seconds`
  (varsayılan 7200 sn) sonunda otomatik temizleyen süreç içi zamanlayıcı kurar.
* **`stopped`:** ek alan yok; `source == "game_scrobble"` ise `now_state.game` alanını temizler.
* **`session`:** `game` (1–300), `started_at` (saat dilimli ISO-8601 UTC, en çok +24 sa), `duration_s` (`1..=604800`,
  en çok 7 gün), isteğe bağlı `platform` (1–64), `external_id` (1–128), `client` (1–64), `estimated` (`bool`, varsayılan
  `false`), `session_id` (1–128). `kind="span"`, `type="game"`, `source="game_scrobble"` olayı yazar; `session_id`
  varsa `dedup_key` `sha256(session_id)`, yoksa `sha256([normalize(game), started_at, duration_s, platform])` ile
  tekilleştirilir.
* **`import`:** `sessions` (1..=100 öğeli dizi; her öğe `session` gövdesinin `kind` dışındaki alanlarını taşır).

### 5.9 İstatistik uçları (7.0.1; Rust'a özgü)

`/v1/stats/summary`, `/v1/stats/detail/{section}`, `/v1/stats/series`, `/v1/stats/top` (envanter satırları
İ1–İ4; OpenAPI'de yoktur, `spec/openapi/openapi.json` ilk sürümden dondurulmuş sürümdür ve Senkron/Hesap uçları gibi bunları da
içermez). Hepsi `GET`, **`read`** scope'u (ya da onu kapsayan `admin`/panel oturumu), token'ın görünümüne bağlı, public karşılığı
**yok**. Yetki parametreden önce denetlenir (kimliksiz her istek `401`, kapsamsız `403`; geçersiz parametre `400`, bilinmeyen
sorgu parametresi dahil, `404` yalnız bilinmeyen `{section}`). Dönem `period` = `2026` | `2026-11` | `2026-W47` | `2026-11-19`
(kasa/`?tz=` saat dilimi, varsayılan UTC; ISO hafta), aralık `start`/`end` (`YYYY-MM-DD`, `end` hariç); `limit` `summary`'de 1–20, diğerlerinde 1–100; seri en çok 400 kova.
Hesap §10'daki iş mekanizmasının **aynısıdır**: `200` sonuç ya da `202 {"status":"pending","job_id"}`; bekleyen iş
`GET|DELETE /v1/summary/jobs/{id}` ile ilerletilir/iptal edilir (ayrı bir `/v1/stats/jobs` yoktur), aynı `404/409/422/429`
anlamları, aynı bütçeler (sayfa 2 000 000 VM adımı, iş 2 000 000 satır, 250 000 grup/32 MiB, sonuç ≤ 256 KiB). Görünümün gizlediği
hiçbir şey hiçbir uçta sayıya, sıralamaya, seriye ya da karşılaştırmaya girmez; `devices` sıralaması yalnız `show_device_names`
görünümlerinde vardır (`top?kind=devices` aksi halde `403`). Yanıt şemaları, sıralama türleri ve örnekler:
ISTATISTIK-API.md.

### 5.10 Görsel proxy (7.0.3; Rust'a özgü)

`GET /v1/image/events/{event_id}` (envanter satırı G1; OpenAPI'de yoktur, public karşılığı **yoktur**). Poster, albüm
kapağı ve oyun görselini **kapi** çeker; istemci dış CDN'e hiç bağlanmaz. İstemci **URL veremez**: yalnız bir olay
kimliği verir. Sunucu görsel referansını kendi kayıtlarından türetir (Steam olayının `meta.appid`'si; medya zenginleştirmesinin
sakladığı TMDB `poster_path`'i, IGDB `cover_image_id`'si, MusicBrainz `release_mbid`'i ya da `cover_source:"lastfm"` ise Last.fm albüm kapağı dosya adı) ve tek izinli URL'yi kendisi kurar (`images.igdb.com` için `t_cover_big/<id>.jpg`; Steam olaylarında Steam `appid` önceliklidir). Sorgu parametresi kabul edilmez
(`?url=…` dahil, yetkiden sonra `400`). Sıra: `read` yetkisi (`401/403`), görünüm (`event_allowed`: görünümün gizlediği,
bulunmayan, `>200` karakterli ya da görseli türetilemeyen olay aynı `404`), dış çekim (mutex ve veritabanı dışında), politika bariyeri
(`gated`: gönderimden hemen önce referans yeniden çözülür; çekim sırasında görünüm/token değişirse `404`).
Başarıda `200`, `Content-Type` yalnız `image/jpeg|png|webp|gif`, `Cache-Control: no-store`, `Vary: Authorization, Cookie`,
`X-Content-Type-Options: nosniff`, `Content-Security-Policy: default-src 'none'; sandbox`, `Cross-Origin-Resource-Policy: same-origin`.
Hatalar: `404` (referans yok, dış sunucuda yok, görsel kabul edilmedi), `429`+`Retry-After: 1` (kabul kovası ya da çekim kapısı dolu),
`502` (dış sunucu hatası/zaman aşımı/boyut ya da yönlendirme ihlali). Ayrıntı: GORSEL-PROXY.md.

`GET /v1/image/discover/{kind}/{tmdb_id}` (envanter satırı G2; OpenAPI `getDiscoverImage`, public karşılığı **yoktur**): `recommendations` /
`similar` sonuçlarının afişi. İstemci dosya adı ya da URL vermez; sunucu o iki ucun aynı token'a, aynı görünümde gösterdiği
`(kind, tmdb_id) -> poster_path` eşlemesini RAM'de (en çok 512 kayıt) tutar ve yalnız eşlemedeki başlığı `Tmdb` referansı olarak proxy'ye verir
(açık TMDB vekili değildir). Eşlemede olmayan, görünümü değişen, geçersiz `kind`/`tmdb_id` aynı `404`; sorgu `400`. Kimlik, kova, başlıklar ve hatalar
`/v1/image/events/{id}` ile aynıdır. Ayrıntı: KESIF-API.md "Afiş".

### 5.11 Keşif uçları (7.0.2; Rust'a özgü)

`GET /v1/discover/{continue,calendar,recommendations,similar}` (envanter satırları K1–K4; OpenAPI `getDiscover*`, public
karşılığı **yoktur**). `read` scope'u, token'ın görünümüne bağlı; yetki parametreden, parametre yapılandırma durumundan önce
denetlenir (`401/403` → `400` → `409`). Her şey kullanıcının **görünür** Trakt izleme geçmişinden (son 365 gün) türetilir;
görünümün gizlediği başlık tohum, takvim satırı, ad ya da TMDB sorusu olamaz. `continue`/`calendar` `show` nesnesi `image_event` taşır
(dizinin görünür en yeni izleme olayı ya da `null`; afiş `/v1/image/events/{id}` ile); `recommendations`/`similar` afişi `/v1/image/discover/{kind}/{tmdb_id}` ile alınır (§5.10). `tmdb_id` yalnız bu geçmişteki bir başlığı gösterebilir
(aksi `404`): uçlar açık TMDB vekili değildir. `calendar`, `recommendations` ve `similar` TMDB ister: yapılandırılmamışsa (ayar kapalı,
token yok ya da arka uç kurulu değil) `409` `{"detail":…,"code":"TMDB_NOT_CONFIGURED"}`; `continue` TMDB'siz de çalışır.
TMDB anahtarı sunucuda kalır (yanıta, hataya, loga girmez). Dış istek bütçesi, RAM önbelleği ve hata kodları
(`429 DISCOVER_BUDGET/DISCOVER_BUSY` + `Retry-After`, `502 DISCOVER_UPSTREAM`) için: KESIF-API.md.

**Takip listesi (7.2, K29; envanter K5–K7).** `GET /v1/discover/follows` (`read`, görünüme bağlı, TMDB'siz de çalışır) ve
`PUT|DELETE /v1/discover/follows/{kind}/{tmdb_id}` (`kind` `movie|show`; **`admin` scope'u + owner görünümü**, `PUT` gövdesi isteğe bağlı `{"title"}`;
görünüme bağlı admin token'ı `404`, `read`/`control` `403`). Liste kasada şifreli tutulur, senkronlanmaz ve dışa aktarılmaz. Sahip görünümü
tüm takipleri, başka görünüm yalnız kendi görünür izleme geçmişindeki başlıkları görür. `calendar` takip edilen dizileri (izleme geçmişi olmasa da),
bırakılmamış geçmiş dizilerini ve takip edilen filmlerin çıkış tarihini (`kind: "movie"` satırı) verir; `continue`/`calendar`/`recommendations`/`similar`
başlıkları `followed` taşır; afişi olay kimliği olmayan başlıklar `GET /v1/image/discover/{kind}/{tmdb_id}` ile alınır. Ayrıntı: KESIF-API.md.

**Başlık ayrıntısı (envanter K8).** `GET /v1/titles/{kind}/{tmdb_id}` (`kind` `movie|show`, `read` scope'u, görünüme bağlı, public karşılığı **yoktur**):
yalnız çağıranın görünümünden geçen geçmişte (tüm zamanlar, en çok 40 sayfa × 500 Trakt `watch`/`rating` olayı; kesilirse `history.complete:false`) bulunan ya da
sahibin takip ettiği başlığı döner, aksi tek tip `404` (sahip olmayan görünüm takip edilen ama kendi geçmişinde olmayan başlığı göremez). TMDB isteğe bağlıdır:
token yoksa ya da TMDB yanıt vermezse geçmiş yine `200` döner (`metadata:null`, `metadata_status`: `ok|not_configured|not_found|busy|unavailable`). Afiş
`GET /v1/image/discover/{kind}/{tmdb_id}` için RAM'e kaydolur; ayrıntı: KESIF-API.md.

### 5.12 `/app` sunumu ve oturumu (7.0.4; Rust'a özgü)

`GET /app`, `/app/`, `/app/{yol}` (gömülü `app/dist`; SPA geri düşüşü, uzantılı bilinmeyen yol `404`), `POST /v1/app/login`,
`POST /v1/app/logout`, `GET /v1/app/session` (envanter dışı, OpenAPI'de yoktur; public karşılığı **yoktur**). Sayfa ve dosya isteği
owner panel oturumu (`kapi_session`) ya da görünüme bağlı `kapi_app` oturumu ister; oturumsuz sayfa `302 /app/giris`, oturumsuz dosya `401`.
`POST /v1/app/login {"token"}` (≤ 4096 bayt, JSON): `read` yetkili token'ı bir kez oturuma çevirir (`204`, `kapi_app` HttpOnly +
`kapi_app_csrf`, ikisi `SameSite=Strict`); geçersiz/yetkisiz token `401` (panelin giriş sınırlayıcısını paylaşır, `429`), yabancı `Origin`
`403`, kilitliyken `503`. App oturumu yalnız `GET /v1/now`, `/v1/stats/*`, `/v1/wrapped/{year}` ve altındaki K19 uçları, `/v1/discover/*`, `/v1/titles/{kind}/{tmdb_id}`, `/v1/reviews`, `/v1/reviews/{kind}/{item_key}`, `/v1/image/events/{id}`, `/v1/image/discover/{kind}/{tmdb_id}`, `/v1/summary`,
`GET|DELETE /v1/summary/jobs/{id}` uçlarına erişir (diğerleri `403`; takip listesi yazımı `PUT|DELETE /v1/discover/follows/{kind}/{tmdb_id}` ile inceleme yazımı `PUT|DELETE /v1/reviews/{kind}/{item_key}` yalnız §5.12a'daki yerel oturuma açıktır, görünüme bağlı oturuma `403`), token iptali oturumu hemen kapatır. `/app` içinde `/incelemeler` sayfası Türkçe/İngilizce inceleme listesi, E2EE sahip düzenleme formu ve spoiler koruması sunar. CSP, başlıklar, çerezler ve
derleme çıktısının yeri: UYGULAMA-SUNUMU.md. Hash'li liste: [app-assets.json](../spec/openapi/app-assets.json).

### 5.12a Parolasız yerel giriş (7.3; Rust'a özgü, masaüstü rolü)

Masaüstü uygulaması (Tauri) özetleri parola sormadan gösterir; yönetim işleri parola ister (KARARLAR §10.7, K18).
Çekirdek bunun için iki uç ve tek bir salt okunur oturum türü sunar. Her ikisi de yalnız **masaüstü rolünde** ve yalnız
**doğrudan loopback** bağlantısında vardır: TCP eşi loopback, `X-Forwarded-*`/`Forwarded` başlığı yok, `Host` `127.0.0.1`/`localhost`/`[::1]`
(yapılandırılmış başka bir Host adı sayılmaz). Sunucu rolünde (`sync_receiver` açık) ve bu koşullar dışında `403 FORBIDDEN`; Host izin
listesinde hiç yoksa her `/app` ucu gibi `400`.

* `POST /v1/app/local-login` (≤ 256 bayt; gövde yok ya da `{}`, başka alan `400 FIELD_UNKNOWN`; yabancı `Origin` `403`). Kimlik **yalnız**
  `Authorization: Bearer kapi_local_…` (tepsinin kullandığı yerel denetim kimliği; çerez ve başka token kabul edilmez, aksi `401`).
  `200 {"code": "<43 karakter base64url>", "expires_in": 30}` + `Cache-Control: no-store`. Kod yalnız bellekte durur (SHA-256 özeti),
  **tek kullanımlık**, 30 sn geçerli, en çok 8 açık kod (fazlası en eskiyi düşürür); kilitleme ve `/v1/account/password` kodları/oturumları siler. Kilitliyken
  `503 LOCKED`. Jeton kovası (32 patlama, saniyede 4) aşılırsa `429` + `Retry-After`. Kod hiçbir loga ve hata gövdesine girmez.
* `GET /app/local-login?code=…`: **iki adım** (pencere `tauri://localhost` gibi başka siteden gezindiğinde tarayıcı `SameSite=Strict` çerezleri
  çapraz-site yönlendirme zincirinde atabilir). Adım 1, `?code=` tek başına ve iyi biçimli kod: `200`, çerezsiz, `no-store` küçük HTML (`<meta http-equiv=refresh>`
  ile `/app/local-login?code=…&step=2`; satır içi betik yok, CSP uyumlu); kod harcanmaz. Adım 2 (`&step=2`, artık aynı siteden başlatılmış): geçerli,
  kullanılmamış, süresi dolmamış kodu tüketir ve **salt okunur yerel oturum** açar:
  `303 Location: /app/` + `kapi_app` (HttpOnly) ve `kapi_app_csrf` çerezleri (`SameSite=Strict`, `Path=/`; https'te `__Host-` + `Secure`), `Cache-Control: no-store`,
  `Referrer-Policy: no-referrer`. Geçersiz/kullanılmış/süresi dolmuş/eksik/bozuk kod hep aynı yanıtı verir: `303 Location: /app/giris`, çerezsiz (ayırt edilemez).
* **Oturum.** `/app` oturumuyla aynı çerez adı, boşta/mutlak süre (1 sa / 12 sa) ve CSRF kuralı; görünüm `owner`. Yalnız `/app`'in okuduğu
  uçlara erişir (§5.12 listesi) ve **yazma işleri** takip listesi ile incelemelerdir: `PUT|DELETE /v1/discover/follows/{kind}/{tmdb_id}` ve `PUT|DELETE /v1/reviews/{kind}/{item_key}` CSRF'yle, parolasız;
  merkezi kapı bu yollara yalnız o yazım için `admin` yetkisi (owner görünümü) verir, başka hiçbir yola vermez. **Diğer her uç** (kaynaklar, token, görünümler, ayarlar, dışa aktarma, senkron, hesap/kurtarma anahtarı, kilit, `/v1/panel/*` …) tek merkezi kapıda
  (`webapp::principal`) `403 {"code": "PASSWORD_REQUIRED"}` döner; panel (`/panel`) bu oturumu hiç kabul etmez (kendi parola girişi). Kilitleme ve parola değişikliği oturumu bitirir.
* `GET /v1/app/session` açık oturumda `read_only` ekler: `{"authenticated": true, "kind": "local", "locked": false, "read_only": true}`
  (`kind`: `owner` → `read_only: false`; `view` ve `local` → `true`). Oturumsuzken `read_only` yoktur.
* **Tehdit modeli.** Makinede `server-<port>.key` dosyasını okuyabilen (aynı kullanıcı, 0600) kişi ya da süreç zaten tepsiyi denetleyebilir; bu uç ona
  yeni bir yetki vermez, yalnız okuma oturumu açar. Kod URL'de yolculuk ettiği için tek kullanımlık ve 30 sn'dir: tarayıcı geçmişinde/yönlendirmede yeniden kullanılamaz.
  Kabul edilen risk: bilgisayarı kullanan biri özetleri görebilir; yönetim yine parola ister. Kimlik dosyası yoksa (çalışma dizini güvenli değilse) uç `401` verir (kapalı kalır).

### 5.13 İlk kurulum (6.9; Rust'a özgü)

`GET /v1/setup` ve `POST /v1/setup` yalnız `kapi serve --setup` (sunucu rolü, kasa yok) kipinde vardır; başka her durumda,
her yöntemle ve her başlıkla `404 NOT_FOUND`. Sunucuda ilk kurulum adımları [Docker rehberinde](DOCKER.md#1-kodu-al-ve-kasayı-panelde-oluştur-bir-kez).

* **Kurulum kipinde** panel dosyaları, `GET /health` ve bu iki uç dışında her istek `503 {"detail": "Kurulum gerekli; panelden ilk
  kurulumu tamamla.", "code": "SETUP_REQUIRED"}` alır (`/public/*` dahil; `LOCKED` değil).
* `GET /v1/setup` → `200 {"setup_required": true, "code_active": bool}` (`code_active: false` deneme tavanı aşıldı demektir).
* `POST /v1/setup` gövdesi `{"code", "password", "device_name"?, "timezone"?}` (`SetupBody`; ≤ 4096 bayt). Yanıt `200 {"recovery_key", "sync_group"}`
  (`SetupCreated`; anahtar yalnız bir kez döner, sunucu saklamaz ve loglamaz). Kasa oluşur ve **kilitli kalır** (panel normal kilit açma ekranına geçer).
  Sunucu rolünde (`instance_role: "server"`) senkron grubu da aynı istekte, anahtar elde iken kurulur: kök tohum yine kurtarma anahtarıyla sarılır, anahtar
  yalnız bellekte kullanılır. Klasör `Config::server_sync_folder` (varsayılan `/data/senkron`; panelin `DEFAULT_FOLDER`ı ile aynı), worker ve baseline'lar
  `POST /v1/sync/enable` ile aynı yardımcıyla başlar; kilit açılınca `GET /v1/sync/status` `enabled: true` ve grup sahibini gösterir, panel bağlantı
  adımında anahtarı yeniden **sormaz**. `sync_group: false` ise klasör ya da grup hazırlanamamıştır (kasa yine oluşmuştur): panel eski yola düşer,
  `POST /v1/sync/enable {folder, recovery_key}` anahtarla grubu kurar. Alan masaüstü sihirbazının `POST /v1/setup` yanıtında yoktur.
  Hatalar: `400` girdi (`ACCOUNT_PASSWORD_SHORT`, `TIMEZONE_INVALID`, `FIELD_INVALID` ve P.3 kodları; kod doğruysa deneme saymaz),
  `403 SETUP_CODE_WRONG` / `SETUP_CODE_VOID` / `SETUP_INSECURE_TRANSPORT` (kod ve parola yalnız HTTPS ya da başlıksız loopback ile),
  `403` yabancı `Origin`, `429` + `Retry-After` (5 yanlıştan sonra 5 sn, ikiye katlanır, en çok 300 sn; toplam 20 yanlışta kod geçersiz),
  `409 SETUP_FAILED` (kasa bu arada başka yoldan oluşmuş), `500 SETUP_FAILED` (adımlardan biri başarısız; dosyalar silinir, kod geçerli kalır).
  Başarıdan sonraki ikinci istek `404`.

### 5.7a Otomatik VDS eşleştirmesi (K59, 5 Aralık 2026; Rust'a özgü)

Elle eşleştirme (5.7: beş zırhlı iletiyi kopyala-yapıştır) yerinde duruyor. K59 ile VDS (sunucu rolü, grubun sahibi) ile bilgisayar arasında **tek bir bağlantı
kodu** yeter; geri kalan HTTPS ile kendiliğinden akar, sahip yalnız iki parmak izini karşılaştırıp tek tıkla onaylar. Sahibin elle verdiği her şey, insan onayı dahil,
aynı kalır: teklif ancak `POST /v1/sync/approve` ile oluşur.

* **Bağlantı kodu.** `POST /v1/sync/invite {"url": "https://vds.example.org"}`: `url` `https://ana[:port]` olmalıdır (yol, sorgu, parça, kullanıcı bilgisi yok; HTTPS
  hedef doğrulayıcısından da geçer; aksi `400 FIELD_INVALID`). Yanıtta mevcut alanlara ek olarak `connect` döner: `kapi-connect-v1:` + base64url JSON `{u, i, f}`
  (adres, zırhlı davet, sahip parmak izi). Davetle aynı gizli kodu taşır: bir kez gösterilir, loga yazılmaz. `url` yoksa yanıt değişmez. Kodlama tek yerdedir
  (`kapi_sync::pairing::{encode_connect, decode_connect}`; 16 KiB sınırı, bozuk önek/adres/alan reddedilir).
* **Sahip paneli.** `GET /v1/sync/status` `pairing` nesnesi davet açıkken `pair_id` ve `owner_fingerprint` taşır; katılan bilgisayarın isteği gelince (`state: requested`)
  `device_name`, `device_fingerprint` (= `sign_fingerprint`), `kx_fingerprint` da eklenir. Gizli bir şey yoktur. Onay `POST /v1/sync/approve` (aynı gövde).
* **Kimliksiz aktarma uçları (yalnız sunucu rolünde).** Çerez, token ve CSRF yoktur; her ileti zaten davetin gizli koduyla kanıtlı ve eşleşme kanalına mühürlüdür.
  * `POST /v1/sync/pair/request {"request"}` (16 KiB) → `202 {"pair_id"}` (sahibin `request` işiyle aynı; aynı istek yeniden gelirse aynı yanıt).
  * `GET /v1/sync/pair/{pair_id}` → `200 {"state": "requested"|"approved"|"done"|"rejected", "offer"?, "complete"?}`; `offer` sahip onaylayınca, `complete` bitince gelir.
  * `POST /v1/sync/pair/confirm {"pair_id", "confirm"}` (16 KiB) → `200 {"complete"}` (sahibin `finalize` işi otomatik; aynı `confirm` yeniden gelirse aynı `complete`).
  * **Tek tip ret:** sunucu rolü olmayan çekirdek, canlı davet yokken, bilinmeyen ya da süresi dolmuş `pair_id`, yanlış kod/ispat, yanlış eşleşme, onaylanmamış eşleşmeye `confirm`:
    hepsi aynı `404 PAIR_UNKNOWN` (durumu ele vermez). Bozuk JSON `400`, büyük gövde `413`. Kimlik doğrulamadan önce gövde okuması kısa/oran denetimli (anonim kural).
  * **Hız sınırı:** istemci adresi başına kova (saniyede 2, patlama 8; güvenilir vekil IP'si) ve sunucu geneli en çok 2 eşzamanlı istek; aşımda `429` + `Retry-After`. Reddedilen istek hiçbir şeyi
    sıfırlamaz ya da saymaz (yalnız geçerli `pair_id` bilen biri davetin deneme sayacını artırabilir; bu bilgi yalnız davetle gelir). Günlük satırı yok, yanıtlar istek değeri yansıtmaz.
* **Katılan taraf.** `POST /v1/sync/join {"connect": "…"}` (ya da elle `invite` + `fingerprint`; ikisi birden ya da hiçbiri `400 FIELD_INVALID`): çekirdek kodu çözer, `join_begin` yapar, isteği
  sertleştirilmiş HTTPS istemcisiyle (`PushTransport`: yalnız https/geri döngü, sertifika doğrulaması, yönlendirme/proxy yok, 20 sn, sınırlı yanıt) `<url>/v1/sync/pair/request` adresine yollar,
  adresi `settings` satırında (`sync.join_url`) saklar ve olağan `join` yanıtına `auto: true` ekler. VDS daveti tanımıyorsa (bayat kod) `409 PAIR_UNKNOWN`, ulaşılamıyorsa `503 VDS_UNAVAILABLE`:
  ikisinde de yarım katılım silinir.
* **`POST /v1/sync/join-step`** (gövde yok; uygulama birkaç saniyede bir çağırır; kurulum oturumu da çağırabilir). Her çağrı VDS'ye bir tur gider: sahip onaylamadıysa `{"state": "waiting"}`;
  onayladıysa teklifi onaylar (`join_confirm`), `confirm`ı yollar, `complete`i alır, `join_finish` yapar, HTTPS hedefini (adres + grubun tek etkin `role=server` cihazı; eski `desktop` sahipli gruplarda 1. revizyon kurucuya `join_server_device` geri dönüşü) bağlar ve
  `{"state": "done", head_revision, key_epoch, reconciled_sources, push}` döner. Sahip reddettiyse `{"state": "failed", "code": "PAIR_REJECTED"}`; VDS eşleşmeyi bilmiyorsa `PAIR_UNKNOWN`,
  süre dolduysa `PAIR_EXPIRED` (başarısızlık bekleyen katılımı bitirir). Bekleyen otomatik katılım yoksa `404 NOT_FOUND`. Ağ hatası `503 VDS_UNAVAILABLE` ve yerel durum değişmez.
  Her çağrı tekrar edilebilir: `confirm` gitti ama `complete` gelmediyse sonraki çağrı aynı teklifle aynı `confirm`ı üretir ya da aktarmadan `complete`i okur; kurulduktan sonra çağrı yalnız hedefin bağlı
  olduğunu doğrular.
* **Sihirbaz belleği.** `GET|PUT /v1/panel/onboarding` (owner + `admin`, panel oturumu): kasa ayarı `panel.onboarding` `{"step": "connect"|"sources"|"activitywatch"|"done", "skipped": [...]}`
  (varsayılan `{"step": "connect", "skipped": []}`; bilinmeyen adım `400 FIELD_INVALID`). Senkronlanmaz, dışa aktarılmaz.
* **Yetki sınıfı.** Tek tık (grant) oturumu `join-step` ve `onboarding` uçlarını çağıramaz (`PASSWORD_REQUIRED`); aktarma uçları oturum kullanmaz. Güvenlik notu: yanıtlar yalnız mühürlü iletiler taşır, ama
  davetin 10 dakikalık ömrü boyunca internetten ulaşılabilir kimliksiz bir yüzey açılır; bu yüzden yalnız canlı davet varken anlamlı yanıt verir ve hız sınırlıdır.

### 5.14 Masaüstü ilk açılış sihirbazı (7.4a; Rust'a özgü)

Yalnız `kapi serve --setup-app` (masaüstü rolü, yalnız loopback, komut satırı bayrağı; ortam
değişkeni/yapılandırma dosyası karşılığı yoktur) çalışırken vardır. `GET /v1/setup` dışındaki sihirbaz uçları ve `POST /v1/app/setup-login` sihirbaz yokken
(normal çekirdekte ve `finish` sonrasında) her yöntemle, her başlıkla ve kimlikten **önce** `404 NOT_FOUND` verir. Kod yoktur.

* **Aşamalar** (`GET /v1/setup` → `{"setup_required": true, "code_active": false, "mode": "app", "stage": "fresh"|"resume"|"wizard"}`, kimliksiz): `fresh` kasa yok;
  `resume` yarım kurulumun kasası (anahtar dosyası + `kurulum-bitmedi` işareti) kilitli; `wizard` kasa açık. `fresh`/`resume`'de yalnız şunlar cevap verir:
  `/health`, `/v1/identity`, `/app` ve `/app/*`, `/v1/app/session|logout|setup-login`, `/v1/setup` ve `/v1/setup/*`; başka her uç (`POST /v1/app/local-login` ve
  `/panel` dahil) `503 SETUP_REQUIRED`. Kasa kilitlenirse `wizard` yeniden `resume` olur.
* **Kurulum oturumu.** `POST /v1/app/setup-login` (`Authorization: Bearer kapi_local_…`, gövde yok ya da `{}`, ≤ 256 bayt; `/v1/app/local-login` ile aynı
  eş/Host/jeton kovası kuralları) `200 {"code", "expires_in": 30}` verir: 43 karakter, tek kullanımlık, bellekte, `Cache-Control: no-store`. Pencere kodu
  `GET /app/local-login?code=…&step=2` ile `kapi_app` (HttpOnly) + `kapi_app_csrf` çerezlerine çevirir ve `303 Location: /app/kurulum` alır (7.3 koduyla
  karışmaz: yerel-giriş kodu kurulum oturumu, kurulum kodu salt okunur yerel oturum açmaz). Oturum 7.3'teki sürelerle bellekte tutulur; kasa kilitlenince, `finish`'te ve süreç çıkışında silinir.
  `GET /v1/app/session` bu oturumda `{"authenticated": true, "kind": "setup", "locked": bool, "read_only": false}` döner.
* **Her sihirbaz ucu** kurulum oturumu ister (çerez yoksa/bilinmiyorsa `401`); TCP eşi doğrudan loopback, `Host` yalnız `127.0.0.1`/`localhost`/`[::1]`
  (`--allowed-host` sihirbazda yok sayılır; yabancı Host `400`, eş `403`), GET dışı yöntemlerde `X-Kapi-CSRF` = `kapi_app_csrf` çerezi ve `Origin` (varsa kendi adresi) aksi `403`.
  Kurulum oturumu **yalnız** şu ek uçlara yetkilidir, kasa açıkken: `GET /v1/sources`, `GET|PUT /v1/sources/{name}`, `POST /v1/sources/{name}/test`,
  `GET|POST /v1/sources/trakt/auth`, `GET|PUT /v1/media/config`, `POST /v1/media/tmdb/test`, `GET|PUT /v1/settings`, `GET|PUT /v1/device`, `GET|PUT /v1/update` (7.4c: güncelleme denetimi anahtarı, 7.5a), `POST /v1/account/recovery-key`.
  Diğer her uç (token, dışa aktarma, senkron, parola değişikliği, kilit, `DELETE`'ler, okuma uçları …) `403 PASSWORD_REQUIRED`. Kaynak geçmişi seçimi (`backfill_on_first_enable`,
  `backfill_days`) bu `PUT /v1/sources/{name}` ile gider; her kaynağın kuralları (müzikte `none|days|all|previous_source`, Trakt'ta `previous_source` yok, ActivityWatch'ta `none|days|all`, `days` en çok 90 gün; `all` en eski kova `created` değerinden, yoksa 365 günden başlar) aynıdır.
* `POST /v1/setup` `{password, device_name?, timezone?}` (`code` yok: `400 FIELD_UNKNOWN`) → `200 {"recovery_key"}` (yalnız bir kez; loglanmaz, saklanmaz). Kasa oluşur ve **açık kalır**
  (aşama `wizard`); işaret dosyası yazılır. Kasa varken (`resume`/`wizard`) `404`. Hata: `400 ACCOUNT_PASSWORD_SHORT|TIMEZONE_INVALID|FIELD_INVALID`, `409 SETUP_FAILED` (kasa bu arada
  başka yoldan oluştu; sihirbaz biter), `500 SETUP_FAILED` (her şey silinir, yeniden denenebilir).
* `POST /v1/setup/resume {password}` (aşama `resume`) → `200 {"recovery_key": string|null}`: kasayı açar; kurtarma anahtarı hiç onaylanmadıysa **yenisi** döner (eskisi geçersiz), onaylandıysa `null`.
  Yanlış parola `401` (oturum sürer, sayaç panel girişiyle ortak: istemci başına 5 başarısızlık sonrası `429` + `Retry-After`). Aşama değilse `409 SETUP_STAGE`.
* `GET /v1/setup/environment` → `{"keyring": {"available"}, "systemd_user": {"available"}, "activitywatch": {"installed_hint"}, "superproductivity": {"installed_hint"}}` (yalnız sabit boole; her aşamada).
* `POST /v1/setup/device-key` (gövde yok ya da `{}`; aşama `wizard`) → `200 {"enrolled": true}` (zaten kayıtlıysa da; yeniden denenebilir). `409 SETUP_KEYRING_UNAVAILABLE`
  (anahtar zinciri yok/yazılamadı, kasa değişmez: kullanıcı parolayla devam edebilir), `504 SETUP_KEYRING_TIMEOUT` (20 sn), `409 SETUP_STAGE`.
* `GET|PUT /v1/setup/wizard` (aşama `wizard`) `{"step", "recovery_ack", "skipped"}`: sabit sözlük (`welcome environment password recovery device_key sources checks finish`; `skipped` ⊂ `device_key sources checks`);
  `recovery_ack` yalnız `true` yapılabilir. Kasa ayarı `setup.wizard`'de durur; `finish`'te silinir.
* `POST /v1/setup/finish {ack_no_device_key?}` (aşama `wizard`) → `200 {"finished": true, "device_key": bool}`. Cihaz anahtarı kayıtlı değilse `ack_no_device_key: true` yoksa `409 SETUP_NEEDS_DEVICE_KEY_ACK`.
  İşaret dosyasını siler, kurulum uçlarını kalıcı olarak kapatır, oturumları siler; süreç yanıttan kısa süre sonra temiz çıkar (`0`).
* **Onarım (7.4d).** `GET /v1/device/key` → `{"enrolled", "keyring_available"}`; `POST /v1/device/key` (gövde yok ya da `{}`) → `200 {"enrolled": true}`: kasası olup cihaz anahtarı kayıtsız bir masaüstünde,
  kasa parolayla açıkken (yönetim oturumu: `POST /v1/panel/login` çerezi ya da admin token, owner görünümü) cihaz anahtarını anahtar zincirine kaydeder. `409 DEVICE_KEYRING_UNAVAILABLE`, `504 DEVICE_KEYRING_TIMEOUT`;
  parolasız yerel oturum (7.3) ve diğer görünümler `403`; masaüstü bağlayıcısı olmayan çekirdekte (sunucu rolü) iki uç da `404`.

* **Güncelleme denetimi (7.5a, K28).** `GET /v1/update` (admin + owner, ağa çıkmaz) →
  `{"enabled", "current", "checked_at", "latest", "update_available", "security", "released", "notes_url", "package", "hint": {"command", "apply_supported"}, "error"}`.
  `checked_at`, son denetimin unix saniyesidir (`null`: hiç denetlenmedi); `latest`/`released`/`notes_url` imzası doğrulanmış son bildirimden gelir;
  `package` ∈ `aur|deb|rpm|appimage|tarball|docker|unknown` (paketin kurduğu `package-type` işaretinden); `hint.command` gösterilecek komuttur (paket yöneticisi asla çalıştırılmaz),
  `error` ∈ `null|no_key|fetch|too_large|signature|manifest|expired|rollback`. `PUT /v1/update {"enabled": bool}` otomatik denetimi açar/kapatır (varsayılan açık) ve yeni durumu döner.
  Ayar `settings` tablosunda değil, veri dizinindeki `update.json` dosyasındadır (kasa kilitliyken de okunur; gizli bilgi içermez). Çekirdekte hizmet yoksa iki uç da `404`.
  Denetim GitHub'a IP adresi ve `kapi/<sürüm>` kullanıcı aracısını gönderir; kasa verisi gitmez.
  **`POST /v1/update/check` (7.5c, "Şimdi denetle", gövde yok):** denetimi bir kez hemen çalıştırır (periyodik denetimle aynı imza doğrulaması ve saklanan sonuç) ve `GET` ile aynı gövdeyi döner;
  denetim başarısızsa da `200`, sonuç `error` alanında (yer tutucu imza anahtarında `no_key`, istek yapılmaz). Otomatik denetim kapalıysa `409 UPDATE_DISABLED`; sunucu genelinde dakikada en fazla bir elle denetim
  (`429` + `Retry-After` kalan saniye; istek yapılmamış olur). İstek ~40 sn'ye kadar sürebilir, bu sırada diğer uçlar bloke olmaz. Yetki `GET` ile aynıdır: `admin` + owner, tepsinin yerel `control` kimliği
  ve parolasız yerel uygulama oturumu (CSRF'li; bu oturum `GET /v1/update` ve bu uç dışında yönetim ucu çağıramaz, `PUT /v1/update` parola ister). Kilitliyken `503`.

* **VDS'ye bağlanma (7.6, "bu bilgisayarı bağla"; docs/ILK-ACILIS.md §12).** Kurulum oturumuna ek olarak şu uçlar açıldı (kasa açıkken): `GET /v1/sync/status`,
  `POST /v1/sync/join`, `POST /v1/sync/join-confirm`, `POST /v1/sync/join-finish`, `PUT /v1/sync/push-target`, `GET /v1/vds`. Sahip tarafı uçları (`enable`, `invite`, `request`, `approve`, `finalize`,
  `revoke`, `leave`, `folder`, `DELETE push-target`) hâlâ `403 PASSWORD_REQUIRED`. `POST /v1/sync/join` gövdesinde `folder` artık isteğe bağlıdır (yok/`null`: klasör ayarlanmaz, yanıtta `folder: null`).
  `GET /v1/vds` (normal çekirdekte de vardır; owner görünümü, `read` ya da yerel `control`, `app-session` okuma kümesi; ağa çıkmaz) →
  `{"mode": "local"|"pairing"|"vds", "origin": string|null, "server_device_id", "server_status", "acked_through", "push_error": string|null, "joining": "requested"|"confirmed"|null, "read_mode": "cache"|"full", "reads_from_vds": bool, "panel_grant": bool}` (`panel_grant`: §5.15).
  `reads_from_vds` yalnız `mode: "vds"` ve `read_mode: "cache"` iken `true`.
  `mode: "vds"` HTTPS hedefi ayarlıyken; `origin` hedefin `https://ana[:port]` kökü (yol, sorgu, kullanıcı bilgisi yok), hedef `https` değilse (CLI'nın geri döngü `http`'si) `null`.

* **Tam kopya (K31 seçenek 2; docs/ILK-ACILIS.md §12.6).** VDS tarafı, cihaz imzalı (`heads` ile aynı kapı, token yok): `GET /v1/sync/bundles/index/{after}` → `{group_id, author, through, items[≤64]{first_seq, last_seq, bytes, hash}}`; `GET /v1/sync/bundles/{first_seq}` → ham paket (`application/vnd.kapi.sync-packet`, ≤4 MiB). Ek kodlar `BAD_CURSOR` (400), `BUNDLE_UNKNOWN` (404); sync alıcısı olmayan çekirdekte `404`. **K37 aktarma:** `GET /v1/sync/bundles/from/{author}/index/{after}` (aynı biçim, `author` o üyedir) ve `GET /v1/sync/bundles/from/{author}/{first_seq}`: VDS'nin başka bir üyeden aldığı ve uyguladığı paketler (ham bayt, yazarın imzası); aynı kapı, bütçe ve tek `401 SYNC_AUTH`; çağıranın kendi paketi, bilinmeyen ya da iptal edilmiş yazar `404 BUNDLE_UNKNOWN`, bozuk `author`/imleç `400 BAD_CURSOR`. Aktarma boyut sınırsızdır (2 Aralık kullanıcı kararı); depolama hatasında paket uygulanmaz (`503 SYNC_STORE`). İstemci tarafı yeni kod: `COPY_RELAY_GAP` (K37 öncesi uygulanmış paketler aktarmada yok; `GET /v1/vds` `copy.error`). `GET /v1/vds` yanıtındaki `copy` alanı indirme durumunu ve ilerlemesini (`applied`, `total`, `percent`, `complete`; yalnız toplamlar, üye cihaz kimlikleri yok, ağa çıkmaz) verir.
* **Okuma biçimi ve önbellek kipi (K31; docs/ILK-ACILIS.md §12.5).** `GET /v1/vds/read-mode` (owner görünümü; `read` ya da yerel `control`; `app-session` okuma kümesi) →
  `{"read_mode": "cache"|"full"}` (kayıt yoksa `cache`). `PUT /v1/vds/read-mode {"read_mode": ...}` (owner + `admin`; kurulum oturumu yazabilir, parolasız yerel `/app` oturumu `403 PASSWORD_REQUIRED`;
  gövde sınırı 256) yeni değeri döner; `full`'a geçmek tutulan önbellek yanıtlarını siler. Geçersiz değer `400 FIELD_INVALID`.
  `read_mode=cache` iken B bilgisayar, sahip görünümündeki izin listesi `GET`'lerini (`timeline`, `usage`, `stats/*`, `wrapped/*`, `discover/{continue,calendar,follows}`, `titles/{kind}/{tmdb_id}`, `productivity[/worklog]`, `summary`, `summary/jobs/{id}`)
  VDS'ten alır. Yanıt başlıkları: `X-Kapi-Source: vds` (taze) ya da `X-Kapi-Source: cache` + `X-Kapi-Stale: <RFC 3339 UTC>` (VDS yanıt vermedi; kasadaki son kopya, işaret VDS'nin kopyayı verdiği andır);
  kopya yoksa `503 VDS_UNAVAILABLE`. Yerel yanıtlarda bu başlıklar yoktur.
  VDS tarafı: `GET /v1/sync/read?p=<hedef>` (yalnız sync alıcısı olan çekirdekte; cihaz imzalı `x-kapi-auth`, `kapi-read-v1` alanı, hedefe bağlı; çekme ile aynı bütçe kapısı, ayrı hız kovası) → her zaman `200`
  `{"v":1,"status":<iç durum>,"body":<iç JSON>}`; izin listesi dışı `403 READ_FORBIDDEN`, bozuk hedef `400 READ_TARGET`, `502 READ_TOO_LARGE`, `504 READ_TIMEOUT`, imza/iptal/bilinmeyen `401 SYNC_AUTH`, hız `429 RATE_LIMITED`.

* **Tam kopyayı sil (K37; docs/ILK-ACILIS.md §12.6 "Kopyayı sil").** `DELETE /v1/vds/copy` (gövde yok; owner + `admin`; parolasız yerel `/app` oturumu ve kurulum oturumu `403 PASSWORD_REQUIRED`; panel oturumunda CSRF) bu bilgisayara tam kopya yoluyla indirilmiş, başka yazarlardan gelen veriyi tek işlemde siler ve importer konumlarını sıfırlar (sonra `full` baştan indirir). Bu cihazın kendi verisi, çıkış kuyruğu, anahtarlar ve ayarlar kalır. `200` →
  `{"events_removed": n, "usage_removed": n, "snapshots_removed": n, "authors_reset": n}` (tekrar çağrı hepsi `0`). `409 COPY_ACTIVE`: `read_mode` `full` (önce `PUT /v1/vds/read-mode` ile `cache`); `409 COPY_FOLDER`: senkron klasörü ayarlı; `409 COPY_SERVER`: VDS'nin kendisi. `GET /v1/vds` `copy.through` ve `imported_total` silmeden sonra `0`.

### 5.15 Tek tık VDS paneli girişi (K36; Rust'a özgü)

Masaüstü uygulaması, eşleştirilmiş VDS'nin yönetim paneline parola yazmadan girer (karar: KARARLAR.md K36, 3 Aralık 2026;
akış ve tehdit modeli: `MASAUSTU-UYGULAMA.md` "VDS paneli penceresi", `ILK-ACILIS.md` §12.3, `SIFRELEME.md` "Tek tık panel girişi").
İki taraf vardır: VDS (itme alıcısı olan çekirdek; alıcı yoksa bu uçlar `404`) ve masaüstü çekirdeği.

**VDS tarafı** (şema: `spec/openapi/kapi.json`; hata kodları: `spec/openapi/error-codes.json`):

* `POST /v1/panel/grants {"password"}` (≤ 4096 bayt): **cihaz imzalı** (`X-Kapi-Auth: <cihaz>.<ts>.<imza>`, alan `kapi-panel-grant-v1`,
  imzalanan `{group_id, device_id, method:"POST", path, ts, body_sha256}`; gövdeye ve yola bağlı, 60 sn; çekme/okuma imzaları burada, bu imza orada geçmez)
  ve yönetim parolası (panel girişiyle aynı sayaç: yanlış `401`, çok deneme `429`). Cihaz bilinen, etkin, sunucu olmayan üye olmalı; imza öncesi her ret `401 SYNC_AUTH`.
  `200 {"id", "device_id", "secret"}` + `Cache-Control: no-store`. `secret` (43 karakter base64url) **yalnız burada döner**; VDS onun alan ayrımlı SHA-256 özetini tutar.
  Cihaz başına tek giriş: yenisi eskisini siler.
* `POST /v1/panel/grant-login {"secret"}` (≤ 1024 bayt; aynı imza): geçerli ve 90 gün boşta kalmamış girişi **yeniler** ve `200 {"code","expires_in":30}` döner
  (tek kullanımlık, 30 sn, en çok 8 açık kod; bellekte, özet). Geçersiz/iptal/süresi dolmuş sır: `401 PANEL_GRANT_INVALID` (ayırt edilemez; ayrı hata sayacı, 5 deneme/15 dk, sonra `429`).
* `GET /panel/grant-login?code=…`: iki adım (yerel girişteki gibi; §5.12a). Adım 1 çerezsiz `no-store` ara sayfa; `&step=2` kodu harcar ve **tek tık oturumu** açar:
  `303 Location: /panel/` + panel çerezleri (`kapi_session` HttpOnly + `kapi_csrf`, https'te `__Host-`). Kötü/kullanılmış/süresi dolmuş kod aynı `303 /panel/`, çerezsiz.
* `GET /v1/panel/grants` → `[{"id","device_id","device_name","created_at","last_used_at","expires_at"}]` (sır/özet yok; `expires_at` = `last_used_at` + 90 gün);
  `DELETE /v1/panel/grants/{id}` → `204` (o girişten açılmış oturumlar da biter; bilinmeyen `404`). **Yalnız parola oturumu**: token, tek tık oturumu ve parolasız oturum `403 PASSWORD_REQUIRED`.
* `POST /v1/panel/grant-release {}` (≤ 256 bayt; aynı imza): cihaz **kendi** girişini bırakır (`204`, yinelenebilir).
* `GET /v1/panel/session` tek tık oturumunda `{"authenticated": true, "locked": false, "grant": true}` döner; parola oturumunda `grant` alanı yoktur (referans biçim değişmez).

**Tek tık oturumu: izin listesi (önce reddet).** Oturum, çerezdeki işaretle tanınır ve yalnız `grant_scope.rs`'deki açık listeyi çağırabilir; **listede olmayan her uç, her yöntem, her yeni uç**
`403 {"code": "PASSWORD_REQUIRED"}` döner (merkezi kapı `app::dispatch` + `AppState::authorize`; her yol için karar kayıtlı olmalıdır, birim testi eksik kararda kırılır).
İzinli: tüm okumalar (durum, kaynaklar, token listesi, kurallar, görünümler, ayarlar, medya yapılandırması, özetler, istatistik, keşif, senkron durumu, canlı akış);
kaynak yazma/deneme/Trakt bağlama ve kesme, duraklat/devam, token **silme**, kural ekleme/silme, görünümler (oluştur/güncelle/sil/kural), cihaz adı, saat dilimi, medya yapılandırması/TMDB, güncelleme anahtarı, takip listesi, özet işi iptali.
**Parola ister:** parola ve kurtarma anahtarı (`/v1/account/*`), tüm cihaz/senkron yönetimi (`enable`, `resume`, `disable`, `folder`, `invite`, `request`, `approve`, `reject`, `finalize`, `join*`, `revoke`, `leave`, `leave-approve`, `push-target`, `capsule*`, `grant-activitywatch`),
cihaz anahtarı, **token oluşturma** (yetki yükseltirdi), veri silme (`DELETE /v1/sources/{ad}/data`, `release`, `claim`, `handoff`), tam dışa aktarma, kilitleme, `/v1/vds/*` yönetimi (`read-mode` yazma, `copy`), tek tık girişlerinin yönetimi. Aynı tarayıcıda parolayla giriş (`POST /v1/panel/login`) oturumu normal oturuma yükseltir.
Oturum, girişi (ya da cihaz iptal/ayrılma ile cihazın üyeliği) bittiği anda biter: her istekte giriş varlığı denetlenir; üyelik taraması ≤ 15 sn'de bir çalışır. Süre: 90 gün **kullanılmadan**; her başarılı `grant-login` yeniler.
Oturumun kendi ömrü panel oturumuyla aynıdır (1 sa boşta / 12 sa mutlak).

**Masaüstü çekirdeği** (VDS'in kendisinde ve masaüstü ana bilgisayarı — anahtar zinciri kabuğu — olmayan çekirdekte `404`; yerel `control` kimlik bilgisi ya da owner admin oturumu — parolasız yerel `/app` oturumu ve kurulum oturumu `403 PASSWORD_REQUIRED`):

* `POST /v1/vds/panel-grant {"password"}` (≤ 4096 bayt) → `200 {"enrolled": true}`. Sır işletim sistemi anahtar zincirine (Secret Service; servis `kapi:<kimlik>`, hesap `vds-panel:<sunucu cihaz kimliği>`) yazılır;
  anahtar zinciri yoksa `409 PANEL_GRANT_KEYRING_UNAVAILABLE` (VDS'ye hiç sorulmaz, dosyaya düşülmez). Yanlış parola `401`; hız `429`; bağlı VDS yok `409 PANEL_GRANT_NO_VDS`; eski VDS `409 PANEL_GRANT_UNSUPPORTED`; ulaşılamadı `503 VDS_UNAVAILABLE`.
* `POST /v1/vds/panel-login` (gövde yok/`{}`) → `200 {"url": "https://<origin>/panel/grant-login?code=…"}` (`no-store`; origin `GET /v1/vds` ile aynı kaynaktan). Kayıt yok `409 NO_PANEL_GRANT`; VDS girişi reddetti `409 PANEL_GRANT_INVALID` (anahtar zinciri öğesi silinir);
  anahtar zinciri yok `409 PANEL_GRANT_KEYRING_UNAVAILABLE`; ulaşılamadı ya da imza reddi (saat farkı, iptal edilmiş cihaz) `503 VDS_UNAVAILABLE` (öğe korunur). Tepsi `200` dışındaki her cevapta düz `/panel/` açar.
* `DELETE /v1/vds/panel-grant` → `204`: anahtar zinciri öğesi ve işaret silinir, VDS'e en iyi çabayla `grant-release` gider.
* `GET /v1/vds` yanıtına `"panel_grant": bool` eklenir (kasadaki işaret; anahtar zincirine sorulmaz, sır yok).

### 5.16 İncelemeler ve Herkese Açık Vitrin (`reviews`; Rust'a özgü)

Dizi (`show`), film (`movie`), oyun (`game`) ve kitap (`book`) incelemeleri ile 1–10 puanları; varsayılan görünürlük **her zaman**
`private`'dır, E2EE senkron (`review.set`) ile cihazlar arası eşlenir ve isteğe bağlı olarak `public` görünümü
üzerinden herkese açık vitrinde (`/reviews`) yayımlanır.

* **Yol parametreleri:** `kind` ∈ `{show, movie, game, book}`, `item_key` ASCII `[A-Za-z0-9._~:-]{1,128}` (`.` ve `..`
  reddedilir). Geçersiz `kind` veya `item_key` → `404`.
* **`GET /v1/reviews`** (`read`, bearer / owner-session / app-session; `vds_readable()`):
  * Sorgu parametreleri (bilinmeyen veya yinelenen parametre `400 QUERY_INVALID`): `kind` (`show|movie|game|book`),
    `visibility` (`private|public`; kısıtlı görünüm `visibility=private` isterse `403`), `min_rating` (`1..=10`),
    `sort` (`updated` varsayılan | `rating`), `limit` (`1..=200`, varsayılan `50`), `cursor` (opak `next_cursor`).
  * Sahip (`owner`) `private` ve `public` tüm canlı kayıtları görür; kısıtlı görünümler yalnız `visibility == "public"`
    ve kendi `view_rules` (`title`, `show`, `game`) gizleme kurallarına takılmayan kayıtları görür.
    Liste ve tekil okuma için görünümün ilgili olay türüne izin vermesi gerekir
    (film ve dizi için `watch`, oyun için `game`, kitap için `read`).
  * Yanıt: `200 {"items": [ReviewItem…], "next_cursor": str|null}` (`by`, `tombstone`, `changed_at` dönmez).
* **`GET /v1/reviews/{kind}/{item_key}`** (`read`, `vds_readable()`, sorgu parametresi yasak): tek `ReviewItem`;
  kısıtlı görünüm `private` veya gizleme kuralına takılan incelemeye `404` alır.
* **`PUT /v1/reviews/{kind}/{item_key}`** (`admin` + `owner` görünümü; parolasız yerel masaüstü oturumu `kind=local`
  CSRF ile yazabilir; gövde sınırı **65 536 bayt / 64 KiB**, `additionalProperties: false`):
  * Gövde: `title` (zorunlu, boşluk normalleştirmesi sonrası 1–200 karakter, kontrol karakteri yok), `rating` (isteğe
    bağlı `1..=10` veya `null`), `body` (isteğe bağlı, varsayılan `""`, ≤ 8000 karakter), `spoiler` (`bool`, varsayılan
    `false`), `visibility` (`"private"` varsayılan | `"public"`). `rating` ve `body` ikisi birden boş olamaz (`400 FIELD_INVALID`).
  * İşlem: yerel incelemeyi günceller, aynı SQLite işleminde `review.set` E2EE senkron kaydını kuyruğa yazar (LWW
    `(changed_at, by)`; yerel yazım saatini her zaman mevcut kaydın sonrasına mühürler). Yanıt `200 ReviewItem`.
* **`DELETE /v1/reviews/{kind}/{item_key}`** (`admin` + `owner` görünümü veya yerel masaüstü oturumu):
  * Idempotent `204`; LWW mezar taşı (`tombstone=1`, `visibility="private"`, `title=""`, `body=""`, `rating=null`,
    `spoiler=false`) yazar ve aynı işlemde `review.set` kaydını kuyruğa alır (eski uzak düzenlemeler silinmiş incelemeyi diriltemez).
* **`GET /public/reviews`** (kimlik yok; yerleşik `public` görünümü kapalıysa veya kasa kilitliyse `404`):
  * Aynı olay türü kısıtları geçerlidir. Süreç genelinde tek eşzamanlı istek kabul edilir.
    Kota dolduğunda `429` ve `Retry-After: 1` döner. Listeleme istek başına en fazla
    4096 aday kayıt inceler. Bu sınırda gizli bir kayda ait imleç verilmez.
  * Sorgu (katı): `kind`, `sort` (`updated|rating`), `limit` (`1..=100`, varsayılan `50`), `cursor`.
  * Yalnız `visibility == "public"`, mezar taşı olmayan ve `public` görünümünün `title`/`show`/`game` gizleme kurallarına
    takılmayan kayıtları döner (`PublicReviewList`); `by`, `device_id`, `visibility`, `tombstone`, `changed_at` asla dönmez.
* **Herkese açık vitrin (`GET /reviews`, `GET /reviews/`, `GET /reviews/app.js`, `GET /reviews/style.css`):**
  * Kimlik yok; `public` görünümü kapalıysa veya kasa kilitliyse `404`.
  * Sıfır-CDN, gömülü varlıklar ve katı CSP (`default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self';
    connect-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'`), `X-Frame-Options: DENY`,
    `Cross-Origin-Resource-Policy: same-origin`, `Cross-Origin-Opener-Policy: same-origin`. Türkçe/İngilizce arayüz,
    tür sekmeleri, sıralama, açık/koyu tema ve spoiler açma düğmesi sunar.

## 6. Hata kodu kataloğu

### 6.1 HTTP durumu → `detail` metni (`_DETAILS`)

| Durum | `detail` | Ek |
|---|---|---|
| 400 | `geçersiz istek` | doğrulama, gövde/başlık sorunu, Host denetimi, sorgu ayrıştırma |
| 401 | `yetkisiz erişim` | `WWW-Authenticate: Bearer` (yalnız `authorize`'dan gelenlerde; panel login/unlock `401`'inde yok). `/v1/unlock` → `kilit açılamadı` |
| 403 | `erişim reddedildi` | scope, CSRF/Origin, görünüm yok, owner-only |
| 404 | `bulunamadı` | |
| 405 | `yöntem desteklenmiyor` | `Allow` başlığı |
| 409 | `işlem çakışması` | bazı yollarda `bulunamadı` (G9) |
| 413 | `istek çok büyük` | |
| 422 | `Sorgu bütçesi aşıldı; tarih aralığını daralt.` | **yalnız** `QueryBudgetExceeded` (özel metin) |
| 429 | `çok fazla deneme` | `Retry-After` (sn) çoğu yolda |
| 500 | `işlem tamamlanamadı` | `/public/*` altında 404/`bulunamadı` |
| 503 | `kapi kilitli` | |
| diğer (ör. 504) | `işlem tamamlanamadı` | `POST …/test` zaman aşımı 504 |

Önemli: Çerçevelerin varsayılan `422 HTTPValidationError` yanıtı **hiçbir yerde dönmez**; her
`RequestValidationError` → `400`/`geçersiz istek`. OpenAPI'deki `422` açıklamaları yanlıştır (G2).

### 6.2 Uca özgü durum matrisi (kısa)

| Durum | Hangi uçlar |
|---|---|
| 404 | bilinmeyen/yetersiz kaynak adı (runner yok dahil), olay/iş/görünüm/token yok, public kapalı, owner olmayan görünümle medya yönetimi |
| 409 | görünüm çakışması, özet işi bayat, `release`/`claim` sahiplik çakışması, Trakt `duraklatıldı`, medya (devre dışı/duraklatılmış/yapılandırma değişti/token yok) |
| 429 | §3.3 |
| 504 | kaynak bağlantı testi zaman aşımı |

### 6.3 Gövdede dönen makine kodları (HTTP hatası değil `reason` alanı, ya da Trakt `detail`)

* **`SourceStatus.reason`**: `collected_elsewhere`, `aw_watchers_missing`, `lastfm_backfill_pending`,
  `listenbrainz_backfill_pending`, `listenbrainz_settings_required`, `steam_achievement_import_pending`,
  `trakt_auth_required`, `trakt_unavailable`, `hardcover_unavailable`, `superproductivity_unavailable`,
  `upstream_error`, ayrıca aşağıdaki kaynak kodları.
* **Kaynak hata kodları** (`SourceError`): `lastfm_user_not_found|key_missing|invalid_response`;
  `listenbrainz_unavailable|rate_limited|invalid_response|timestamp_limit`;
  `maloja_*` / `koito_*` (kendi sunucun, §12.1): `unavailable|not_found|auth_required|rate_limited|http_error|invalid_response|page_limit|backfill_pending|settings_required` ve yalnız `maloja_invalid_key` (bağlantı testi);
  `trakt_auth_required|auth_denied|token_expired|rate_limited|unavailable|invalid_client`;
  `steam_credentials_missing|profile_private|profile_missing|library_unavailable|library_limit|achievements_unavailable|access_denied|backoff|http_error|invalid_response|unavailable`;
  `retroachievements_credentials_missing|access_denied|rate_limited|http_error|invalid_response|unavailable|backoff|progress_pending|error`;
  `heroic_dir_not_found|timestamp_missing|invalid_data|library_limit|error`;
  `lutris_db_not_found|db_unreadable|invalid_db|library_limit|error`;
  `hardcover_auth_required|invalid_token|unavailable|rate_limited|sync_limit|graphql_error|invalid_response`;
  `superproductivity_auth_required|unavailable|http_error|backoff|invalid_response`.
* **Medya `reason`** (`MediaError`): `rate_limited`, `disabled`, `unsupported_content`,
  `upstream_error`, `invalid_response`, `invalid_image`, `response_limit`, `fetch_budget`,
  `cache_full`, `dns_busy`, `dns_timeout`, `unsafe_dns`, `unsafe_url`.
* **Trakt auth `detail`** (HTTP `400` gövdesi, durum kodu `400`): `trakt_auth_required`,
  `trakt_auth_denied`, `trakt_token_expired`, `trakt_rate_limited`, `trakt_unavailable`,
  `trakt_invalid_client`; bilinmeyen neden `trakt_unavailable`'a indirgenir. Duraklatılmışken `409`
  `{"detail":"Toplama duraklatıldı"}` (tek Türkçe-metinli özel gövde).

## 7. SSE `/v1/stream`

### 7.1 Kabul ve yanıt başlıkları

`GET /v1/stream`, kimlik B veya C, scope `read` (control/yerel kontrol `403`). Aynı kimlik için
4. akıştan sonrası `429`. `200`, `Content-Type: text/event-stream; charset=utf-8`,
`Cache-Control: no-store`, `X-Accel-Buffering: no`, genel güvenlik başlıkları. `id:` ve `retry:`
alanı **yoktur**; `Last-Event-ID` yok sayılır. İstemci kendi yeniden bağlanma mantığını yürütür.

### 7.2 Çerçeve biçimi

```
event: <tür>\n
data: <kompakt JSON, anahtarlar sıralı, ensure_ascii=false>\n
\n
```
Boşta ping: `": ping\n\n"` (yorum satırı). **Ping sabit aralıklı değil, boşta-zaman aşımıdır:**
son çerçeveden `ping_interval` (varsayılan **15 sn**) sessizlik geçerse, ve o anda yetki
hâlâ geçerliyse bir ping yazılır. Durum yoklama aralığı `status_interval` = 5 sn (yalnız değişirse yayımlanır).

### 7.3 Olay türleri

| `event:` | Veri | Kime |
|---|---|---|
| `hello` | `{"now":NowState,"status":status}` — abonelik **önce** kaydolur, sonra anlık görüntü alınır (kayıp yok); ilk çerçevedir | herkes (süzülmüş) |
| `now` | `NowState` | herkes (süzülmüş; görünümde olmayan slotlar `null`) |
| `usage` | `[{"hour","kind","name","seconds"}…]` (değişen saatler) | owner tam; diğer görünümde `usage_kinds`+kural süzgeci, boş liste gönderilmez |
| `event` | `Event` (+`device_name`) | owner tam; diğerleri `event_types`+kural; izin yoksa atılır |
| `status` | `status` (yalnız değişince) | owner tam; diğerleri `{"kapi":…,"sources":{}}` |
| `productivity` | `{}` (içeriksiz geçersiz kılma sinyali; Super Productivity verisi değişince) | **yalnız owner** |
| `locked` | `null` — **terminal**; ardından akış biter | herkes; yetki iptalinden sonra bile gönderilir |

`hello` dışındaki tür adları dışında başka isim yoktur. Panel `['hello','now','usage','event',
'status','productivity']` dinler ve `locked` ile oturumu kapatır.

### 7.4 Kapanış ve yetki iptali

Sunucu şu olaylarda akışı **sessizce** (terminal çerçevesiz, yalnız gövdeyi bitirerek) kapatır;
kuyruktaki bekleyen içerik atılır:

* gizlilik nesli değişimi: `POST /v1/pause`, geçerli yeni saklamama kuralı, `PUT /v1/device`, `DELETE /v1/sources/{name}/data` (kaynak verisi silme de artık gizlilik nesli artırır, akışları kapatır ve ACK bariyerine tabidir);
* görünüm deposu değişimi (oluşturma/güncelleme/silme/kural);
* ilgili token iptali, panel oturumunun silinmesi/süre dolması/logout;
* abone kuyruğu taşması (64 çerçeve); istemcinin yetkisi/görünümü değişmesi (`policy_valid` false);
* ping zamanında yetki düşmüşse sonraki kontrolde.

Kasa kilitlenince (`POST /v1/lock`, süreç kapanışı) tüm akışlar **`locked` terminal çerçevesini**
alıp biter. Yeniden bağlanan istemci yeni `hello` alır (tarihçe tekrarı yok → istemci verilerini
yeniden çekmeli). Yetkisi düşen istemcinin yeniden bağlanması `401`/`403`/`503` ile reddedilir.

**Geçerlilik koşulu** (`policy_valid`, her çerçevede yeniden): kilitli değil; kimlik hâlâ
geçerli (`panel:` oturumu canlı veya token iptal edilmemiş + `read`); aynı `ingest` nesnesi;
gizlilik nesli aynı; token'ın güncel görünüm kimliği ve görünüm içeriği aynı kalmış.
Doğrulama çerçeve **kodlandıktan sonra, ağa yazmadan hemen önce** tekrar yapılır; düşmüşse
çerçeve atılır, akış kapanır (eski anlık görüntü veya süzülmüş yük asla gönderilmez).

### 7.5 ACK bariyeri ve zaman aşımları

* İlke değiştiren çağrılar (§3.1 madde 7) önce **çalışır**, sonra yanıtın ilk baytı yazılmadan
  önce uçuştaki **tüm** SSE yazmaları (eşzamanlı) beklenir; böylece ACK dönen çağrıdan sonra eski
  içerik hiçbir akışa gitmez. `DELETE /v1/summary/jobs/{id}` yanıt sonrası aynı şekilde bekler.
* Sabitler: `SEND_TIMEOUT = 2.0 sn` (tek gönderim; aşılırsa bağlantı **koparılır**, yeniden
  deneme/boş son gövde yok), `POLICY_BARRIER_TIMEOUT = 4.0 sn` (bariyer; aşılırsa bağlantı
  koparılır, ACK gönderilmez — "kapalı kal" davranışı).
* Medya/özet yanıtları da aynı `PolicySends` ile yazılır (başlık öncesi ve sonrası yeniden doğrulama;
  başlıktan sonra düşerse bağlantı koparılır).
* Panel istemcisi (§8.4): `EventSource('/v1/stream', {withCredentials:true})`, hata → kendi
  zamanlayıcısı: `min(30000, 1000·2^min(failures,5)) + rastgele(0–399) ms`; her yeniden bağlanmada
  `/v1/panel/overview` ve görünümün `onLive('reconnect')` çağrısı yenilenir; `usage/event/productivity`
  olayları 650 ms ertelemeli (debounce) yeniden çekmeyi tetikler.

## 8. Panel

### 8.1 Statik sunum

* `GET /panel` ve `GET /panel/` → `panel/index.html`, `Content-Type: text/html; charset=utf-8`
  (dosya yoksa "kapi paneli hazırlanıyor." yedek HTML). Kilitliyken de sunulur.
* `GET /panel/assets/{yol}` → `panel/assets/…`; yol çözümlenir, `assets/` kökünün içinde
  olmalı ve düzenli dosya olmalı; aksi (kaçış, dizin, yok, sembolik bağ dışarı) `404`
  `bulunamadı` (CSP başlıklarıyla). Hash'li liste: [panel-assets.json](../spec/openapi/panel-assets.json).
* Gözlenen (sentetik): `ETag`, `Last-Modified`, `Accept-Ranges: bytes`, `Range` → `206`
  (`Content-Range`), **`If-None-Match` → yine `200`** (304 yok), `HEAD` → `405`. Önbellek yönergesi
  her zaman `no-store`. MIME'ler: `.js` → `text/javascript; charset=utf-8`, `.css` →
  `text/css; charset=utf-8`, `.svg` → `image/svg+xml` (charset yok), `.html` yukarıdaki.
* Rust'ın bu dosyaları **bayt eşdeğeri** sunması gerekir (panel kaynağı depoda tek doğruluk kaynağı). Panel arayüzü Türkçe ve İngilizce dillerini destekler (`localStorage['kapi.lang']`, `/app` ile ortak; varsayılan `tr`).

### 8.2 Güvenlik başlıkları

`/panel`, `/panel/*` yanıtlarında (200, 404, 400-Host dahil):
```
Content-Security-Policy: default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data: blob:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'
X-Frame-Options: DENY
```
artı genel üçlü (§1). Panel inline script/stil kullanmaz (`theme.js` klasik betiktir; `index.html`
yalnız dış dosya yükler). Medya görüntüsü ayrıca kendi CSP'sini taşır (§9).

### 8.3 Oturum ve CSRF

* **Giriş** `POST /v1/panel/login` `{"password"}` (Host denetimli, 4096 B, ortak parola sayacı).
  Kilitliyse kasayı açar (`unlock`); açıksa yalnız parolayı doğrular. Başarıda önceki çerez
  oturumu silinir, yeni `(kimlik, csrf)` üretilir (her biri `token_urlsafe(32)`, 43 karakter; sunucu
  yalnız sha256 özetini tutar). `204` + iki `Set-Cookie`:
  `kapi_session=<43>; HttpOnly; Path=/; SameSite=strict` ve `kapi_csrf=<43>; Path=/; SameSite=strict`.
  `Secure` yalnızca isteğin şeması `https` ise (proxy_headers kapalı → pratikte hiç). `Max-Age`
  yok (tarayıcı oturumu çerezi). **K1:** etkin şema `https` (güvenilen vekil) ise adlar `__Host-kapi_session` / `__Host-kapi_csrf` (`Secure`, `Path=/`, `Domain` yok; `/app`: `__Host-kapi_app`, `__Host-kapi_app_csrf`); sunucu yalnız etkin şemanın adını okur, düz http'de adlar yukarıdaki gibidir. Yanlış parola `401` `yetkisiz erişim`; sayaç `429`.
* **Oturum ömrü** (bellek içi; yeniden başlatma/kilit hepsini siler): boşta **3600 sn**, mutlak
  **43 200 sn**; her kimlikli istek boşta sayacını yeniler (`/v1/panel/session` dahil; `logout` yenilemez).
  Süre dolunca oturumun SSE akışları kapanır.
* **Oturum bilgisi** `GET /v1/panel/session` (Host denetimli, kilitliyken de): `{"authenticated":bool,"locked":bool,"instance_role":"server"|"desktop"}` (`instance_role`: bu sürecin rolü; kilitliyken ve giriş yapılmamışken de döner, gizli değildir, panel hangi arayüzü göstereceğini buradan bilir) (+ tek tık oturumunda `"grant": true`, bkz. §5.15).
* **Çıkış** `POST /v1/panel/logout`: her durumda `204` + iki çerez silinir (`Max-Age=0`, aynı öznitelikler).
  Canlı çerez oturumu varsa CSRF zorunlu (`403`); `Authorization` varsa (ve kilitli değilse) admin
  yetkisi aranır; kilitliyken/oturumsuz her zaman `204`. Çıkış oturumun SSE akışlarını kapatır.
* **CSRF** (yalnız çerezle kimlik doğrulanan, GET dışı yöntemler): `kapi_csrf` çerezi boş olmamalı,
  **tam bir** `X-Kapi-CSRF` başlığı çerezle bayt bayt eşit olmalı (sabit zamanlı), ve `sha256(çerez)`
  oturumdaki özetle eşleşmeli; `Origin` başlığı **varsa** tam `"{şema}://{Host başlığı}"` olmalı
  (yineleniyorsa/uyuşmuyorsa `403`). `Origin` yoksa kabul edilir. Hepsi `403`/`erişim reddedildi`.

### 8.4 Panelin çağırdığı bütün uçlar

Kaynak: `panel/assets/{api,sse,app}.js` ve `views/*.js`. `api()` yardımcısı: `credentials:
same-origin`, `cache: no-store`, `redirect: error`, GET dışında `X-Kapi-CSRF` = `kapi_csrf` çerezi;
`401`(giriş dışı) → giriş ekranı, `503` → "kilitli" ekranı; hata iletisi önce sabit tablo
(401/403/429/503), yoksa `detail` (ilk 300 karakter). `429` → `Retry-After` saniye veya HTTP-tarihi.

| Panel ekranı / dosya | Uçlar |
|---|---|
| Açılış (`app.js`) | `GET /health`, `GET /v1/panel/session`; giriş sonrası `GET /v1/panel/overview` (olaylarda yenilenir), `GET /v1/stream` |
| Giriş (`login.js`) | `POST /v1/panel/login` |
| Çıkış | `POST /v1/panel/logout` |
| Genel (`general.js`) | `GET/PUT /v1/device`, `POST /v1/lock` |
| Kaynaklar (`sources.js`, `source-card.js`, `ownership.js`, `connection-test.js`, `reasons.js`) | `GET /v1/sources`, `GET/PUT /v1/sources/{ad}`, `DELETE /v1/sources/{ad}/data`, `POST /v1/sources/{ad}/test`, `POST /v1/sources/{ad}/release`, `POST /v1/sources/{ad}/claim` (ad ∈ activitywatch, lastfm, listenbrainz, maloja, koito, trakt, steam, hardcover, superproductivity) |
| Trakt (`trakt.js`) | `GET/POST/DELETE /v1/sources/trakt/auth` (2 sn aralıkla durum yoklaması) |
| Medya (`media.js`) | `GET/PUT /v1/media/config`, `POST /v1/media/tmdb/test`, `DELETE /v1/media/tmdb/token`, `GET /v1/timeline?limit=10&type=watch\|listen`, `GET /v1/media/events/{id}`, `GET /v1/media/events/{id}/image`, `POST /v1/media/events/{id}/enrich` |
| Gizlilik (`privacy.js`) | `GET/POST/DELETE /v1/rules`, `POST /v1/pause`, `POST /v1/resume` |
| Token'lar (`tokens.js`) | `GET/POST /v1/tokens`, `DELETE /v1/tokens/{id}`, `GET /v1/views` |
| Bugün (`today.js`) | `GET /v1/usage?start&end&kind&limit=500&group=total\|hour`, `GET /v1/timeline?limit=20` |
| Görünümler (`appearances.js`) | `GET/POST /v1/views`, `PUT/DELETE /v1/views/{id}`, `POST/DELETE /v1/views/{id}/rules` |
| Özetler (`summaries.js`, `summary-jobs.js`) | `GET /v1/summary?year&month&limit=10`, `GET/DELETE /v1/summary/jobs/{id}` |

Panel `/public/*`, `/openapi.json`, `/v1/status`, `/v1/now`, `/v1/productivity*`, `/v1/identity`,
`/v1/unlock` uçlarını **çağırmaz**. İstemci doğrulamaları: medya görseli yolu tam
`/v1/media/events/{id}/image` olmalı, `Content-Type: image/jpeg`, ≤512 KiB; olay kimliği
`^[A-Za-z0-9_-]{1,200}$`; özet işinde `429`'da 50 ms bekleyip en çok 3 yeniden deneme, iş
bekleme üst sınırı 120 sn, `job_id` `^[a-f0-9-]{36}$`. Tek tarayıcı verisi: `localStorage['kapi-panel-theme']`
(`light|dark`; sunucu ile ilgisiz).

## 9. Medya uçları

Ayrıntı: MEDYA.md.

Okuma uçları **asla ağa çıkmaz**; yalnızca önbelleği okur. Yönetim uçları yalnız `admin` kapsamlı,
**`owner` görünümüne bağlı** token/oturumla çalışır (diğerleri `404`).

* `GET /{v1|public}/media/events/{event_id}`: `event_id` ≤200 karakter. Sırayla: public+kilitli `404`;
  kimlik (`/v1`); olay yok/görünümde izinsiz/hedefi desteklenmeyen (`target_for`) → `404`; önbellek
  yok → `404`. `200` gövde: önbellek meta verisi (`{"status":"ready"|"not_found"|"unavailable",
  "provider":"tmdb"|"musicbrainz"|"igdb","kind":…,"attribution":…,"reason":…}`; üstte ≤8 KiB;
  TMDB/IGDB önbelleği varsa isteğe bağlı görüntüleme alanları: `overview`, `show_overview`, `tagline`,
  `episode_name`, `seasons_count`, `episodes_count`, `release_year`, `developer`) + görsel varsa
  `"image":{"url":"/v1|/public/media/events/<kodlanmış id>/image","content_type":"image/jpeg",
  "width":int,"height":int}`. `/public/media/events/{event_id}` yanıtı yalnızca görüntüleme alanlarını
  (`project_media`) döndürür.
* `GET /v1/media/events/{event_id}/detail[?scope=event|show]` (`B,C`, `read` scope, görünüme bağlı;
  **ağa çıkmaz**): yalnız `scope` sorgu parametresini kabul eder (`event` varsayılan veya `show`;
  bilinmeyen/geçersiz parametre → `400 QUERY_INVALID`). `event_id` >200 karakter, olay yok, görünümde
  izinsiz (`!event_allowed`) veya desteklenmeyen olay türü (yalnız `watch`, `rating`, `game`, `read`
  desteklenir) → `404`. `200` gövde (`MediaEventDetail`):
  * `event_id`, `media_type` (`"show"|"movie"|"episode"|"game"|"book"`), `title`, `subtitle`,
    `image_event` (`str|null`), `tmdb_id` (`int|null`).
  * `metadata`: `provider`, `overview`, `show_overview`, `tagline`, `episode_name`, `season`,
    `episode`, `release_year`, `developer`, `genres`, `duration_s`, `seasons_count`,
    `episodes_count`, `author`, `platform`, `attribution` (önbellekteki TMDB/IGDB `media_cache`
    verisi ile olay meta verisinden derlenir; `show` için gerekirse `show_overview` yedeğine,
    `episode` için ana dizinin `overview` yedeğine düşer).
  * `history`: görünümle süzülmüş kişisel geçmiş (`count`, `total_seconds`, `first_at`, `last_at`,
    `recent`: en çok 10 `{at, duration_s, label}`).
  * `review_target`: `show`/`movie`/`game`/`book` (ve `episode`, ana dizi için `kind: "show"` olarak) için
    kanonik `{kind, item_key, title}` (`tmdb:<id>`, `steam:<id>`, `ra:<id>`, `heroic:<app_name>`,
    `lutris:<slug>`, `hc:<id|slug>`, `isbn:<kod>`, `book:<slug>-<hash8>` / `book:<hash8>` veya
    `title:<slug>-<hash8>` / `title:<hash8>`).
  * `review`: görünüme bağlı `ReviewItem` veya `null` (sahip/kısıtlı görünüm görünürlük ve gizleme
    kurallarına uyar).
* `GET …/image` → `200 image/jpeg` (önbellekteki bayt'lar; sunucu üst sınırı 512 KiB ve ≤4096×4096, ≤12 000 000 piksel; görsel yoksa `404`). Ek başlıklar:
  `Content-Security-Policy: default-src 'none'; sandbox`, `Content-Disposition: inline; filename="cover.jpg"`,
  `Cross-Origin-Resource-Policy: same-origin`.
* `GET /v1/media/config` → `{"tmdb_enabled","music_enabled","igdb_enabled","user_agent","default_user_agent","tmdb_token_set","igdb_configured","artist_image_supported":false,"auto_enabled":bool,"auto":{"last_round_at":float|null,"last_round_processed":int,"total_processed":int,"last_error":str|null,"last_results":{ready,ready_no_cover,not_found,unavailable:{<sebep>:int}},"total_results":{…},"last_rejected_host":str|null,"last_limited":{host,status,wait_seconds,at}|null}}`
  (`auto*`: arka plan otomatik zenginleştirme, bkz. MEDYA.md; `PUT`'ta `auto_enabled` ve `igdb_enabled` isteğe bağlı bool'dur, eksikse mevcut seçim korunur).
  `PUT /v1/media/config` gövde `MediaConfig` + `tmdb_token` (`str|null`, ≤4096) + `igdb_client_id` / `igdb_client_secret` (`str|null`, ≤256 ASCII alfanümerik/`_`/`-`): katı tipler; `music_enabled`
  iken `user_agent` boş olabilir (sunucu `default_user_agent` = `kapi/<sürüm> (https://github.com/BnSirius/kapi)` gönderir) ya da `^kapi/[0-9][A-Za-z0-9.\-]* \((?:https://[^\s()]+|[^\s()@]+@[^\s()@]+)\)$` biçiminde ve
  ASCII olmalı; `tmdb_enabled` token yokken veya `igdb_enabled` IGDB kimlik bilgileri yokken `400`. Yanıt güncel config.
  `DELETE /v1/media/tmdb/token` → `204` (TMDB'yi kapatır ve sırrı siler). `DELETE /v1/media/igdb/credentials` → `204` (IGDB'yi kapatır ve `media.igdb.client_id` ile `media.igdb.client_secret` sırlarını siler).
* `POST /v1/media/tmdb/test` ve `POST /v1/media/igdb/test` gövde `{}` (başka alan `400`, ≤ 256 bayt): ilgili sır yoksa `409`; ağ çağrısı sonucu
  `200 {"ok":bool}` veya `{"ok":false,"reason":<medya kodu>}`; `rate_limited` → `429`, diğer `MediaError` → `409`.
* `POST /v1/media/events/{id}/enrich` gövde `{}`: yapılandırma değişmişse/duraklatılmışsa/özellik
  kapalıysa `409`; `rate_limited` → `429`; başarıda `200` önbellek meta verisi (görsel anahtarı yok);
  sağlayıcı hatası `200 {"status":"unavailable","provider","reason"[,"rejected_host"][,"limited_host","limited_status","retry_in"][,"cached"]}` (15 dk geri çekilme; `rejected_host` yalnız `unsafe_url`, yalnız host adı); `not_found` 7 gün sonra yeniden denenir.
* Yanıtlar `MediaResponse` ile yazılır: yazmadan önce ve başlıktan sonra politika yeniden doğrulanır;
  doğrulama başarısızsa gövde `{"detail":…}` (401/403/503 dışında `bulunamadı` metni, **durum kodu
  özgün** — bkz. G9). Dışa çıkan ağ: yalnız `https://api.themoviedb.org/3/…`, Twitch/IGDB (`https://id.twitch.tv/oauth2/token`, `https://api.igdb.com/v4/games`, kapaklar için `https://images.igdb.com/igdb/image/upload/t_cover_big/<id>.jpg`) ve MusicBrainz/Cover Art
  (kesin ana bilgisayar/yol listesi, DNS sabitleme, proxy/çerez yok). Önbellek
  üst sınırları: 8192 kayıt, 128 MiB; dolunca en eski olayın kaydı yer açar.

## 10. Özet işleri

Anlam: OZETLER.md.

* **`GET /v1/summary?year=&month=&limit=&device_id=`**: `year` zorunlu 1970–9998; `month` 1–12
  (yoksa yıllık); `limit` 1–20 (varsayılan 10); `device_id` §5.3. Dönem kasa/`?tz=` saat diliminde (varsayılan **UTC**; bkz. Rust dönemi ekleri, P.4). Aynı
  (kimlik, görünüm, parametre) için canlı iş yeniden kullanılır (idempotent).
  * Hesap tamamlanırsa **`200`** + sonuç; tamamlanmamışsa **`202`** `{"status":"pending","job_id":"<uuid>"}`.
  * Sonuç: `{"period":{start,end,month,timezone:"UTC",year},"comparison":{"period","totals","usage"},
    "totals":{<tür>:{count,duration_s|null,duration_known_count,estimated_count}} (`watch` ek olarak `movies`/`episodes`/`other` taşır, her biri aynı biçimde; toplamları `watch`a eşittir; ayrıca `shows_count` = farklı dizi sayısı ve `movies.distinct_count` = farklı film sayısı),"usage":{app,domain},
    "rankings":{albums,apps,artists,books,domains,games,movies,projects,shows,tasks,tracks:
    [{name,count,seconds|null,estimated_count,id?}]},"series":[{date,counts,seconds}]}`; ≤256 KiB.
* **`GET /v1/summary/jobs/{id}`**: işi ilerletir → `200` sonuç veya `202` aynı bekleme gövdesi.
  Başka kimliğin/başka görünümün işi `404`. **`DELETE`** → `204` (işi siler; ardından politika bariyeri).
* **`409`**: iş yok sayılacak kadar eski (revizyon değişti — olay/cihaz adı/kural/görünüm — veya süre
  doldu: iş **120 sn**, tamamlanmış sonuç önbelleği **30 sn**). İş silinir; istemci yeniden başlatmalı.
* **`429`** `Retry-After: 1`: işçi dolu (tek eşzamanlı çalışma) veya canlı iş sayısı 4.
* **`422`**: bütçe — tur başı 8 sayfa × 2 000 000 SQLite adımı, iş başına 2 000 000 satır, 250 000
  grup / 32 MiB, sonuç >256 KiB.
* Her ilerletme **tek kasa mutex'i altında** çalışır; yanıt, gönderilmeden önce `valid()` ile yeniden
  yetkilendirilir (kimlik, görünüm, iş) ve `MediaResponse` bariyerinden geçer.
* `/v1/stats/*` uçları (§5.9) aynı iş deposunu kullanır: dönemi gün/hafta/ay/yıl, kovası saat/gün/hafta/ay olabilir;
  şemalar ISTATISTIK-API.md'de. `GET /v1/summary` sözleşmesi değişmedi.
* Panel akışı: `GET /v1/summary` → `202` ise 50 ms aralıkla `GET /v1/summary/jobs/{id}` (≤120 sn);
  ekran terk edilince `DELETE`.

## 11. Cihaz ve kaynak sahipliği

Sync yol haritası: SENKRON-PROTOKOL.md, MIMARI.md. Hepsi `admin` + **owner görünümüne
bağlı kimlik** ister; aksi `403` (token `view != owner`).

* **`GET /v1/device`** → `{"id":"<uuid>","name":"Bu cihaz"}` (ad yoksa `Cihaz`).
* **`PUT /v1/device`** `{"name":str}`: NFKC + kırp; 1–48 karakter; yalnız harf/rakam ve ` -_.()`;
  ham uzunluk ≤192; aksi `400`. Yanıt `{"id","name"}`. Özet revizyonunu artırır; **gizlilik nesli artar
  ve tüm SSE akışları kapanır**.
* **`GET /v1/sources/{name}/handoff`** → saklı devir kaydı (aşağıdaki biçim) veya `404`.
* **`POST /v1/sources/{name}/release`** `{"target": "server" | "<uuid>"}`: yalnız devredilebilir kaynaklar
  (`activitywatch`, `heroic`, `lutris` hariç; runner'da yoksa `404`); hedef yerel cihaz olamaz, kaynak bu cihazda olmalı.
  Hata: `409` (sahiplik çatışması, hedef=yerel, kaynak bu cihazda değil, bekleyen Steam kaydı…), `400`
  (geçersiz kimlik/devredilemez/bütçe). Yanıt devir kaydı:
  `{"version":1,"source","issuer":<yerel id>,"target","generation":n+1,"cursor":{…}}`; kaynak
  kapatılır (`enabled=false`), kimlik bilgileri silinir, `source_handoffs`'a yazılır.
* **`POST /v1/sources/{name}/claim`** gövde = devir kaydı (tam bu altı anahtar, ≤2 MB): hedef bu cihaz
  olmalı, `issuer ≠ yerel`, `generation > mevcut` (veya yerelde bırakılmışsa daha yeni); başarıda sahiplik
  yerele geçer, kaynak **kapalı** ve kimlik bilgileri boş kalır, imleç `source:<ad>:resume`'a yazılır.
  Yanıt `describe()`: `{"owner":<id|"server"|null>,"generation":n,"owner_label":"Devredilmeyi bekliyor|
  Sunucuda|Bu cihazda toplanıyor|<ad> cihazında","local":bool}`. Hatalar `409`/`400` yukarıdaki gibi.
* `owner` alanı yalnız `owner` görünümlü admin için `GET /v1/sources` ve `GET /v1/sources/{ad}` yanıtına
  `"ownership"` olarak eklenir.
* `ownership.collector` (isteğe bağlı, içeriksiz): yalnız senkron grubu açıkken, `activitywatch` dışında ve
  sahibi belliyken (`owner` ≠ null) eklenir: `{"device_id":<id|"server">,"name":str,"is_self":bool}`
  (`name` = o cihazın görünen adı; sunucu için `"Sunucu"`). Senkron kapalıyken yanıt değişmez. Panel,
  `local=false` iken kart üstünde "Bu kaynağı şu an <ad> topluyor; bu cihaz toplamıyor." der, durumu
  "Başka cihazda" yazar ve ayar/bağlantı eylemlerini kilitler (sahiplik aktarma kontrolleri açık kalır).
* Başka cihazda toplanan kaynakta `PUT`, `test`, Trakt auth → `400` (`OwnershipConflict` bir
  `ValueError`'dır; `release/claim` ise `409`, G7).
* Başarılı release/claim durumu yayımlar (`status` olayı); SSE kapatılmaz.

## 12. Kaynaklar

* Kaynak adı: runner'da yoksa (runner `null` dahil) `404`. Runner bağlı değilse `GET /v1/sources` `[]`.
* **`GET /v1/sources`** → `[{"name","ownership?","enabled":bool,"status":SourceStatus}]` (ada göre).
* **`GET /v1/sources/{ad}`** → `{"settings":{…},"status":SourceStatus,"ownership?":{…}}`. `settings`
  yalnız yapılandırmadır: anahtarı `secret|token|password|api_key|client_id|authorization|credential`
  içeren her alan **süzülür**, istisna yalnız `*_set` biçimli **bool** alanlardır (`api_key_set`,
  `client_id_set`, `client_secret_set`, `steamid64_set`, `token_set`). Sırlar hiçbir yanıtta geri dönmez.
* **`PUT /v1/sources/{ad}`** gövde: ayar nesnesi (kısmi; mevcut değerlerin üzerine yazılır). Yaşam döngüsü
  mutex'i altında ayarlar yazılır → `runner.reload(ad)` → durum yayımlanır → yeni `GET` yanıtı. Hatalar:
  `400` (model doğrulaması dahil doğrulama hatası, sahiplik çatışması, "aynı anda yalnız bir müzik
  kaynağı etkin olabilir" ve aşağıdaki geçmiş çekme/`replace_music_source` hataları), `404`.
  Reddin nedeni biliniyorsa `400` gövdesi `{"detail": <o nedene özgü sabit Türkçe metin>, "code": "FIELD_INVALID", "reason": "<snake_case>"}` olur
  (`reason` ⊂ `^[a-z0-9_]{1,64}$`; `detail` kullanıcı girdisi içermez, panel `reason` ile kendi metnini seçer):
  `listenbrainz_username_required`, `listenbrainz_username_invalid`, `invalid_user_agent`, `lastfm_username_required`,
  `lastfm_username_invalid`, `lastfm_api_key_invalid`, `selfhosted_url_required`, `selfhosted_url_invalid`,
  `selfhosted_api_key_invalid` (maloja/koito), `steam_api_key_invalid`, `steam_id_invalid`, `heroic_config_dir_invalid`, `lutris_db_path_invalid`, `hardcover_token_invalid`,
  `superproductivity_url_invalid`, `superproductivity_token_invalid`, `superproductivity_timezone_invalid`,
  `trakt_app_invalid`, `another_music_source_enabled`. Bunların dışındaki reddedilmelerde (bilinmeyen alan, tür/aralık hatası,
  başka cihazda toplanan kaynak vb.) `reason` yoktur ve gövde eskisi gibi `{"detail": "geçersiz istek", "code": "FIELD_INVALID"}`'dir.
  Anahtar/token'ın **eksik** olması bir ret değildir (kaynak açılır, durumunda `*_key_missing`/`*_auth_required` nedeni görünür). Sırlar yazma-yalnızdır (`api_key`, `token`, `client_id`, `client_secret`,
  `steamid64`; ayar sonrası yanıtta yalnız `*_set`).
* **Atomik müzik kaynağı geçişi (`replace_music_source`).** Müzik kaynaklarının `PUT` gövdesinde isteğe
  bağlı `"replace_music_source": true`. Bu bir **istek bayrağıdır**, ayar değildir: ayarlara
  yazılmaz, hiçbir yanıtta geri dönmez. Başka bir müzik kaynağı etkinken bu kaynak açılıyorsa `400`
  yerine eski kaynak **aynı veritabanı işleminde** kapatılır (`enabled=false`; normal kapatmayla aynı
  yol: çalışan görev iptal edilir, sahiplik denetim noktası ve durum yayımı aynen uygulanır, verisi ve
  kimlik bilgileri silinmez), sonra bu kaynak açılır; ikisinden biri başarısızsa hiçbiri değişmez.
  Bayrak yoksa eski `400` ("aynı anda yalnız bir müzik kaynağı etkin olabilir") korunur: eski kaynak
  kendiliğinden kapanmaz. Bayrak `true` dışında bir değerse (`false`, metin, sayı, `null`) ya da müzik
  dışı bir kaynağa verilirse `400`. Kapatılacak kaynak bu cihazda toplanmıyorsa da `400` (genel ayar hatası). Etkin başka müzik kaynağı yoksa bayrak etkisizdir.
* **Tek kullanımlık geçmiş çekme (K17, 23 Kasım 2026).** `lastfm`, `listenbrainz`, `maloja`, `koito`,
  `trakt` ve `activitywatch` iki alan taşır; eski `backfill_days_on_first_enable` kaldırıldı:
  * `backfill_on_first_enable`: `"none"` (varsayılan) \| `"days"` \| `"all"` \| `"previous_source"`.
    `all` lastfm/listenbrainz/maloja/koito/trakt'ta, `previous_source` yalnız dört müzik kaynağında
    (diğerlerinde ve geçersiz değerde `400`). activitywatch `none` \| `days` \| `all` (`all`: en eski kova `created` saatinden, yoksa 365 gün; `previous_source` `400`).
  * `backfill_days`: yalnız kip `days` iken anlamlı, `1–36500` (activitywatch `1–90`); `days` iken
    eksik/`0`/aralık dışı `400`. Başka kipte gönderilirse hata değil `0`'a sıfırlanır.
  * Tek kullanımlıktır: kaynak ilk kez etkinleştirilirken (ya da kimlik değişince / etkinken yeniden
    istenince) uygulanır, aynı işlemde `none` / `0`'a döner; kaynak kapalıyken kaydedilen istek
    etkinleştirmeye kadar saklı kalır.
  * `days`: şimdi eksi N gün. `all`: kaynağın verebildiği en eski noktadan (Unix 0; Last.fm `from=0`,
    ListenBrainz `max_ts` ile en yeniden geriye, Maloja/Koito `from` 1970, Trakt `start_at` 1970);
    sayfa sayfa, turlar arası kaldığı yerden sürer (`*_backfill_pending`). `previous_source`: bu kaynak
    hariç diğer müzik kaynaklarının (`scrobble` dahil) kayıtlı son dinlemesinden **1 sn sonrası**;
    hiç önceki müzik olayı yoksa `400` ("Önceki müzik kaynağına ait dinleme yok"), ayar değişmez.
  * Depoda eski `backfill_days_on_first_enable` ile kaydedilmiş kaynak ayarları şema göçü 19 ile dönüştürülür (`> 0` → `days` + `backfill_days`, kaynağın sınırına kırpılır; `0`/`null` → anahtar silinir). Kaynak ayarları senkronla taşınmaz; devir kaydı yalnız imleç taşır.
  * Kaynaklar arası otomatik birleştirme/dedup yoktur: aynı dinleme iki kaynaktan çekilirse iki kez sayılır.
* **Ayar alanları ve sınırları** (`spec/openapi/wire-models.json`, `*Settings`):

| Kaynak | Alanlar (varsayılan; sınır) | `test` adayı (`test_fields`) |
|---|---|---|
| activitywatch | `enabled`(false), `base_url`(`http://127.0.0.1:5600`), `hostname`(null), `poll_seconds`(5; 2–60), `hyprland_listener`(true), `browser_apps`([]), `backfill_on_first_enable`(`none`; `none\|days\|all`), `backfill_days`(0; 1–90 `days` iken) | `base_url` |
| lastfm | `enabled`, `username`(""; ≤15), `api_key`(yazma-yalnız), `poll_seconds`(30; 15–300), `backfill_on_first_enable`(`none`; `none\|days\|all\|previous_source`), `backfill_days`(0; 1–36500 `days` iken) | `username`, `api_key` |
| listenbrainz | `enabled`, `username`(≤64; açarken zorunlu), `user_agent`(""; ≤256; isteğe bağlı, boşsa varsayılan `kapi/<sürüm> (https://github.com/BnSirius/kapi)` gider), `poll_seconds`(30; 15–300), `backfill_on_first_enable`, `backfill_days` (lastfm ile aynı) | `username`, `user_agent` |
| maloja | `enabled`, `base_url`(""; ≤256, §12.1), `api_key`(yazma-yalnız, isteğe bağlı; ≤512; `""` siler), `poll_seconds`(30; 15–300), `backfill_on_first_enable`, `backfill_days` (lastfm ile aynı) | `base_url`, `api_key` |
| koito | `enabled`, `base_url`, `api_key`, `poll_seconds`, `backfill_on_first_enable`, `backfill_days` (maloja ile aynı) | `base_url`, `api_key` |
| trakt | `enabled`, `poll_seconds`(60; 30–600), `backfill_on_first_enable`(`none`; `none\|days\|all`), `backfill_days`(0; 1–36500 `days` iken); `client_id`, `client_secret` yazma-yalnız (≤512) | `client_id`, `client_secret` |
| steam | `enabled`, `poll_seconds`(300; 60–3600), `api_key`, `steamid64` (yazma-yalnız) | `api_key`, `steamid64` |
| retroachievements | `enabled`(false), `username`(""; ≤64 ASCII `[A-Za-z0-9_]`), `api_key`(yazma-yalnız; ≤128), `poll_seconds`(300; 60–86400) — bulut kaynağı, devredilebilir ve sunucu rolünde çalışabilir | `username`, `api_key` |
| heroic | `enabled`(false), `config_dir`(null; mutlak yerel yol, `..` yok, ≤4096), `poll_seconds`(300; 30–86400) | `config_dir` |
| lutris | `enabled`(false), `db_path`(null; mutlak yerel yol, `..` yok, ≤4096), `poll_seconds`(300; 30–86400) | `db_path` |
| game_scrobble | `enabled`(false), `now_ttl_seconds`(7200; 60–43200), `poll_seconds`(15–3600 kabul edilir, etkisiz) — itme ucu ayarı, bkz. §5.8a; `test` yok | — |
| hardcover | `enabled`, `poll_seconds`(60; 60–3600), `token` (yazma-yalnız) | `token` |
| scrobble | `enabled`(false), `username`(`kapi`; 1–64) — alma ucu ayarı, bkz. §5.8; `test` yok; `replace_music_source` istek bayrağını kabul eder | — |
| superproductivity | `enabled`, `base_url`(`http://127.0.0.1:3876`), `poll_seconds`(60; 15–3600), `timezone`(UTC; 1–128), `day_start_hour`(0; 0–23), `token` (yazma-yalnız) | `base_url`, `token` |

  (Kaynak başına tüm iş kuralları — URL kısıtları, kullanıcı adı biçimleri — kaynak dosyasında ve
  ilgili belgede; burada yalnız dış alan/sınır tablosu verilmiştir.)
* **`DELETE /v1/sources/{ad}/data`** → `200 {"deleted": <silinen olay+anlık görüntü satırı>}`; kaynağın olaylarını
  ve anlık görüntülerini siler (ayarları/sırları değil). `superproductivity` için owner akışlarına
  `productivity` sinyali gider. Sahiplik denetimi yoktur.
* **`POST /v1/sources/{ad}/test`** gövde: aday nesne (yok/boş = kayıtlı ayarlar; `test_fields` dışı anahtar
  `400`); zaman aşımı kaynağa özgü `round_timeout` (varsayılan 30 sn: activitywatch, lastfm, hardcover, trakt, heroic, lutris;
  listenbrainz, maloja, koito 25; steam, retroachievements 60; superproductivity 25; aşılırsa `504`). Yanıt `200`, **her zaman** `{"ok":bool,"reason":kod|null,…}`
  ve kaynağa özgü ek alanlar: activitywatch `watchers:{ad:bool}`; lastfm `has_history`, `latest_at`,
  `now_playing`; listenbrainz, maloja, koito, retroachievements `has_history`, `latest_at`; steam `library_visible`, `game_count`, `now_playing`;
  heroic, lutris `game_count`;
  trakt `client_ok`, `connected`, `connected_ok`, `secret_checked`; hardcover/superproductivity yalnız `ok`/`reason`.
  Hız sınırı 3 sn/kaynak (§3.3). Test, depoya hiçbir şey yazmaz.
* **Trakt cihaz-kodu yetkisi** (`/v1/sources/trakt/auth`, yalnız `trakt`; kaynak adı sabit):
  * `GET` → `{"state":"none|pending|connected|expired","reason":kod|null}`.
  * `POST` → cihaz kodu başlatır: `{"user_code","verification_url","expires_in":sn}` (panel sonucu 2 sn
    aralıkla `GET` ile yoklar).
  * `DELETE` → Trakt'ta belirteci iptal eder (200/204/401/404 kabul), yerel OAuth sırrını siler; yanıt
    `GET` ile aynı `{"state":"none","reason":null}`; kaynak etkinse durumu `degraded/trakt_auth_required` olur.
  * Hatalar: §6.3 (`400` gövde `detail=<kod>`; `409` duraklatılmış; `404` runner yok / sahiplik `400`).
  `GET` dışında durum yayımlanır.

### 12.1 Kendi sunucun: Maloja ve Koito (S.1, S.2)

Kod: `crates/kapi-sources/src/selfhosted.rs`. İki kaynak da
müzik kaynağıdır (tek müzik kaynağı kuralı), salt okunurdur ve `ownership` kalıbına uyar (diğer bulut kaynakları gibi
devredilebilir; başka cihazdaysa `PUT`/`test` `400`).

* **`base_url`**: yalnız `http`/`https`; kullanıcı adı/parola, `?`, `#`, `\`, boşluk/kontrol/ASCII dışı karakter, `..`
  veya boş yol parçası, port `0`, ≤ 256 karakter yok; isteğe bağlı yol öneki. Kayıt biçimi sondaki `/` olmadan
  (`https://alan.adi:8443/koito`). Boş değer yalnız kaynak kapalıyken geçerlidir (`enabled` + boş adres `400`).
* **Adres politikası** (SSRF): loopback, özel (RFC 1918, ULA, CGNAT/Tailscale) adresler **izinli** — sunucu genellikle
  yerel ağdadır. `0.0.0.0`/`::`, çok noktaya yayın, yayın, link-local (`169.254.0.0/16` bulut metadata, `fe80::/10`) ve
  bunların IPv4-eşlenmiş/NAT64/6to4 gömülü biçimleri `base_url` doğrulamasında `400`; ad olarak verilen adreslerde aynı
  denetim `ReqwestTransport`'un DNS çözümleyicisinde, bağlantıda kullanılan adresler üzerinde yapılır (tüm kaynaklar için).
  Yönlendirme izlenmez, proxy yok, yanıt sıkıştırması reddedilir, istek başına 5 sn / yanıt ≤ 2 MiB / tur 25 sn.
* **`api_key`** yazma-yalnızdır (yanıtta yalnız `api_key_set`); `""` kayıtlı anahtarı siler, gönderilmezse korunur.
  Koito'da `Authorization: Token <anahtar>` başlığıyla, Maloja'da (başlık biçimi yok) `key=` sorgu parametresiyle yalnız
  kullanıcının kendi sunucusuna gider; günlüğe, hata iletisine ve ayar yanıtına girmez. Devirde (`release`) silinir.
* **Okuma**: Maloja `GET /apis/mlj_1/scrobbles?perpage&page(0 tabanlı)&from=YYYY/MM/DD` (gün çözünürlüklü; kapi iki gün
  pay bırakıp saniye süzmesini kendisi yapar); Koito `GET /apis/web/v1/listens?limit&page(1 tabanlı)&from&to`
  (unix saniye) ve `GET /apis/web/v1/now-playing`. Sayfa boyutu 200, tur başına ≤ 4 sayfa, pencere başına ≤ 1000 sayfa.
  Saklanan: sanatçı(lar), parça, albüm (yalnız Maloja), zaman; `source` = `maloja`/`koito`, `type=listen`,
  `kind=instant`.
* **İmleç** `source:<ad>:state`: `{"collect_since","watermark","pending?":{"from","to","page"}}`. Devir/senkron imleci
  yalnız `collect_since` ve `watermark` taşır (`account` yoktur).
* **Bağlantı testi** (`POST /v1/sources/{ad}/test`, aday `base_url`/`api_key`): Maloja'da anahtar varsa önce
  `GET /apis/mlj_1/test?key=` (403 → `maloja_invalid_key`), sonra tek satırlık geçmiş isteği; Koito'da tek satırlık
  geçmiş isteği. Yanıt `{"ok","reason","has_history","latest_at"}`. Adres yoksa `<ad>_settings_required`.
* **Tanınmayan yanıt**: şekil beklenenden farklıysa (Koito kararsız bir API'dir) tur `*_invalid_response` ile durur;
  hiçbir olay yazılmaz, imleç ilerlemez. Hata kodları §6.3.

### 12.2 Yerel oyun kütüphaneleri: Heroic ve Lutris

Kod: `crates/kapi-sources/src/heroic.rs`, `crates/kapi-sources/src/lutris.rs`, `crates/kapi-store/src/ownership.rs`.
İkisi de yalnız masaüstü/yerel kaynaklardır (`LOCAL_ONLY_SOURCES`): devredilemezler (`release`/`claim` yok),
sunucuya taşınmazlar ve `--role server` rolünde `server_role_disabled: true` (`reason: "server_role"`) olarak
listelenirler; mutasyon uçları (`PUT`, `test`, `DELETE …/data`) `409 SERVER_ROLE_LOCAL_SOURCE` döner.

* **Heroic (`heroic`)**: `<config_dir>/store/timestamp.json` içinden toplam oynama dakikalarını (`totalPlayed`) ve
  yerel Epic (Legendary: `legendaryConfig/legendary/installed.json`, `store_cache/legendary_library.json`),
  GOG (`gog_store/installed.json`, `store_cache/gog_library.json`), Amazon (Nile: `nile_config/nile/installed.json`,
  `store_cache/nile_library.json`) ile Sideload (`sideload_apps/library.json`) metadata dosyalarından başlık ve
  platform bilgisini salt okunur okur. `config_dir` boşsa sırayla `$XDG_CONFIG_HOME/heroic`, `~/.config/heroic` ve
  `~/.var/app/com.heroicgameslauncher.hgl/config/heroic` dizinlerini arar.
* **Lutris (`lutris`)**: yerel `pga.db` SQLite veritabanını `SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX`,
  `PRAGMA query_only = ON` ve 2000 ms `busy_timeout` ile salt okunur açar; Steam toplayıcısıyla çift sayımı önlemek
  için `runner = 'steam'` (büyük/küçük harf duyarsız) oyunlarını hariç tutar. `db_path` boşsa sırayla
  `$XDG_DATA_HOME/lutris/pga.db`, `~/.local/share/lutris/pga.db` ve
  `~/.var/app/net.lutris.Lutris/data/lutris/pga.db` yollarını arar.
* **Olay üretimi**: her iki toplayıcı da taban çizgisi (baseline) alındıktan sonra (arada duraklatma veya
  yeniden tabanlama yoksa) yalnız pozitif oynama süresi farklarından gözlem anında biten tahmini `game`
  (`kind: "span"`, `estimated: true`) olayları üretir.

## 13. Tray, yerel kontrol kanalı, CLI

### 13.1 Tray süreci

Belge: TRAY.md.

* **Başlatma**: sunucu yaşam döngüsünün başında, yalnız yerel kontrol kimliği (§13.2) oluşturulabildiyse
  `launch_tray(host, port, data_dir, enabled)`. Koşullar: `--no-tray` değil, adres loopback, `WAYLAND_DISPLAY`
  veya `DISPLAY` var, aynı dizinde `kapi-tray` ikilisi var (başlatılır, `crates/kapi-desktop/src/lifecycle.rs`; alt süreç `kapi-tray --host H --port P --parent-pid <pid> --data-dir <mutlak>`). Aksi sessizce başlatılmaz (günlük: "Tray başlatılmadı: …").
  Stdin/stdout/stderr `DEVNULL`. Sunucu kapanırken `terminate()`, 3 sn sonra `kill()`.
* **Tek örnek**: `$XDG_RUNTIME_DIR/kapi/tray-<port>.lock` (`flock` LOCK_EX|LOCK_NB, 0600, kök dizin 0700 ve
  kullanıcıya ait olmalı); kilit alınamazsa süreç `0` ile çıkar. Ebeveyn (`getppid`) değişirse tray çıkar.
* **İstemci**: `TrayClient` yalnız loopback `http(s)` taban adresi kabul eder (kullanıcı adı/parola/yol/sorgu
  yok; `localhost` → `127.0.0.1`'e sabitlenir; ortam proxy'si yok, yönlendirme yok, 3 sn zaman aşımı,
  yanıt ≤256 KiB). **Yoklama 5 sn** (`POLL_SECONDS`). Her çağrıda önce sunucu doğrulanır (§13.2).
* **Durum haritası**: `/health` kilitliyse `locked`; aksi `GET /v1/status` (L kimliğiyle): `503→locked`,
  `401/403→auth_error`, diğer ≠200 `degraded`, ağ hatası `unreachable`, doğrulama başarısız `unverified`;
  `200`'de `kapi.locked`/`kapi.paused` (bool) ve `sources.activitywatch.{enabled,state}` ile
  `locked|paused|degraded|active`.
* **Komutlar**: `pause` (`{"minutes":15|60|null}`), `resume`, `lock` → ilgili `POST /v1/{pause|resume|lock}` (L kimliği),
  beklenen `204`; ardından yeniden yoklama. "Paneli aç" `http://H:P/panel`.
* Tray UI metinleri ve simge adları (`normal|grey|paused|error`) tray kaynağındadır; uygulama dışı API
  değildir ama Rust tray (varsa) aynı durum→simge/metin tablosunu korumalıdır.
* **Oturum açılışı** (tray menüsü ↔ sunucu): XDG `autostart/kapi-tray.desktop` (tray) ve systemd kullanıcı
  servisi `kapi.service` (sunucu, §13.3).

### 13.2 Yerel kontrol kanalı (loopback)

* **Güven çapası** `$XDG_RUNTIME_DIR/kapi/` (kullanıcıya ait, 0700, `O_NOFOLLOW`). Sunucu başlarken
  32 rastgele bayt üretir, `server-<port>.key` dosyasına atomik yazar (geçici ad `.identity-<hex>` →
  `os.replace`; 0600, `nlink=1`, boyut 32) ve kapanırken **kendi inode'unu** siler. Dizin yok/güvensizse sır
  yoktur: tray kimlik doğrulayamaz (sunucu ve panel çalışır; `POST /v1/identity` `503`).
* **Sunucu kimlik kanıtı**: istemci 32 rastgele baytı base64url (dolgusuz, 43 karakter) olarak
  `POST /v1/identity`'ye yollar; yanıt `{"proof": base64url(HMAC-SHA256(secret, "kapi-identity-v1" ‖ nonce ‖ port_be16))}`.
  İstemci kendi hesabıyla sabit zamanlı karşılaştırır; uyuşmazlık = sunucu doğrulanamadı.
* **Yerel kontrol bearer'ı**: `"kapi_local_" + base64url(HMAC-SHA256(secret, "kapi-local-control-v1" ‖ port_be16))`
  (toplam 54 karakter). Sunucu bunu token deposuna bakmadan, sabit zamanlı karşılaştırmayla kabul eder;
  bilgi `TokenInfo("local-control", scopes={"control"}, view="owner")`. Kullanılabildiği uçlar: `GET /v1/status`,
  `POST /v1/pause`, `POST /v1/resume`, `POST /v1/lock`. Diğerleri `403`. Port, `--port` ile verilen
  `identity_port`'tur (varsayılan 8765).
* Kimlik dosyası okuma kuralları (tray): dizin/dosya kullanıcıya ait, mod tam 0700/0600, `nlink=1`, boyut tam 32.

### 13.3 CLI

Betik adları: `kapi`, `kapi-tray`.

Çıkış kodları: başarı `0`; `CliError`/`DesktopError` ve diğer tüm hatalar `2` (mesaj stderr'e sabit
Türkçe); geçersiz komut hatası `Geçersiz komut`. Parola **yalnız** gizli istemden (`getpass`) okunur.

| Komut | Seçenekler | Davranış |
|---|---|---|
| `kapi --version` | | `kapi <sürüm>` |
| `kapi init --data-dir D` | | `D` doluysa hata; parola ≥8 karakter; kasa oluşturur; **kurtarma anahtarını bir kez** yazdırır |
| `kapi serve --data-dir D [--host 127.0.0.1] [--port 8765] [--unlock-with-device] [--no-tray] [--role server] [--allowed-host AD] [--trusted-proxy IP/CIDR] [--max-connections N] [--config kapi.toml]` | port 1–65535; `--role server` + `--unlock-with-device` yasak (K4, çıkış 2); `--max-connections` aşımı: `503` + `Retry-After: 5` + `Connection: close` (K2); loopback dışı host'ta uyarı | Rust sunucusu Tokio TCP dinleyicisini açar. `--demo` kipi henüz yoktur. |
| `kapi device {enroll\|revoke\|status} --data-dir D` | parola istemi | Secret Service'e cihaz anahtarı kaydı/iptali/durum |
| `kapi autostart {enable\|disable\|status} --data-dir D [--port 8765]` | | `~/.config/systemd/user/kapi.service` yazar, `systemctl --user` çağırır |
| `kapi token create --data-dir D --name N --scope S…` | `S` ∈ admin/read/control/scrobble.write/game_scrobble.write (tekrarlanabilir; `scrobble.write` ve `game_scrobble.write` yalnız tek başına) | token'ı **bir kez** yazdırır (`owner` görünümü) |
| `kapi token list --data-dir D` | | JSON (tek satır) liste (`HTTP /v1/tokens` ile aynı alanlar; zaman `str(datetime)` biçimi) |
| `kapi token revoke NAME --data-dir D` | | ad veya id ile iptal |
| `kapi export --data-dir D [--format ndjson\|csv] [--kind K] [--start T] [--end T] [--out FILE]` | sırlar dışarı çıkmaz (bkz. P.5) | akış olarak NDJSON veya tek tür CSV dışa aktarımı |
| `kapi query --data-dir D --kind timeline\|usage\|now [--view V] [--type T] [--start S] [--end E] [--limit N]` | `--view` varsayılanı `owner` (bilinmeyen/devre dışı görünüm hata verir); `--limit` 1–1000 (varsayılan 100); `--type` yalnız `timeline` ile; `--start`/`--end` `now` ile kullanılamaz | gizli parola istemiyle kasayı açar; görünüme bağlı salt-okunur JSONL (satır başına bir JSON nesnesi) yazar |
| `kapi mcp [--url URL] [--token-env VAR \| --token-file FILE]` | `--url` varsayılanı `http://127.0.0.1:8765` (yalnız loopback `http://` veya `https://`); `--token-env` varsayılanı `KAPI_MCP_TOKEN` (`--token-file` sembolik bağ reddeder, ≤4096 B; token CLI argümanı olarak alınmaz) | kasayı doğrudan açmaz; `read` token'ıyla HTTP `GET` üzerinden görünüme bağlı salt-okunur stdio JSON-RPC 2.0 MCP sunucusu çalıştırır (`kapi_status`, `kapi_now`, `kapi_timeline`, `kapi_summary`, `kapi_stats_top`, `kapi_wrapped`) |
| `kapi import --data-dir D --format F --input FILE [--dry-run] [--json]` | `F` ∈ `spotify\|goodreads\|storygraph\|letterboxd\|backloggd\|hltb`; girdi ≤64 MiB ve ≤500.000 kayıt | çevrimdışı tek seferlik geçmiş içe aktarımı; `never-store` kurallarını ve `dedup_key` tekilleştirmesini uygular (idempotent; `--dry-run` yazmadan önizler) |
| `kapi game-wrap --game AD [bayraklar] -- <komut...>` | `--game` (≤300, zorunlu), `--platform` (≤64), `--external-id` (≤128), `--url` (varsayılan `http://127.0.0.1:8765`; yalnız loopback `http://` veya `https://`), `--token-env` (varsayılan `KAPI_GAME_TOKEN`) \| `--token-file` (≤4096 B, normal dosya; `--token` reddedilir ve iki bayrak birlikte verilmez), `--min-seconds` (varsayılan `30`, 0–604800), `--dry-run` | sarmalanan oyun komutunu çalıştırmadan önce `playing_now`, bitince `stopped` ve süre ≥ `--min-seconds` ise `session` (`client: "kapi-game-wrap"`, `estimated: false`) gönderir (`POST /v1/games/scrobble`); alt komut çıkış kodunu korur (başlatılamazsa `127`, geçersiz argümanda `2`) |
| `kapi update check [--data-dir D]` | `--data-dir` yalnız sonucun önbelleğe yazılacağı yeri seçer; kasa parolası istenmez | imzalı `latest.json`'u alır (ayar kapalıyken de), sürümü ve kuruluma göre komutu yazar; imza/ağ hatasında çıkış 2 |
| `kapi update apply [--data-dir D]` | yalnız tar.gz kurulumu (`kapi.package-type` = `tarball`) | arşivi indirir, SHA-256'yı imzalı bildirimle doğrular, `kapi` (ve yanındaki `kapi-tray`) ikilisini atomik değiştirir; diğer kurulumlarda çıkış 2 |
| `kapi` (argümansız) | | `<libexec>/kapi-app` varsa masaüstü uygulamasını başlatır; yoksa her zamanki kullanım hatası (çıkış 2) |
| `kapi-tray [--host H] [--port P]` ve `kapi-tray autostart {enable\|disable\|status}` | | tray süreci / XDG autostart girdisi (`Etkin`/`Kapalı`) |

Systemd birimi: `ExecStart="<kapi>" serve --data-dir "<D>" --port <P>
--unlock-with-device`, `Restart=on-failure`, `RestartSec=5`, `NoNewPrivileges=yes`, `PrivateTmp=yes`,
`After=graphical-session.target`, `WantedBy=default.target` (`%`→`%%`, `$`→`$$`, `"`/`\` kaçışlı).

## 14. Ayarlar, ortam değişkenleri, varsayılanlar

| Öğe | Değer / davranış | Kaynak |
|---|---|---|
| Bağlama adresi / port | `127.0.0.1` / `8765` (`--host`, `--port`) | cli |
| İzinli Host adları | `127.0.0.1`, `localhost`, `[::1]` (CLI ile değiştirilemez; `create_app(allowed_hosts=)`) | sess |
| SSE ping boşta süresi / durum aralığı | 15 sn / 5 sn (`ping_interval`, `status_interval`; test ucu parametreleri) | app |
| Cihaz kilit açma yeniden deneme | 6 deneme × 10 sn (`--unlock-with-device`; kimlik keyring kilitliyken) | app |
| Veri dizini | `--data-dir` (zorunlu, örtük konum **yok**); içinde `kapi.keys.json` ve `kapi.db` (SQLCipher) | cli, store |
| Çalışma zamanı dizini | `$XDG_RUNTIME_DIR` (mutlak, kullanıcıya ait, 0700) altında `kapi/server-<port>.key`, `kapi/tray-<port>.lock` | ident, tray |
| Yapılandırma dizini | `$XDG_CONFIG_HOME` veya `~/.config`: `systemd/user/kapi.service`, `autostart/kapi-tray.desktop` | desktop, tray |
| Masaüstü adları | `$XDG_DATA_HOME`/`$XDG_DATA_DIRS`/`$LANG` (yalnız uygulama adı çözümü, activitywatch) | sources |
| Hyprland | `$HYPRLAND_INSTANCE_SIGNATURE`, `$XDG_RUNTIME_DIR` (dinleyici; API değil) | activitywatch |
| Grafik oturumu (tray) | `$WAYLAND_DISPLAY` veya `$DISPLAY` | desktop/tray |
| Parola | ≥8 karakter (`init`); KDF parametreleri `DEFAULT_KDF_PARAMS` | cli, vault |
| Demo | Rust sunucusunda `--demo` kipi henüz yoktur | cli |
| Paket sürümü | `Cargo.toml` sürümü (`kapi --version`) | cli |

`KAPI_*` ortam değişkenleri yalnız sunucu yapılandırmasını (`kapi serve`, bkz. `docs/DOCKER.md`) taşır; API sözleşmesini değiştirmez. Telemetri kapalı.

## 15. Rust uygulayıcısı için davranış tuzakları

1. **`int()` gevşekliği**: `limit`, `year`, `month`, `minutes` dışındaki (metin alınan) sayısal
   sorgular gevşek bir `int(str)` ayrıştırması kullanabilir: baştaki/sondaki boşluk, `+`, alt çizgi (`5_0`), Unicode rakamlar
   kabul edilir; `"٥"` → 5. Rust'ta kasıtlı alt küme belirlenmeli (G7).
2. **`datetime.fromisoformat`**: geniş bir ISO alt kümesi kabul edilebilir (`Z`, ±HH:MM, ±HHMM,
   boşluk ayırıcı, 1–6 hane kesir, hafta tarihleri). Saat dilimsiz → `400`.
3. **`/v1/resume`, `…/test`**: gövdesiz `Content-Length: 0` **ve** `Transfer-Encoding` yok; JSON tipi aranmaz.
4. **Anahtar sırası**: `json_text` (SSE, medya, özet) anahtarları sıralar; genel dönüşler (liste/dict)
   ekleme sırasını korur ve boşluk içerir (`{"a": 1}` yerine kompakt değil). İstemciler sıraya bağlı değildir
   ama altın testler için SSE çerçeveleri tam metin eşit olmalıdır.
5. **Yanıt ayrımı**: Model çıktısı (zaman `Z`) ile genel `datetime` çıktısı (zaman
   `+00:00`) farkı (§1).
6. **`204` yanıtlar** gövdesizdir; `POST /v1/rules` ve `POST …/views/{id}/rules` `201` gövdeleri farklıdır
   (`{}` ve `{field,value}`).
7. **Kimlik/yetki sırası**: önce kilit (`503`), sonra Host (yalnız belirli yollar), sonra gövde sınırı
   (`413/400`), **sonra** kimlik (`401`) — yani kimlik doğrulanmamış istemci de `413`/`400` alabilir
   (`anon_pause_bad_body` → `400`, geçerli gövdeyle `401`).
8. **`authorize` dışındaki 403**: görünüm yok (token'ın görünümü silinmiş/devre dışı), owner-only uçlar,
   CSRF/Origin.
9. **Mutex modeli**: Tek bir kasa kilidi ve ayrı bir yaşam döngüsü kilidi kullanılır; async beklemeler
   RLock altında yapılmaz. Rust'ta eşdeğer serileştirme gereklidir (özellikle `lock` ↔ `unlock` ↔ akış
   yetki yeniden doğrulaması).
10. **Gizlilik bariyeri** (§7.5) işlevsel bir güvenlik özelliğidir; "iyileştirme" amacıyla kaldırılmamalıdır.

## 16. Tutarsızlıklar ve karar noktaları

Her madde: gözlem → gerekçeli öneri.

* **G1 — `error` kodu yok, yalnız `detail` metni.** Hatalar `{"detail":"<Türkçe sabit>"}`; makine
  okunur kod yalnız Trakt auth ve `reason` alanlarında. *Öneri:* R4'te `detail` metinlerini **birebir**
  koru (panel `detail`'ı doğrudan gösterir ve 401/403/429/503'ü durum koduyla eşler). Makine kodu
  gerekirse sonraki sürümde ek `code` alanı eklenir (geriye uyumlu).
* **G2 — OpenAPI hata şemaları yanlış.** `openapi.json` `422 HTTPValidationError` ilan eder; gerçek
  davranış `400 {"detail":"geçersiz istek"}`; `401/403/404/409/413/429/503/504`, SSE biçimi, cookie
  güvenlik şeması, panel yolları şemada yok. *Öneri:* `openapi.json` **ham üretilmiş girdi** olarak kalsın
  (değiştirme); bu belge ve `probe-synthetic.json` sözleşmedir; Rust OpenAPI'si yazılacaksa 400'ü
  yansıtsın.
* **G3 — `/openapi.json` kimliksiz ve Host denetimsiz.** Kilit açıkken herkes (loopback'e erişen her
  yerel süreç) tüm uç envanterini okur; `docs_url=None` ile niyet "belge yok" idi. Panel/CLI/tray
  kullanmıyor. *Öneri:* Rust'ta **sunma** (`404`) veya en azından `admin`'e bağla; davranış farkı
  istemciyi bozmaz.
* **G4 — `ingest` scope'u ölüydü.** Token'a verilebiliyor, hiçbir HTTP ucu istemiyordu. **Kapandı (22 Kasım):**
  K17 gereği scope API'den ve panelden kaldırıldı; gerçek bir veri yazma ucu gelince yeniden eklenir.
* **G5 — Owner-only reddi tutarsız:** `/v1/device`, handoff/release/claim → `403`; `/v1/media/config`,
  `…/enrich`, `tmdb/*` → `404`; `ownership` alanı sessizce atlanır. *Öneri:* birebir koru; yeni
  uçlar için `403` standardı (varlık gizleme gereken yerlerde `404`).
* **G6 — Yanıltıcı yanıtlar.** (a) `POST /v1/unlock` açıkken yanlış parolaya `204`; (b) `POST /v1/identity`
  sır yokken `503` + `kapi kilitli`. *Öneri:* (a) koru (parola doğrulamak ek yüzey; sayaç dışı), (b) koru
  ama belgele; ikisi de istemci bağımlılığı değil, R4'te değiştirme.
* **G7 — Sayı ayrıştırma gevşekliği** (§15 madde 1–2) ve `OwnershipConflict` ayrımı: `PUT/test/trakt` →
  `400`, `release/claim` → `409`. *Öneri:* Rust'ta sayı ayrıştırıcısını **açıkça** tanımla:
  ASCII `[+]?\d+` (boşluk/`_`/Unicode reddet) — bu, bilinen istemcilere (panel `String(number)` gönderir)
  dokunmaz; gerçek istemci Unicode/boşluk göndermez. Riskli bulursan altın test: panel + tray ürettiği
  değerler. `datetime` için RFC 3339 + yaygın biçimler.
* **G8 — Üç zaman biçimi** (§1). *Öneri:* hepsini koru (panel yalnızca `Date.parse` yapar; Rust'ta biçim
  başına ayrı serileştirici). Sonraki sürümde tek biçime geçiş R5'te ayrıca kararlaştırılsın.
* **G9 — 409/404 `detail` çelişkisi.** Aynı `409` durumu iki farklı `detail` ile dönebiliyor:
  `işlem çakışması` (genel) ve `bulunamadı` (`MediaResponse` içindeki bariyer reddi; özet/medya son
  yetki kapısı). *Öneri:* durum kodunu koru, metni yanıtın kaynağı gibi (`MediaResponse` yolu → `bulunamadı`)
  taklit et; istemci yalnız durum koduna bakıyor (panel 409'a özel mesaj gösteriyor).
* **G10 — Panel statik yanıtında `ETag` var, `304` yok.** Statik dosya yanıtı koşullu istek
  işlemez. *Öneri:* Rust'ta `ETag/Last-Modified` göndermek zorunlu değil; `Cache-Control: no-store`
  korunmalı. `Range` desteği isteğe bağlı (panel kullanmıyor).
* **G11 — `Secure` çerezi / `Origin` beklentisi proxy arkasında bozulur.** `proxy_headers=False` olduğundan
  TLS sonlandıran reverse proxy arkasında şema `http` görünür: `Secure` yok, `Origin` (`https://…`) ≠
  beklenen (`http://…`) → CSRF `403`. *Öneri:* R4'te davranışı koru; R5 VDS için "güvenilen proxy"
  ayarı (`X-Forwarded-Proto/Host`) açıkça ve varsayılan kapalı tasarlansın.
* **G12 — Host izin listesi sabit.** CLI `--host 0.0.0.0` açsa da panel yalnız loopback Host adlarına
  yanıt verir; uzaktan panel girişi `400`. *Öneri:* R5 için `--allowed-host`; R4'te davranış aynı.
* **G13 — SSE'de `id`/`retry`/`Last-Event-ID` yok, kapanış çoğunlukla sessiz.** *Öneri:* koru;
  panel uyumlu. R5'te çoklu cihaz için oynatma gerekirse ayrı protokol (SENKRON-PROTOKOL.md).
* **G14 — Kimlik dosyası adı `server-<port>.key` bind portundan değil `--port`/`identity_port`'tan.**
  `create_app` varsayılanı 8765, CLI aynı değeri hem bağlamada hem kimlikte kullanır. *Öneri:* Rust'ta
  bind portundan türet; test için ayrı parametre.
* **G15 — Bağlantı testi hız sınırı süreç geneli kaynak adı başına 3 sn.** Başka kimlik aynı kaynakta
  test yaparsa `429` yer. *Öneri:* koru.
* **G16 — Token zamanları `+00:00`, diğerleri `Z`.** (G8'in bir alt maddesi.) CLI `token list` ise
  `str(datetime)` ("2026-… 00:00:00+00:00", boşluklu) basar. *Öneri:* HTTP'yi koru; CLI çıktısı
  JSON-in-JSON olduğundan kullanıcıya dönük kabul et, Rust'ta aynısını üret.
* **G17 — `GET /v1/rules` normalize değer döndürür** (kullanıcının girdiği özgün metin değil);
  `POST /v1/views/{id}/rules` yanıtı da normalize eder ama `GET /v1/views/{id}` `rules[].value` da
  normalize'dır (değer `value_key`). *Öneri:* `normalize()` tam kuralı (NFKC, casefold, `ı→i`,
  `i̇→i`, boşluk daraltma) Rust'ta tek yerde, birim testli uygulansın.

Sentetik gözlemler her bölümde sözü edilen durum/başlık sonuçlarının makine kanıtıdır.

### 16.1 Tasarım kararları (18 Kasım 2026)

- **G3:** Rust sunucusu `/openapi.json` sunmaz (`404`). Kasıtlı davranış farkı; altın testlerde istisna olarak işaretlenir.
- **G1, G2, G4–G10, G13, G15–G17:** öneriler aynen kabul. R4'te ilk sürümün davranışı birebir korunur; G7 sayı ayrıştırıcısı açıkça ASCII `[+]?\d+`, G17 normalize tek yerde ve birim testli.
- **G11 (6.5 güncellemesi):** varsayılan aynı (başlıklar yok sayılır); `--trusted-proxy IP` ile yalnız o TCP eşinden gelen `X-Forwarded-For/Proto` okunur: sağdan ilk güvenilmeyen girdi istemci adresi (sınırlayıcı anahtarı), `https` ise çerezler `Secure` + `Strict-Transport-Security`; `Origin` etkin şema+`Host` ile eşleşmeli. [Docker yapılandırması](DOCKER.md#yapılandırma-kapitoml-ya-da-ortam).
- **G11, G12:** R4'te davranış aynı; güvenilen proxy (`X-Forwarded-Proto/Host`, varsayılan kapalı) ve `--allowed-host` Adım 6 (VDS) kapsamında tasarlanır.
- **G14:** kimlik dosyası adı bind portundan türetilir; test için ayrı parametre.

## Hata kodları (P.2)

**Biçim.** `/apis/listenbrainz/*` dışındaki her hata gövdesi `{"detail": <insan okunur metin>, "code": <KARARLI_BUYUK_HARF_KOD>}` biçimindedir; başka alan yoktur (tek istisna: `PUT /v1/sources/{name}` `400 FIELD_INVALID` bilinen nedeni `reason` olarak ekler; senkron alıcısında SEQUENCE_GAP/WAIT_CONTROL için `expected_seq` / `expected_revision` eklenir). `detail` metinleri P.2 öncesiyle aynıdır (panel `detail` okumaya devam eder); `code` makine tarafı içindir ve durumdan bağımsız olarak sürümler arası sabittir. Tüm kodlar `crates/kapi-api/src/codes.rs`'te tanımlıdır; kod → durum/anlam/uç tablosu `spec/openapi/error-codes.json` (anahtarlar sıralı, `tests/errors.rs` ile eşitliği denetlenir).

**Genel kodlar (durum başına).** `400 BAD_REQUEST`, `401 UNAUTHORIZED`, `403 FORBIDDEN`, `404 NOT_FOUND`, `405 METHOD_NOT_ALLOWED`, `409 CONFLICT`, `413 PAYLOAD_TOO_LARGE`, `422 VALIDATION` (sorgu bütçesi; Çerçevenin `HTTPValidationError` biçimi bu API'de hiç yoktu, tek ayrıntı alanı `detail`dir), `429 RATE_LIMITED`, `500 INTERNAL`, `502 UPSTREAM`, `503 LOCKED` (kasa kilitli), `504 UPSTREAM_TIMEOUT`. `415` üretilmez: yanlış içerik türü `400 BAD_CONTENT_TYPE`tir (girdi kodları: Rust dönemi ekleri, P.3). Kilitli olmayan ayrı bir `503` yoktur.

**Özel kodlar.** Genel kodun yerine, aynı durumla: `SERVER_ROLE_LOCAL_SOURCE` (409), `SOURCE_SUSPENDED` (409, `detail` "Toplama duraklatıldı"), `TRAKT_*` (400; `detail` panelin okuduğu `trakt_*` nedeni olarak kalır), `TMDB_NOT_CONFIGURED`, `DISCOVER_BUSY/BUDGET/UPSTREAM`, `SYNC_*`, `PAIR_*`, `ACCOUNT_*`, `RECOVERY_WRONG`, `SETUP_*` (`SETUP_REQUIRED` 503, `SETUP_CODE_WRONG` / `SETUP_CODE_VOID` / `SETUP_INSECURE_TRANSPORT` 403, `SETUP_FAILED` 409/500; §5.13; `VAULT_KEYFILE_OLD` 409 ve `VAULT_OPEN_FAILED` 503: `/v1/unlock`, `/v1/panel/login`, `/v1/setup/resume`'da parola dışı açılış hatası, giriş sayacına yazılmaz; masaüstü sihirbazı: `SETUP_STAGE`, `SETUP_NEEDS_DEVICE_KEY_ACK`, `SETUP_KEYRING_*`, `DEVICE_KEYRING_*`; §5.14), ve senkron alıcısının kodları. Ayrıntı: `spec/openapi/error-codes.json`.

**ListenBrainz istisnası.** `/apis/listenbrainz/1/*` ListenBrainz istemci uyumluluğu için kendi biçimini korur: `{"code": <HTTP durumu (sayı)>, "error": <metin>}`; bu gövdelerde `detail` yoktur ve bu uçlar hata kodu kaydına dahil değildir.

**V11 kuralı (anonim senkron).** İmza kanıtlanmadan önce reddedilen her senkron isteği (`POST /v1/sync/packets`, `POST /v1/sync/keys`, `GET /v1/sync/heads`, `/v1/sync/control/{n}`, `/v1/sync/keys`, `/v1/sync/bundles/index/{after}`, `/v1/sync/bundles/{first_seq}`, `/v1/sync/bundles/from/{author}/index/{after}`, `/v1/sync/bundles/from/{author}/{first_seq}`) tek yanıt verir: `401 {"detail": "yetkisiz erişim", "code": "SYNC_AUTH"}`. Eksik/bozuk `x-kapi-auth`, bayat zaman damgası, bilinmeyen veya iptal edilmiş cihaz, yanlış grup, sunucunun kendi kimliği ve yanlış imza birbirinden ayırt edilemez (bayt bayt aynı). Kimliği doğrulanmış isteklerde ayrıntılı kodlar (`SEQUENCE_GAP`, `NOT_AUTHORIZED`, `QUOTA`, ...) kalır. Gönderici (`kapi-sync-io`) yalnız durum sınıfına baktığı için davranış değişmez.

## Rust dönemi ekleri (P.1)

P.1 sırasında kodla belge arasında bulunan farklar. Burada yazılanlar **kodun davranışıdır** ve
`spec/openapi/kapi.json` ile aynıdır; yukarıdaki bölümlerle çelişirse bu bölüm geçerlidir.

1. `GET /v1/sync/status` yanıtında `push: {url, server_device_id, server_status, acked_through}` alanı da
   vardır (6.4; push hedefi yoksa `null`).
2. `POST /v1/sync/enable`: `recovery_key` yalnız grup ilk kez kurulurken zorunludur; grup zaten varsa isteğe
   bağlıdır ve yok sayılır. Eksikse `400 SYNC_INPUT`.
3. `scrobble` kaynağının ayarı `enabled` ve `username` dışında `poll_seconds` (15–3600) da kabul eder ve yanıtta
   döndürür. Alma ucu itme ile çalıştığından alanın toplama üzerinde etkisi yoktur.
4. Sunucu rolü (`--role server`):
   - Yerel toplayıcıların (ActivityWatch, Super Productivity, Heroic, Lutris) durumu `reason: "server_role"` olabilir.
   - `GET /v1/sources` ve `GET /v1/sources/{ad}` yanıtlarında `server_role_disabled` ve `synced` alanları vardır.
   - Bu kaynaklar için `PUT`, `test`, `DELETE …/data`, `release` ve `claim` `409 SERVER_ROLE_LOCAL_SOURCE` döner.
5. Sahiplik yanıtında (`ownership`) `needs_reconnect: true` bulunabilir: kaynak C → B geçişiyle (6.7) sunucuya
   devredildi, kimlik bilgisi taşınmadığı için sunucuda yeniden bağlanması gerekir.
6. Gövde sınırları (§3.2 tablosunun devamı): `POST /v1/app/login` 4096 bayt; HTTPS senkron alıcısında
   `POST /v1/sync/packets` 4 MiB, `POST /v1/sync/control` 256 KiB, `POST /v1/sync/keys` 4096 bayt. Senkron ve
   hesap uçlarının sınırları `kapi.json`'daki `x-kapi-body-limit` değerleridir.
7. `GET /v1/app/session` yanıtı `{authenticated, kind, locked}` (+ oturum açıkken `read_only`); `kind` `"owner"`, `"view"`, `"local"` (7.3, §5.12a) ya da `null`.
8. HTTPS senkron alıcısının hataları `{detail, code}` (+ `expected_seq`/`expected_revision`) biçimindedir; imza
   doğrulanmadan önceki her ret `401 SYNC_AUTH` (V11). Alıcı bu kurulumda yapılandırılmamışsa `404 NOT_FOUND`.
9. `POST /v1/unlock`, `POST /v1/panel/login` ve `POST /v1/app/login` yabancı `Origin` ile `403 FORBIDDEN`
   döner; `POST /v1/app/login` kasa kilitliyken `503 LOCKED` döner.
10. Yanlış içerik türü `415` değil `400 BAD_CONTENT_TYPE` döner (bilinçli; hiçbir uç 415 üretmez; P.3).
11. **Saat dilimi (P.4).** Kasanın tek raporlama saat dilimi vardır (IANA adı, varsayılan `UTC`; kasada `settings`
   anahtarı `timezone`, ek migration yok). Okuma/yazma: `GET /v1/settings` → `{"timezone": "Europe/Istanbul"}`,
   `PUT /v1/settings` `{"timezone": "<ad>"}` (admin + `owner` görünümü, gövde ≤ 256 bayt; diğer görünümler 404; bilinmeyen
   ya da bu sunucunun tz veritabanında olmayan ad `400 TIMEZONE_INVALID`, UTC'ye sessiz düşme yoktur). Dönem alan uçları
   (`/v1/summary`, `/v1/stats/*`) ve "bugün" varsayılanı olan `/v1/usage`, `/public/usage`, `/v1/panel/overview` isteğe bağlı
   `?tz=<ad>` ile ayarı yalnız o istek için geçersiz kılar (geçersiz ad aynı `400 TIMEZONE_INVALID`; kayıtlı ad yüklenemezse
   `500 TIMEZONE_UNAVAILABLE`). Gün = yerel 00:00–24:00 (DST günlerinde 23/25 saat), hafta = ISO (Pazartesi), ay/yıl yerel
   takvim; olaylar UTC saklanır, yalnız sınırlar çevrilir; `period.timezone` gerçek adı, `start`/`end` UTC anlarını verir;
   var olmayan/çift yerel gece yarıları jiff `compatible` ile çözülür. Özet işi/önbellek anahtarı dilimi içerir. Ayar
   cihaza/kasaya yereldir, **senkronlanmaz**. Ayrıntı: OZETLER.md, ISTATISTIK-API.md.
12. **Gruptan ayrılma (P.6, K6b).** Üye cihaz kendi panelinden ayrılır; protokol ve kullanıcı akışı:
   SENKRON-PROTOKOL.md §4.8, [SENKRON-KULLANIM.md](SENKRON-KULLANIM.md).
   - `GET /v1/sync/status` yanıtına `left_group` (her durumda; kasa bir gruptan ayrıldı, tek başına), ve grup açıkken
     `leave` (bu cihazın ayrılma durumu `{state: "draining"|"announced", seq, force, handoffs, released, queue_records,
     baseline_pending}` ya da `null`), `leave_options` (`{blocker, sources, targets[{device_id,name,role}]}`: engelleyen
     sabit kod, her biri için karar gereken kaynaklar, devir hedefi olabilecek etkin cihazlar) ve `leave_requests`
     (yalnız grup sahibinde: `[{device_id, name, left_seq, state: "announced"|"handoff_pending", pending_handoffs[{source,
     to_device_id, grantable}], sources}]`) eklendi; `devices[]` her cihaz için `left` taşır.
   - `POST /v1/sync/leave` (gövde ≤ 4 KiB; yalnız üye cihaz): bu cihazda toplanan her devredilebilir kaynak için tam bir karar
     gerekir; `handoff` bir etkin üyeye devreder, `release` kaynağı bırakır (grup sahibi iptalde devralır, hesabı yeniden
     bağlamak gerekir). Hatalar: `409 LEAVE_OWNER` (grup sahibi ayrılamaz), `409 LEAVE_ACTIVE`, `409 LEAVE_BASELINE`
     (geçmiş dışa aktarımı sürüyor), `409 LEAVE_HANDOFF_PENDING` (yarım devir), `400 LEAVE_SOURCE_PLAN` (eksik/fazla/yinelenen
     kaynak), `400 LEAVE_TARGET` (hedef etkin başka bir üye değil), `409 SYNC_OFF`. Başarıdan sonra yeni yerel veri
     dışa aktarılmaz; kuyruk diğer cihazlarca onaylanınca `device.leave` kaydı gider, yayımlanınca cihaz grubu unutur.
     `force: true` onayı beklemeden duyurur; ayrılma sürerken yalnız `{"force": true}` gönderilirse beklemeyi bırakır. Ayrılma
     geri alınamaz.
   - `POST /v1/sync/leave-approve` (gövde `{device_id}`; yalnız grup sahibi): ilk çağrı üyenin yaptığı kaynak devirlerini
     onaylar (`granted`); üyenin `device.leave` kaydı sahibe ulaştıysa üyeyi iptal eder, anahtar dönemini yeniler, devredilmemiş
     kaynakları sahibe verir (`taken_over`) ve `/v1/sync/revoke` gibi kapsülleri döner. Tekrar çağrılabilir. Owner'da `kapi serve` bunu her turda kendiliğinden yapar (kurtarma yolu olarak kalır); otomatik tur işi bitirmişse yanıt `{granted: [], taken_over, revoked: null, already_done: true}` olur. Durumda owner için `leave_auto: {events[], error}` (son 20 otomatik işlem, son hata) bulunur. Hatalar:
     `400 PAIR_NOT_OWNER`, `400 CONTROL_DEVICE_NOT_ACTIVE`, `409 LEAVE_NOT_REQUESTED`.
   - İçe aktarıcı ayrılan cihazın kaydından sonraki paketlerini `403 DEVICE_LEFT` ile reddeder.
13. **Girdi kuralları (P.3).** Testi: `crates/kapi-api/tests/integration/input_limits.rs` (uç listesini `kapi.json`'dan alır; yeni uç
    kendiliğinden kapsanır). Makine kodları `spec/openapi/error-codes.json`'dadır; durum her zaman `400` (istemcileri
    kırmamak için `422`'ye taşınmadı; `422 VALIDATION` yalnız sorgu bütçesi).
    - **Gövde:** `BAD_JSON` (JSON değil/boş/UTF-8 değil), `FIELD_TYPE` (gövde nesne değil ya da alan türü yanlış),
      `FIELD_UNKNOWN` (bilinmeyen alan; owner/admin yazma uçlarının tümü reddeder, yazım hatası sessiz kalmaz),
      `FIELD_MISSING` (zorunlu alan yok), `FIELD_INVALID` (tür doğru, değer reddedildi), `BAD_CONTENT_TYPE` (içerik
      türü yok/yanlış). Kontrol sırası her uçta aynıdır: bildirilen boyut (413), içerik türü, BAD_JSON, FIELD_TYPE, FIELD_UNKNOWN,
      FIELD_MISSING/FIELD_TYPE (alan başına), değer kuralları. Gövde sınırı aşımı `413 PAYLOAD_TOO_LARGE` (`Content-Length` ya
      da akış; gövde okunmaz). Gövde okumayan uca gönderilen gövde yok sayılır (gövdesiz çağrıyla aynı yanıt). Gövde
      kimlikten ÖNCE okunduğundan bozuk gövde kimliksiz çağrıda da `400` verir (401 değil).
    - **Sorgu:** `QUERY_INVALID` (sayı/tarih/liste/imleç hatası, `start >= end`, sınır dışı `limit`; sessiz kırpma yoktur),
      bilinmeyen `tz` adı `TIMEZONE_INVALID`. Tarih biçimi RFC 3339 (saat dilimi zorunlu, `2026-02-30` geçersiz); `/v1/stats/*` aralıkları
      `YYYY-MM-DD`. **Bilinmeyen sorgu parametresi yok sayılır** (önbellek kırıcı parametreler için); istisna
      `/v1/stats/*`, `/v1/discover/*` ve `/v1/image/events/{id}`: kimlik/görünüm seçimi sızmasın ve yazım hatası geçmesin
      diye `400 QUERY_INVALID`. **Aynı parametre birden çok kez verilirse SON değer geçerlidir.** Geçersiz UTF-8 bayt
      sorguda U+FFFD olarak okunur (değer metin ise bir şey eşleşmez, sayı/tarih ise `QUERY_INVALID`).
    - **Yol parametresi:** boş segment yolu eşleştirmez (404); `..`, yüzde-kodlu `/` ve UTF-8 olmayan bayt yol çözümünden
      sonra tanınmayan kimlik/ad olur (404); hiçbiri dosya sistemine inmez ve 5xx vermez.
    - **İstisnalar:** `/apis/listenbrainz/*` kendi hata biçimini ve toleransını korur; HTTPS senkron alıcısı
      (`/v1/sync/packets|control|keys`) kanonik protokol gövdesine bağlıdır (yalnız içerik türü/boyut ön kontrolü bu
      kurallara uyar); `PUT /v1/sources/{name}` ve `POST …/test` alan kümesi kaynağa bağlı olduğundan bilinmeyen/sınır
      dışı alan `FIELD_INVALID` verir; `POST /v1/sync/*` alan değeri hataları kendi kodlarını korur (`SYNC_INPUT`,
      `SYNC_FOLDER`, `ACCOUNT_INPUT`, `LEAVE_*`).
14. **Dışa aktarma (P.5).** `GET /v1/export` (admin + `owner` görünümü; panel oturumu dahil): akış olarak indirilen NDJSON
    (varsayılan) ya da tek tür CSV (`format=csv&kind=<tür>`), `start`/`end` isteğe bağlı. `Cache-Control: no-store`,
    `Content-Disposition: attachment`. **Sırlar çıkmaz**: sütunlar `kapi_store::export::POLICY` izin listesiyle seçilir.
    Hatalar: `400 EXPORT_FORMAT`, `400 EXPORT_KIND` (bilinmeyen tür ya da `csv` için eksik `kind`), `400 EXPORT_RANGE`
    (geçersiz zaman ya da `start >= end`), `409 EXPORT_BUSY` (aynı anda tek dışa aktarma), `429` + `Retry-After` (dakika
    başına sınır). Ayrıntı ve biçimler: DISA-AKTARMA.md.
15. **HTTPS hedefi (P.7).** `PUT /v1/sync/push-target` (`{"url": "https://…", "server_device_id"?: "…"}`, gövde ≤ 1 KiB) ve
    `DELETE /v1/sync/push-target` (204, idempotent): `kapi sync push-target` / `push-clear` ile aynı işi panelden yapar. Admin +
    `owner` görünümü, panel oturumunda CSRF, öbür `/v1/sync/*` yazma uçlarıyla aynı. Adres CLI'nin kuralıdır
    (`kapi_sources::sync_push::validate_target`: kullanıcı bilgisi/sorgu/parça yok, metadata ve "hiç geçerli olmayan" adresler yok) **ve
    API'de yalnız `https`** (CLI'nin SSH tüneli için geri döngü `http` izni API'de yoktur). Sunucu cihaz verilen etkin üye ya da
    grupta tam bir etkin `role=server` üyedir; tahmin edilmez (sunucu rolünde yeni kurulan grupta kurucu `server` kaydedildiği
    için `server_device_id` verilmeden seçilir; eski gruplarda kurucu `desktop` kalır). Yanıt `GET /v1/sync/status` `push` nesnesidir (`SyncPushTarget`).
    Hatalar: `400 SYNC_PUSH_URL` (adres kabul edilemez; değer yanıta yazılmaz), `409 SYNC_PUSH_SERVER` (sunucu cihaz belirlenemedi),
    `409 SYNC_OFF`, gövde hataları her zamanki gibi. Kuyruk ve paketler değişmez.
16. **Katılım öncesi bulut kayıtları (K14).** `GET /v1/sync/status` yanıtına grup açıkken `backfill` eklendi:
    `{state: "running"|"done", pending, sent, total, skipped}` ya da `null` (grup sahibinde ve `history_grant` henüz gelmemiş
    cihazda). Bu cihazın katılımdan önce topladığı bulut kayıtlarının gruba yayını (bkz.
    SENKRON-PROTOKOL.md §4.9, [SENKRON-KULLANIM.md](SENKRON-KULLANIM.md)): `total` işin başında sayılan aday
    olay, `pending` henüz okunmamış, `sent` kuyruğa alınmış, `skipped` saklamama kuralı/pause ya da sözleşmeye sığmadığı için
    atlanmış olaylardır. İçerik, başlık veya hesap bilgisi yoktur; yalnız sayaçlar. Yeni uç ya da hata kodu yoktur; iş sürerken
    `POST /v1/sync/leave` mevcut `LEAVE_BASELINE` engeliyle reddedilir (`leave.baseline_pending` ve `leave_options.blocker` bunu
    da kapsar). Panel bu alanı henüz göstermez.
17. **İlk kurulum (6.9).** `GET /v1/setup` ve `POST /v1/setup` (`SetupStatus`, `SetupBody`; yanıt `RecoveryKey`) yalnız `kapi serve --setup` kipinde
    vardır (kasa yok, sunucu rolü); kasa varken `404`. Kurulum kipinde başka her `/v1/*` ve `/public/*` `503 SETUP_REQUIRED` verir. Yeni
    kodlar: `SETUP_REQUIRED`, `SETUP_CODE_WRONG`, `SETUP_CODE_VOID`, `SETUP_INSECURE_TRANSPORT`, `SETUP_FAILED`. Bkz. §5.13.
18. **Masaüstü ilk açılış sihirbazı (7.4a).** `kapi serve --setup-app` kipinde `POST /v1/app/setup-login`, `POST /v1/setup/resume`, `GET /v1/setup/environment`,
    `POST /v1/setup/device-key`, `GET|PUT /v1/setup/wizard`, `POST /v1/setup/finish` vardır; `GET|POST /v1/setup` kodsuz, kurulum oturumlu ikinci biçim kazanır; onarım için
    her çekirdekte `GET|POST /v1/device/key`. Yeni kodlar: `SETUP_STAGE`, `SETUP_NEEDS_DEVICE_KEY_ACK`, `SETUP_KEYRING_UNAVAILABLE`, `SETUP_KEYRING_TIMEOUT`,
    `DEVICE_KEYRING_UNAVAILABLE`, `DEVICE_KEYRING_TIMEOUT`. Bkz. §5.14.
19. **Kalıcı medya kataloğu ve yerel arama.** Tüm uçlar `read` kapsamlıdır (`appSession` ve `vds_readable` destekli), ağa çıkmaz ve görünüm kurallarını uygular (bilinmeyen sorgu parametresi `400 QUERY_INVALID`):
    - `GET /v1/media/{id}`: birleşik detay (`media_item`, tanımlayıcılar, önbellekteki `media_cache` ile birleşmiş metadata, alt öğe özeti, görünüm-süzgeçli geçmiş özeti, varsa inceleme). Gizli/yok `404`.
    - `GET /v1/media/{id}/children?season=N`: `media_relations` üzerinden sezon/bölüm veya albüm/parça listesi ve görünüm-süzgeçli izlenme/dinlenme sayısı.
    - `GET /v1/media/{id}/history?limit=&cursor=`: `events_media_item_time` indeksini kullanan imleç tabanlı sayfalı geçmiş (`limit` 1–100, varsayılan 25).
    - `GET /v1/search?q=&kind=&limit=`: `media_items` ve `reviews` üzerinde görünüm kurallarına uyan yerel arama (`q` zorunlu ve 1–200 karakter, `limit` 1–50, varsayılan 20).
20. **Genel Amaçlı Veri Gönderme (Ingest) API'si ve Kaynak Sağlığı:**
    - Üç gönderim ucu da sorgu parametrelerini reddeder (`400`). Eşleşen katalog kaydı varsa olay o kayda bağlanır, mevcut eser bilgileri korunur.
    - `ingest:<name>` kapsamı (`<name>`: `^[a-z][a-z0-9_-]{1,31}$`) yalnız tek başına verilebilir, yerleşik kaynak adlarını kabul etmez ve `admin` tarafından kapsanmaz.
    - `POST /v1/ingest/events` (gövde ≤ 65 536 bayt), `POST /v1/ingest/batch` (en fazla 100 olay, gövde ≤ 262 144 bayt), `POST /v1/ingest/now` (gövde ≤ 16 384 bayt, `ExpiringPresence` zaman aşımı). Kimlik doğrulama ve ayrı hız sınırlayıcı gövde ayrıştırmasından önce çalışır.
    - `GET /v1/sources/health`: yalnız `owner` görünümü ve `admin` yetkisi (`401` kimliksiz, `403` yetersiz kapsam, `404` kısıtlı görünüm); gizli anahtar/parola içermeyen `{ "sources": [...] }` sağlık özetlerini döner.

21. **Webhook ve yedekleme**
    - Şema 34 ile `allow_local` her webhook için ayrı saklanır. Önceki kayıtlar yerel ağ izni olmadan taşınır. IPv4 uyumlu IPv6, NAT64 ve 6to4 geçiş adreslerine yerel izinle de erişilemez.
    - Yedek listesi değişmemiş dosyaların özetini bellekte tutabilir. Doğrulama her seferinde dosyayı okur. Yeni yedek için en az 64 MiB veya veritabanının mantıksal boyutu kadar boş alan gerekir. Büyük olan değer esas alınır.

