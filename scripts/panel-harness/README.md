# Panel görsel kontrol düzeneği (A.3)

Paneli **tamamen yapay veriyle** tarayıcıda görmek için. `mock.js` tarayıcıda bütün `/v1/*` ve `/health`
isteklerini kendisi cevaplar; gerçek bir kapi kasasına, servisine ya da hesaba hiçbir istek gitmez.
Statik sunucu yalnız dosya verir.

```sh
python3 -I -S scripts/panel-harness/build.py /tmp/kapi-panel-harness
python3 -I -S -m http.server 18473 --bind 127.0.0.1 --directory /tmp/kapi-panel-harness
# http://127.0.0.1:18473/panel/?senaryo=owner#/senkron
```

`build.py` repodaki `panel/`'i (testler hariç) kopyalar ve `index.html`'e uygulama modülünden önce
`mock.js`'i ekler. Panel değişince yeniden çalıştır.

**Senaryolar** (`?senaryo=`, hash'ten önce): `owner` (grup sahibi, ayrılma isteği, push hedefi),
`uye` (ayrılma formu), `uye-ayriliyor`, `ayrildi`, `senkronsuz`, `hatalar` (TIMEZONE_INVALID,
EXPORT_BUSY, LEAVE_*, SYNC_PUSH_SERVER…), `giris` (oturum yok), `kurulum` (6.9 ilk kurulum: doğru kod `ABCD-EFGH-JKLM-NPQR-STUV-WXYZ-2345-6723`, parola ≥ 12 karakter; 5 yanlıştan sonra bekleme, 20'de kod geçersiz), `sunucu` (6.3: ActivityWatch/Super Productivity `server_role_disabled`; Kaynaklar sayfasında "sunucu kilitli açılır" kutusu; kilit ekranındaki kutu panel loopback dışı adla açılınca görünür; SELF cihazı `Sunucu` adı ve `server` rolüyle, bağlı bilgisayarlar `desktop` olarak gelir). **Ö9 (VDS paneli):** `&rol=server|desktop` oturum ve senkron durumuna `instance_role` ekler (rol verilmezse alan yok; `sunucu` senaryosu varsayılan `server`). `?senaryo=kurulum&rol=server` 8 adımlı sihirbazı açar (kod yukarıdaki; adım 5'te davet yanıtı yapay `connect` kodu verir, 3 yoklamadan sonra `pairing.state: "requested"` + `Yapay Dizüstü` ve parmak izleri gelir, `approve` yalnız `{pair_id, fingerprint}` doğruysa kabul eder). `?senaryo=sunucu&onboarding=connect|sources|activitywatch` sihirbazı kalınan adımdan açar; `kurulum&rol=desktop` eski tek formu gösterir. Ek: `&gecikme=MS`, `&taban=uye`
(yalnız `hatalar`), `&export=429`. Rotalar: `#/genel #/bugun #/ozetler #/kaynaklar #/gorunumler
#/gizlilik #/tokenlar #/senkron #/hesap #/veri`. Durum bellekte; yenileyince senaryo baştan kurulur.

**Duman testi** (sahte DOM, tarayıcısız; repo kökünden):

```sh
cat scripts/panel-harness/mock.js scripts/panel-harness/smoke.mjs | \
  /usr/bin/python3 -I -S scripts/agent-safe-run.py node --input-type=module -
```

Yanıt biçimleri `spec/openapi/kapi.json` ile aynı tutulmalı; yeni bir uç panelde kullanılmaya
başlarsa `mock.js`'e eklenir (kapsanmayan uç konsola `[kapi-mock] KAPSANMAYAN UÇ` yazar).
