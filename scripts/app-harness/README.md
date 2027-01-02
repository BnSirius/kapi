# Özet uygulaması görsel kontrol düzeneği (`app/`)

Türkçe | [English](#english)

`app/` (React) uygulamasını **tamamen yapay veriyle** tarayıcıda görmek için. `mock.js` tarayıcıda bütün
`/v1/now`, `/v1/stats/*`, `/v1/discover/*`, `/v1/summary*` ve `/v1/app/session` isteklerini (sihirbaz uçlarını da) şemaya uyan
deterministik uydurma veriyle cevaplar; gerçek bir kapi kasasına, ActivityWatch'a ya da hesaba hiçbir istek
gitmez. Sunucu yalnız statik dosya verir (`127.0.0.1`).

```sh
/usr/bin/python3 -I -S scripts/app-build.py                      # app/dist (uygulama derlemesi)
python3 -I -S scripts/app-harness/build.py /tmp/kapi-app-harness # dist kopyası + mock + yapay görseller
python3 -I -S scripts/app-harness/serve.py /tmp/kapi-app-harness # http://127.0.0.1:18474/app/?senaryo=dolu
```

`build.py` panel düzeneğini de (`scripts/panel-harness`) aynı klasöre kurar; uygulamadaki "Yönetim paneli" bağlantısı
`/panel/` altında yapay verili panele gider (senaryo `owner`; `/panel/?senaryo=uye` gibi değiştirilebilir).

Uygulama değişince `app-build.py` ve `build.py` yeniden çalıştırılır. `serve.py` `/app/*` yanıtlarına
sunucudaki CSP'yi de ekler (`--no-csp` kapatır); satır içi betik/stil, `data:` görsel vb. ihlaller tarayıcı
konsolunda görünür.

**VDS bağlantı kodu:** `/app/vds?vds=local&katilim=basari|reddedildi|doldu|bilinmiyor|ulasilamaz` (kurulumda `?senaryo=kurulum&katilim=…`).
`basari`: 3 kez `waiting`, sonra `done`; `reddedildi`/`doldu`/`bilinmiyor`: 2 `waiting` sonra `failed` (`PAIR_REJECTED`/`PAIR_EXPIRED`/`PAIR_UNKNOWN`);
`ulasilamaz`: ilk 2 `join-step` 503 `VDS_UNAVAILABLE`, sonra başarı. Kod olarak `yanlis` → 409 `PAIR_UNKNOWN`, `ulasilamaz` → 503; diğer her metin kabul edilir.

**Senaryolar** (`?senaryo=`): `dolu` (varsayılan), `bos` (hiç veri: sıfır toplam, boş sıralama, `/now` boş),
`yavas` (her yanıt 1,8 sn gecikir), `hata` (stats/summary 422 `VALIDATION`, discover 502/409, `/now` normal),
`202` (stats ve summary uçları önce 202 + `job_id`, 3. yoklamada sonuç), `kismi` (`/now` yalnız `app` dolu),
`oturumsuz` (tüm `/v1/*` 401, `/v1/app/session` `authenticated:false`; uygulama `/app/giris`'e yönlenir).
`yerel` (masaüstünün parolasız salt okunur oturumu: `/v1/app/session` `kind:"local"`, `read_only:true`; yönetim uçları
`/v1/sources`, `/v1/tokens`, `/v1/settings` … `403 PASSWORD_REQUIRED`; menüde panel "parola gerekir" görünür).
`kurulum` (masaüstü **ilk açılış sihirbazı**): `/v1/app/session` `kind:"setup"`; sihirbaz uçları (`/v1/setup*`) ve kurulum oturumuna açık dar küme (kaynaklar,
medya, ayar, cihaz) **durum tutan** mock'tur (sayfa yenilenince başa döner); diğer uçlar sunucudaki gibi 403 `PASSWORD_REQUIRED` / 503 `SETUP_REQUIRED`. Uçtan uca gezmek için
`http://127.0.0.1:18474/app/kurulum?senaryo=kurulum` (ya da `/app/?senaryo=kurulum`: kabuk `/kurulum`'a yönlenir). Ek parametreler (yalnız `kurulum`):

| Parametre | Değerler | Etki |
|---|---|---|
| `asama` | `fresh` (varsayılan), `resume`, `wizard` | kasa yok / kilitli devam ekranı (parola: `yanlis` 401 verir, gerisi geçer) / kasa açık |
| `adim` | `welcome … finish` (`asama=resume\|wizard` ile) | kurtarma anahtarı onaylı sayılır, o adımdan sürer (örn. `&asama=wizard&adim=sources`); `adim` yoksa onaysız anahtar: wizard'da "anahtarı yenile", resume'da yenilenmiş anahtar |
| `anahtar` | `var` (varsayılan), `yok`, `zaman`, `ikinci` | anahtar zinciri çalışır / `409 SETUP_KEYRING_UNAVAILABLE` / `504 SETUP_KEYRING_TIMEOUT` / ilk deneme 409, ikincisi çalışır |
| `ortam` | `tam` (varsayılan), `bos` | AW/SP "kurulu görünüyor" ve çalışıyor / kurulu değil, denetim başarısız |
| `oturum` | `yok` | kurulum oturumu yok (`authenticated:false`, uçlar 401) |
| `kasa` | `hata` | `POST /v1/setup` 500 `SETUP_FAILED` |
| `trakt` | `reddedildi` | Trakt cihaz akışı `expired` + `trakt_auth_denied` ile biter (varsayılan: 2. yoklamada `connected`) |

Gezinti ipuçları: kısa parola reddi ve eşleşme denetimi istemcidedir (≥8 karakter); kurtarma anahtarı `KDTQ-7H2M-WX4P-9RJN-C6VB-ZY3E-5AFG` (onay için son 6 karakter: `3E-5AFG`; devam ekranında yenilenen anahtar `MN8C-…-7UKS`);
Last.fm'de kullanıcı adı `hatali` "kullanıcı bulunamadı" verir; Trakt kodu `5AF3C0DE`. "Bitir"den ~1,5 sn sonra mock `dolu` senaryosuna geçer ve bekleme ekranı `/app/`'e gider.
Onarım ekranı (`/app/kurulum/onarim`) harness'ta **yok** (`/v1/device/key` mock'ta yoktur; vitest'te yapay API ile sınanır).

**Wrapped** (`/app/wrapped/<yıl>`, `GET /v1/wrapped/{year}`): içinde bulunulan yıl kısmidir (`partial`, `through`), geçmiş
yıllar tamdır, 2024 öncesi boş yıldır; `hata` 422, `202` iş kuyruğu verir; `&wrapped=kisitli` müzik ve kullanım bölümünü
`null` yapar (görünüm kapatmış gibi), başarım da `null` olur. Müzik süresi hep `null`dır (scrobble süre vermez).
Ek uçlar `/v1/wrapped/{yıl}/day-parts|busiest-days|genres` yapay veri döner; `&turler=yok` türleri `available:false` yapar (kart gizlenir), `&turler=hata` `/genres`e 500 verir (varsayılan `var`).
Güncelleme şeridi: `&guncelleme=yok|var|guvenlik|hata` (varsayılan `yok`). Ek: `&gecikme=MS` (her senaryoda gecikme), `&gorsel=0` (görselli türlerin stats sıralama satırlarından ve `/v1/now` slotlarından (`listening`, `watching`, `game`) `image_event` alanını çıkarır; görselsiz/yedek
renk durumunu görmek içindir; varsayılan açıktır. `/v1/summary` eski sözleşmedir, alanı hiç taşımaz). Dönem `?period=2026-11`, karşılaştırma `&compare=0` (uygulamanın kendi parametreleri; senaryo
parametreleri menü gezintisinde korunur).

**Veri**: tarih bazlı sabit tohumlu PRNG; bugünden sonraki günler boştur. Toplamlar, seri, sıralamalar ve
önceki dönem karşılaştırması aynı gün modelinden türer (tutarlı). `devices` sıralaması vardır
(`show_device_names` açık görünüm). Bilinmeyen sorgu parametresi sunucudaki gibi `400 QUERY_INVALID` verir.
Kapsanmayan uç konsola `[kapi-app-mock] KAPSANMAYAN UÇ` yazar ve 404 döner.

**Görseller**: `build.py`, `catalog.json`daki her olay için `<out>/v1/image/events/<id>` SVG üretir
(`m01…` albüm 1:1, `w01…`/`s01…`/`b01…` poster 2:3, `g01…` oyun 16:9). Adlar uydurmadır. Öneri/benzer afişleri için
`<out>/v1/image/discover/<kind>/<tmdb_id>` (her öneri; poster 2:3) de üretilir; mock `show.image_event` olarak dizi kimliklerini (`s01…`) verir.

Yanıt biçimleri `spec/openapi/kapi.json` ile aynı tutulmalıdır; `app/src/mock.schema.test.ts` bunu denetler.

---

## English

### Overview

A static browser preview harness for the React summary app (`app/`) backed entirely by deterministic synthetic data (`mock.js`). No requests ever reach a real kapi vault, ActivityWatch instance, or external account. `serve.py` serves files on `127.0.0.1` and injects the same strict CSP header as the Rust server (`--no-csp` disables it).

### Usage

```sh
/usr/bin/python3 -I -S scripts/app-build.py                      # build app/dist
python3 -I -S scripts/app-harness/build.py /tmp/kapi-app-harness # bundle dist + mock + synthetic SVGs
python3 -I -S scripts/app-harness/serve.py /tmp/kapi-app-harness # http://127.0.0.1:18474/app/?senaryo=dolu
```

`build.py` also stages `scripts/panel-harness` under `/panel/` in the same output directory so in-app links to the admin panel work with mock data.

### Scenarios & Query Flags

- `?senaryo=`: `dolu` (default), `bos` (empty), `yavas` (1.8 s delay), `hata` (`422`/`502`/`409`), `202` (async job polling), `kismi` (`/now` app-only), `oturumsuz` (`401` → `/app/giris`), `yerel` (desktop read-only `local` session, admin endpoints → `403 PASSWORD_REQUIRED`), `kurulum` (stateful desktop setup wizard at `/app/kurulum?senaryo=kurulum`, with `&asama=fresh|resume|wizard`, `&adim=`, `&anahtar=`, `&ortam=`, `&oturum=yok`, `&kasa=hata`, `&trakt=reddedildi`).
- VDS connect code flow: `/app/vds?vds=local&katilim=basari|reddedildi|doldu|bilinmiyor|ulasilamaz`.
- Modifiers: `&gecikme=MS`, `&gorsel=0` (strip `image_event` to test fallback covers), `&guncelleme=yok|var|guvenlik|hata`, `&wrapped=kisitli`, `&turler=yok|hata`.
- Mock responses must stay aligned with [spec/openapi/kapi.json](../../spec/openapi/kapi.json) (verified by `app/src/mock.schema.test.ts`).
