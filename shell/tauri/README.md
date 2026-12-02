# kapi masaüstü programı (Tauri 2)

7.1 prototipinden 7.3'te tek "kapi" programına dönüştü: tray simgesini kendisi çizer (`kapi-desktop`, ksni), pencere
yalnız açıkken var olur, tek örnek çalışır, parolasız salt okuma oturumu açar. Tasarım, akışlar ve kullanıcı kontrol
listesi: docs/MASAUSTU-UYGULAMA.md. Karar: docs/KARARLAR.md §10.7. 7.1 ölçümleri:
docs/KABUK-PROTOTIPI.md.

**Ajanlar pencereyi ve tray'i hiç çalıştırmadı.** Yalnız derleme, clippy, fmt ve birim testleri izolasyon içinde
koştu. Pencereyi/tray'i açmak, ölçmek ve karar vermek kullanıcıya aittir.

Kaynak düzeni: `src/main.rs` (Tauri/GTK yapıştırıcı), `args.rs`, `window_state.rs` (pencere durum makinesi),
`instance.rs` (tek örnek soketi), `login.rs` (çekirdek bulma/başlatma, yerel giriş), `url_policy.rs` (gezinti ilkesi),
`setup_core.rs` (7.4c: ilk açılış kararı, kurulum çekirdeği alt süreci, bitiş tespiti ve servis kurulumu),
`dist/` (gömülü yerel sayfalar: kilitli, çekirdek yok, hata, kurulum başlatılamadı).

## Derleme (izolasyon içinde)

```sh
/usr/bin/python3 -I -S scripts/agent-safe-run.py --rust /usr/bin/python3 -I -S scripts/shell-tauri-build.py --release
# ayrıca: --test, --clippy, --fmt (birlikte verilebilir)
```

`shell/` izolasyonda salt okunurdur ve tauri-build crate dizinine yazar; betik crate'i (vendor hariç) geçici dizine kopyalar, `vendor/`'u bağlar ve orada derler. Crate `../../crates/kapi-desktop`'a bağlıdır (kök çalışma alanından miras alır); bu yüzden geçici dizin repo düzenini taklit eder: `<tmp>/shell/tauri` (kopya) ile `<tmp>/crates`, `<tmp>/Cargo.toml`, `<tmp>/Cargo.lock` (repoya sembolik bağ). Çıktı: `target/agent/shell-tauri/release/kapi-app` (yaklaşık 10,2 MiB, strip + LTO + `opt-level=s`; 7.1'deki 3,3 MiB'tan büyük çünkü tray/istemci için `kapi-desktop` ve onun `kapi-store` (SQLCipher) bağımlılıkları da bağlanıyor). Bağımlılıklar `shell/tauri/vendor/`'dadır (gitignore'lu), ağ gerekmez.

## Çalıştırma (kullanıcının masaüstünde)

```sh
target/agent/shell-tauri/release/kapi-app             # tray + pencere (çekirdek 127.0.0.1:8765'te olmalı)
target/agent/shell-tauri/release/kapi-app --background # yalnız tray
```

Çalışma zamanında WebKitGTK 4.1, GTK3, libsoup3 ve bir StatusNotifier ana bilgisayarı gerekir. Seçenekler ve ortam
değişkenleri docs/MASAUSTU-UYGULAMA.md'de; kısaca `--host`, `--port`, `--data-dir`, `--background`, `--no-tray`, `--disable-dmabuf`.

**İlk açılış sihirbazı (7.4c).** Kasa yoksa ya da kurulum bitmemişse program çekirdeği kendisi `kapi serve --setup-app` ile başlatır ve pencereyi sihirbaza açar (`kapi` ikilisi `kapi-app`'in yanında ya da `PATH`'te aranır). Gerçek kasana dokunmadan denemek için ayrı dizin ve port:

```sh
cp target/release/kapi target/agent/shell-tauri/release/kapi   # PATH'teki eski kapi kullanılmasın
target/agent/shell-tauri/release/kapi-app --data-dir /tmp/kapi-sihirbaz-deneme --port 8799 --no-tray
```

Bu "özel düzen"de kullanıcı birimi ve açılış girdisi yazılmaz. Anahtar zinciri uyarısı ve temizlik: docs/ILK-ACILIS.md §11.8.

**Geliştirme/ölçüm kipi:** `--url <URL>` (ya da `KAPI_SHELL_URL`) verilirse program URL'yi doğrudan açar; tray, tek örnek
ve yerel giriş yoktur, pencere kapanınca program biter. Yapay veriyle:

```sh
python3 -I -S scripts/app-build.py
python3 -I -S scripts/app-harness/build.py /tmp/kapi-app-harness
python3 -I -S scripts/app-harness/serve.py /tmp/kapi-app-harness   # http://127.0.0.1:18474/app/?senaryo=dolu
# başka bir terminalde:
target/agent/shell-tauri/release/kapi-app --url 'http://127.0.0.1:18474/app/?senaryo=dolu'
```

`KAPI_SHELL_EXIT_AFTER_MS=<n>`: ilk sayfa yüklendikten n ms sonra temiz çıkış. Ölçüm sözleşmesi (`scripts/shell-measure.py`)
değişmedi: ilk sayfa yüklenince stdout'a tam olarak `kapi-shell: ready` yazılır ve flush edilir; stdout'a başka hiçbir şey
yazılmaz, tanılar stderr'e gider.

## Güvenlik tercihleri

- `--url` geliştirme adresi saf bir işlevle doğrulanır (`src/url_policy.rs`, birim testli): yalnız `http`/`https`; `http` yalnız `127.0.0.1`, `localhost`, `[::1]`; `https` her host. `file:`, `data:`, `javascript:`, loopback olmayan http ve kullanıcı bilgisi reddedilir: stderr'e mesaj, çıkış kodu 2. Normal kipte adres `--host/--port`'tan kurulur ve yalnız loopback olabilir.
- Gezinti çekirdeğin origin'ine kilitli (`on_navigation`, `url_policy::decide`); başka origin'e gidiş engellenir. Yerel hata sayfası açıkken ek olarak `tauri://localhost` ve iki eylem bağlantısı (`kapi-action:retry`, `kapi-action:panel`) geçerlidir. `window.open` / yeni pencere reddedilir. Harici tarayıcıda yalnız çekirdeğin `/panel` adresi (yerel sayfadaki düğmeyle) ve Trakt'ın `https://trakt.tv/activate` / `https://auth.trakt.tv/activate` sayfaları (tam eşleşme izin listesi: https, varsayılan port, kullanıcı bilgisi/sorgu/parça yok) açılır.
- Çekirdek giriş kodu her pencere açılışında alınır; yazdırılmaz, günlüğe girmez.
- Özel IPC komutu yok, `capabilities/` yok, `withGlobalTauri` kapalı: uzak sayfa Tauri API'sine erişemez.
- İzin istekleri (kamera, mikrofon, konum, bildirim vb.) `on_permission_request` ile reddedilir.
- Yerel yer tutucu sayfa (`dist/index.html`) için CSP en kısıtlı düzeydedir; uzak sayfanın CSP'sini kapi sunucusu belirler.

## İndirmeler

- Pencere indirmeleri `on_download` ile yönetilir (`src/downloads.rs`, saf kısımları birim testli). Hedef klasör WebKit'in varsayılanıdır (ör. `~/İndirilenler`); kabuk değiştirmez. Yalnız uygulamanın kendi ürettiği indirmeler kabul edilir: çekirdeğin origin'inden gelen `blob:` URL'leri (Wrapped PNG) ve çekirdeğin kendi origin'i; diğer her şey reddedilir.
- İndirme bitince masaüstü bildirimi gösterilir (`org.freedesktop.Notifications`, `zbus` blocking, ayrı iş parçacığı): "Kaydedildi: <dosya adı>" ya da "İndirilemedi: <dosya adı>"; yalnız dosya adı gösterilir, tam yol değil. Başarıda bildirime tıklamak dosyanın klasörünü `xdg-open` ile açar (en çok 10 dk beklenir). Bildirim gönderilemezse (D-Bus yok) stderr'e tek satır yazılır, program etkilenmez.

## Bilinen sınırlar

- Pencere ve tray hiç açılmadı; Hyprland'da boyut, odak, ikinci başlatmada öne gelme, tray simgesi ve DMABUF davranışı bilinmiyor.
- Pencere sınıfı/app id `kapi-app` (ikili adı); GTK app id kapalı (tek örnek kendi soketimizle yapılır, GApplication'ın D-Bus tekil örneği kullanılmaz). `kapi` adı 7.5 paketlemesinde.
- `kapi-tray` ikilisi kod olarak duruyor ve aynı port kilidini kullanır; ikisi birlikte tray simgesi çizemez.
- İndirmeler ve yazdırma ele alınmadı (varsayılan WebKit davranışı).
- `icons/icon.png` tek renkli (#2a6fdb) 64x64 yer tutucudur (stdlib Python ile üretildi); gerçek ikon `assets/icon.svg`'den sonra üretilebilir.
- Paketleme (`bundle`) kapalı; yalnız çıplak ikili var. Yazı tipi/görsel farkları WebKitGTK ile Chromium arasında beklenir.
- `KAPI_SHELL_EXIT_AFTER_MS` çıkışı ayrı iş parçacığından durum makinesine `Quit` gönderir (`AppHandle::exit(0)`).
