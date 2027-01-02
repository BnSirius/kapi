Türkçe | [English](en/PACKAGING.md)

# Linux paketleme ve yayın

Hedef mimari `linux/amd64` (glibc 2.35+); yayımlanan ilk herkese açık sürüm `v0.1.0`'dır.
Başlangıç noktası Cargo çalışma alanı sürümüdür. Tauri, AUR, npm ve OpenAPI kayıtları aynı
sürümü taşır.

VDS'de sunucu dağıtımı GHCR'deki Docker imajı (`ghcr.io/bnsirius/kapi:0.1.0`) ve
[Compose kurulumuyla](DOCKER.md) yapılır. Linux masaüstünde `.deb`, `.rpm`, `.AppImage`,
masaüstü arşivi ve çekirdek arşivi GitHub Releases üzerinden indirilir.
Arch Linux için iki ayrı AUR paketi depoda hazırdır:

- [`kapi` PKGBUILD](../packaging/aur/kapi/PKGBUILD), GitHub etiketinin kaynak
  arşivinden Rust çekirdeğini ve Tauri uygulamasını `cargo build --release` ile derler.
- [`kapi-bin` PKGBUILD](../packaging/aur/kapi-bin/PKGBUILD), aynı GitHub sürümünün
  hazır masaüstü arşivini kullanır.

## 1. Yerel doğrulama

Komutları deponun kökünde çalıştır. Paketleme denetimi örnek arşivler ve yapay bir
imza anahtarı kullanır. Yayın anahtarı ve gerçek kasa gerekmez.

```sh
/usr/bin/python3 -I -S scripts/agent-safe-run.py --rust /usr/bin/python3 -I -S scripts/verify-packaging.py
/usr/bin/python3 -I -S scripts/agent-safe-run.py /usr/bin/python3 -I -S -m unittest discover -s scripts/tests -p test_release_artifacts.py -v
/usr/bin/python3 -I -S scripts/agent-safe-run.py --rust /usr/bin/python3 -I -S scripts/shell-tauri-build.py --test
```

## 2. GitHub Actions provası

1. Yayına girecek commit `main` dalında ve **CI** yeşil olmalı. Rust, panel, uygulama,
   paketleme ve iki bağımlılık taramasının sonucunu aynı commit için kaydet.
2. **Actions → release → Run workflow** ile `main` üzerinde etiketsiz prova yap.
   Bu çalışma `0.1.0-dev.<commit>` adlı çekirdek arşivi ve sağlama toplamını üretir.
   Arşivdeki çekirdek ikilisinin `--version` çıktısı Cargo sürümünü (`0.1.0`) gösterir.
   GitHub Release, kaynak doğrulama belgesi ve GHCR imajı etiket akışında üretilir.
3. Masaüstü paketleri kapsama alınacaksa `KAPI_BUNDLE_JOB=true` depo değişkeni ile
   provayı tekrarla. Tauri CLI sürümü, iş akışında sabitlenen `2.12.6` değeridir.
   İndirilen dosya setinde masaüstü arşivi, `.deb`, `.rpm`, AppImage ve sağlama
   toplamları bulunmalı.

## 3. Temiz ortamda kurulum provası

- **Çekirdek:** Arşivdeki SHA-256 değerini doğrula, Linux x86_64 üzerinde ikilinin
  sürümünü ve açılışını kontrol et. Ayrı, yapay bir kasayla kilitleme ve yeniden
  açma, şifreli yedek alma ve ayrı konuma geri yükleme akışlarını dene.
  Çekirdek ve tepsi ikililerinin en yüksek glibc sembol sürümü `2.35` veya altı
  olmalı. Geri yükleme provasında yedekle eşleşen `kapi.keys.json` ve şifreli
  veritabanı kopyasını aynı yeni dizine koy. Yedek kopyasını `kapi.db` adıyla aç
  ve bilinen yapay kayıtları kontrol et.
- **Masaüstü:** Dağıtılacak her paket türünde kurulum, tek pencere, tepsi ve tam
  çıkışı dene. Kaldır ve yeniden kur. Yapay kasanın korunmasını doğrula.
- **Docker:** Temiz bir Linux VM'de veya test VDS'sinde
  [Compose ile kaynaktan derle](DOCKER.md#kaynaktan-derleme-yedek-yol) (veya yayınlanan GHCR imajını çek). Ayrı bir yapay
  kalıcı birim ile başlat, kapsayıcıyı yeniden oluştur ve kasanın yeniden açıldığını
  doğrula. İki yapay cihazla HTTPS eşitleme denemesinin sonucunu kaydet.
- **AUR:** GitHub'da etiketin kaynak arşivi ve masaüstü arşivi yayınlandığında
  her PKGBUILD'e kendi arşivinin SHA-256 değerini yaz. `kapi` ve `kapi-bin`
  klasörlerinde ayrı ayrı `makepkg --printsrcinfo > .SRCINFO` çalıştır.
  `verify-packaging.py --strict-release` ve temiz Arch kurulum denemelerinden
  sonra her AUR paketinin köküne kendi `PKGBUILD`, `.SRCINFO` ve
  `kapi.install` dosyalarını koy.

## 4. Güncelleme imzası ve etiket

Yayın sorumlusu Ed25519 imza anahtarını kendi güvenli ortamında
`scripts/update-key.py generate --out` ile hazırlar. Yalnız açık anahtar
`crates/kapi-server/src/update/mod.rs` içindeki `PUBLIC_KEY_HEX` sabitine
girer. Özel anahtar GitHub Actions'taki korumalı `release` ortamının
`KAPI_UPDATE_SIGNING_KEY` sırrı olarak eklenir ve çevrimdışı yedeği tutulur.
Ortamın onay ve etiket kurallarını yayın öncesinde kontrol et. Anahtar hazır
olduğunda GitHub Actions her onaylı etikette güncelleme bildirimini imzalar.

Yayın onayından sonra sınanan commit için sürüm etiketi (ör. `v0.1.0`) gönderilir. GitHub
Release üzerinde arşivleri, SHA-256 değerlerini, `latest.json` ve
`latest.json.sig` dosyalarını ve kaynak doğrulama belgesini kontrol et. GHCR'de
sürüm ve `latest` etiketlerinin yayınlanan commit'i gösterdiğini doğrula.

Yayın sorununda ilgili paket için dağıtımı durdur ve düzeltmeyi yeni bir sürüm
olarak hazırla. Geri dönüş gerekiyorsa bir önceki ikiliyi, o sürümde alınan
şifreli kasa yedeğiyle ayrı bir dizinde dene. Yerel `0.9.0-rc.1` geliştirme
derlemesinden elle geçiş gerekir, çünkü o sürüm otomatik sıralamada
`0.1.0`'dan daha yenidir.
