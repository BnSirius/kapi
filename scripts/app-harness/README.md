# Özet uygulaması görsel kontrol düzeneği (`app/`)

`app/` (React) uygulamasını **tamamen yapay veriyle** tarayıcıda görmek için. `mock.js` tarayıcıda bütün
`/v1/now`, `/v1/stats/*`, `/v1/discover/*`, `/v1/summary*` ve `/v1/app/session` isteklerini şemaya uyan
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

**Senaryolar** (`?senaryo=`): `dolu` (varsayılan), `bos` (hiç veri: sıfır toplam, boş sıralama, `/now` boş),
`yavas` (her yanıt 1,8 sn gecikir), `hata` (stats/summary 422 `VALIDATION`, discover 502/409, `/now` normal),
`202` (stats ve summary uçları önce 202 + `job_id`, 3. yoklamada sonuç), `kismi` (`/now` yalnız `app` dolu),
`oturumsuz` (tüm `/v1/*` 401, `/v1/app/session` `authenticated:false`; uygulama `/app/giris`'e yönlenir).
`yerel` (masaüstünün parolasız salt okunur oturumu: `/v1/app/session` `kind:"local"`, `read_only:true`; yönetim uçları
`/v1/sources`, `/v1/tokens`, `/v1/settings` … `403 PASSWORD_REQUIRED`; menüde panel "parola gerekir" görünür).
**Wrapped** (`/app/wrapped/<yıl>`, `GET /v1/wrapped/{year}`): içinde bulunulan yıl kısmidir (`partial`, `through`), geçmiş
yıllar tamdır, 2024 öncesi boş yıldır; `hata` 422, `202` iş kuyruğu verir; `&wrapped=kisitli` müzik ve kullanım bölümünü
`null` yapar (görünüm kapatmış gibi), başarım da `null` olur. Müzik süresi hep `null`dır (scrobble süre vermez).
Ek: `&gecikme=MS` (her senaryoda gecikme), `&gorsel=0` (görselli türlerin stats sıralama satırlarından ve `/v1/now` slotlarından (`listening`, `watching`, `game`) `image_event` alanını çıkarır; görselsiz/yedek
renk durumunu görmek içindir; varsayılan açıktır. `/v1/summary` eski sözleşmedir, alanı hiç taşımaz). Dönem `?period=2026-11`, karşılaştırma `&compare=0` (uygulamanın kendi parametreleri; senaryo
parametreleri menü gezintisinde korunur).

**Veri**: tarih bazlı sabit tohumlu PRNG; bugünden sonraki günler boştur. Toplamlar, seri, sıralamalar ve
önceki dönem karşılaştırması aynı gün modelinden türer (tutarlı). `devices` sıralaması vardır
(`show_device_names` açık görünüm). Bilinmeyen sorgu parametresi sunucudaki gibi `400 QUERY_INVALID` verir.
Kapsanmayan uç konsola `[kapi-app-mock] KAPSANMAYAN UÇ` yazar ve 404 döner.

**Görseller**: `build.py`, `catalog.json`daki her olay için `<out>/v1/image/events/<id>` SVG üretir
(`m01…` albüm 1:1, `w01…`/`s01…`/`b01…` poster 2:3, `g01…` oyun 16:9). Adlar uydurmadır.

Yanıt biçimleri `spec/openapi/kapi.json` ile aynı tutulmalıdır; `app/src/mock.schema.test.ts` bunu denetler.
