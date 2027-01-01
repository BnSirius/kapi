# Docker kurulumu (adım 6.2)

VDS'de kapi'yi Docker ile çalıştırmak için dosyalar `deploy/docker/` altındadır: `Dockerfile`,
`compose.yaml`, `compose.build.yaml` (kaynaktan derleme geçersiz kılması), `Caddyfile`, `env.ornek`. Sunucu rolünün API davranışı
[API sözleşmesinde](API-SOZLESMESI.md#rust-dönemi-ekleri-p1) anlatılır. Varsayılan kurulum yolu, sürüm etiketinde GHCR'ye
itilen **hazır imajı** çeker (VDS'e yalnız üç dosya konur, aşağıda "Kurulum"); kaynaktan derleme yedek yoldur
(`compose.build.yaml`). GitHub sürümlerindeki hazır Linux ikilisi Docker'sız kurulum içindir.

> **0.1.0 hazırlığı:** GHCR imajı yayınlanana kadar [kaynaktan derleme](#kaynaktan-derleme-yedek-yol) yolunu kullan.
> Yapılandırma ve CIDR kontrolleri izole ortamda geçti. İmajı derleme, yapay kasayla başlatma ve kalıcı birimle
> yeniden başlatma sınaması yayın hazırlığının parçasıdır.

## Mimari

```
internet ──80/443──> Caddy (otomatik HTTPS) ──iç ağ kapi-ic (internal)──> kapi (8765, yayımlanmaz)
   (ağ kapi-genel)                                                          ├─ /data (kasa volume'u)
                                                                            └─ giden trafik: ağ kapi-cikis
```

- **kapi** yalnız `kapi-ic` ağında dinler (`expose`, `ports` yok). Dışarıdan yalnız Caddy'nin 80/443
  portları açıktır. `kapi-ic` **`internal: true`**'dur (dışarı yolu yok). kapi'nin bulut
  toplayıcılar için giden internet erişimi ayrı `kapi-cikis` ağından gelir; Caddy bu ağa bağlı
  değildir, kendi `kapi-genel` ağıyla 80/443'ü yayımlar ve ACME'ye çıkar.
- **Kural: `kapi-ic` ağına başka kapsayıcı bağlama.** Aynı ağdaki bir kapsayıcı `kapi:8765`'e
  doğrudan ulaşır (Caddy'nin gövde/zaman aşımı sınırlarını atlar) ve `NET_RAW` yetkisiyle ARP ile
  Caddy'nin adresini taklit edip `X-Forwarded-*` başlıklarına güvenilen eş olabilir.
- **Caddy** sertifikayı Let's Encrypt'ten kendisi alır/yeniler. `X-Forwarded-For/Proto` başlıklarını
  istemcininkini ezerek kendisi yazar; Host aynen iletilir.
- kapi, bu başlıklara yalnız TCP eşi Caddy'nin **sabit iç adresi** (`172.28.0.2`) ise güvenir
  (`KAPI_TRUSTED_PROXIES`). `kapi-ic` yalnız kapi ve Caddy'yi içerdiği sürece başka bir kapsayıcı
  başlıkları sahteleyemez; ağa üçüncü bir kapsayıcı eklenirse bu güvence kalkar (yukarıdaki kural).
  Compose'taki `ip_range: 172.28.0.128/25`, dinamik atamayı üst yarıya sınırlar; `172.28.0.2`
  Caddy'ye ayrılı kalır (kapi önce başlasa bile adres çakışmaz).
- Güvenlik başlıkları (CSP, `X-Frame-Options`, `nosniff`, `Referrer-Policy`, `Cache-Control: no-store`,
  HSTS) kapi'den gelir; Caddy bunları **eklemez** (çift başlık olmasın). Caddy yalnız `Server`
  başlığını siler.
- Caddy yavaş istemcilere karşı sınırlıdır: `read_header 10s`, `read_body 15s`, `idle 2m` ve
  `request_buffers 5MB` (gövde Caddy'de tamamlanmadan kapi'ye iletilmez; yarım gövde damlatan
  kimliksiz bağlantılar kapi'nin bağlantı yuvalarını tutamaz). `request_buffers` Caddy 2.9+ sözdizimidir;
  `caddy:2.10.2-alpine` güncelse sorun olmaz, eski imajda `caddy validate` hata verir. Caddy'nin
  kendi ürettiği hata yanıtlarına (413, 502/504) `handle_errors` ile asgari güvenlik başlıkları
  eklenir; kapi'den gelen yanıtlara dokunulmaz.
- Kaynak tavanları: kapi `pids_limit: 256`, `mem_limit: 1g`; Caddy `pids_limit: 128`,
  `mem_limit: 256m`. Büyük kasa/özet işlerinde bellek yetmezse `mem_limit`'i artır.
- Gövde sınırı: Caddy 5 MB'ta keser; kapi uç başına kendi sınırını uygular (en büyüğü 4 MiB senkron
  paketi, bkz. [API sözleşmesi](API-SOZLESMESI.md#rust-dönemi-ekleri-p1)).
- İmaj: derleme aşaması `--locked --offline` ve `vendor/` ile ağsız derler; SQLCipher ve OpenSSL
  ikiliye statik gömülür (çalışma imajında ek kütüphane yok). Çalışma imajı `debian:bookworm-slim`,
  kullanıcı `10001` (root değil), `read_only` kök dosya sistemi, `cap_drop: ALL`.
  `HEALTHCHECK` kapsayıcı içinden `GET /health` çağırır, yanıt gövdesini okumaz. `/health`
  anonim çağırana yalnız `{"status":"ok"}` döner (sürüm ve kilit durumu yok); kilit durumunu
  panel `GET /v1/panel/session`'dan okur.

## Yapılandırma (`kapi.toml` ya da ortam)

`kapi serve` sır olmayan ayarları üç yerden alır; öncelik **komut satırı > ortam > dosya > varsayılan**.

| Ayar | Bayrak | Ortam | `kapi.toml` anahtarı |
| --- | --- | --- | --- |
| Veri dizini | `--data-dir` | `KAPI_DATA_DIR` | `data_dir` |
| Rol | `--role` | `KAPI_ROLE` | `role` |
| Adres | `--host` | `KAPI_HOST` | `host` |
| Port | `--port` | `KAPI_PORT` | `port` |
| İzinli genel adlar | `--allowed-host` | `KAPI_ALLOWED_HOSTS` (virgülle) | `allowed_hosts` |
| Güvenilen vekiller | `--trusted-proxy` | `KAPI_TRUSTED_PROXIES` (virgülle) | `trusted_proxies` |
| `/public/*` için CORS originleri | `--public-cors-origin` | `KAPI_PUBLIC_CORS_ORIGINS` (virgülle) | `public_cors_origins` |
| Bağlantı sınırı | `--max-connections` | `KAPI_MAX_CONNECTIONS` | `max_connections` |
| İlk kurulum kipi (yalnız `--role server`, kasa yokken) | `--setup` | `KAPI_SETUP` (`1`/`0`) | `setup` |
| Yapılandırma dosyası | `--config YOL` | `KAPI_CONFIG` | – |

- `trusted_proxies` tek IP ya da CIDR alır; örnek `172.28.0.2` ya da `172.28.0.0/24`. Çok geniş
  ağlar reddedilir: IPv4 öneki en az `/8`, IPv6 en az `/32` (`0.0.0.0/0`, `::/0` bir yazım hatasıyla
  `X-Forwarded-*` güvenini tüm internete açardı). Host bitleri sıfır olmalı
  (`10.0.0.1/8` yazım hatası sayılıp reddedilir). Mümkün olan en dar aralığı (Caddy'nin tek adresi) ver. Liste değerleri birleşmez, üst öncelikli kaynak
  listeyi tamamen belirler.
- `public_cors_origins` (varsayılan boş = CORS yok): başka bir sitenin tarayıcıdan **yalnız**
  tokensız `/public/*` uçlarını okuyabilmesi için tam `scheme://host[:port]` originleri. Yol, `*`,
  `null` ve şemasız değer başlangıçta açık hatayla reddedilir. Ayrıntılar [API sözleşmesinin CORS bölümünde](API-SOZLESMESI.md#24-cors-yalnız-public-68).
  Compose bunu `KAPI_PUBLIC_CORS_ORIGINS`
  olarak `.env`'den alır.
- Dosya kendiliğinden aranmaz; `--config` ya da `KAPI_CONFIG` ile açıkça verilir. Örnek:

  ```toml
  role = "server"
  host = "0.0.0.0"
  allowed_hosts = ["kapi.ornek.org"]
  trusted_proxies = ["172.28.0.2"]
  max_connections = 256
  ```

- **Katı:** bilinmeyen anahtar, tablo (`[bölüm]`), yinelenen anahtar ve geçersiz değer hata verir
  (çıkış kodu 2). Adında `password`, `secret`, `token`, `key`, `recovery`, `credential`, `auth`
  ya da `cookie` geçen her anahtar/`KAPI_*` değişkeni **gizli sayılıp reddedilir**; hata iletisi
  değeri yazmaz. Parola ve kurtarma anahtarı yapılandırmaya konmaz.
- Yalnız `serve` bu kaynaklara bakar. `init`, `token`, `sync` vb. için `--data-dir` bayrağı gerekir.
- Önemli: `KAPI_` önekli bilinmeyen bir ortam değişkeni de hata verir (yazım hatası sessizce
  yutulmasın diye).

## Hazır imaj (GHCR)

`v*` etiketi atıldığında `release.yml` imajı `deploy/docker/Dockerfile`'dan derleyip GitHub Container Registry'ye iter
(yalnız yerleşik `GITHUB_TOKEN`; ek hesap ya da secret yok). İmaj kaynaktan derlenmiş, `linux/amd64`'tür. Ad
`ghcr.io/<sahip>/kapi`'dir (sahip küçük harfle; bu depo için `ghcr.io/bnsirius/kapi`):

```sh
docker pull ghcr.io/bnsirius/kapi:<sürüm>    # örn. ghcr.io/bnsirius/kapi:0.9.0
```

* Etiketler: sürüm (`v1.2.3` için `1.2.3`) ve yalnız kararlı sürümde `latest`. Önsürümler (`v1.0.0-rc.1`) yalnız sürüm etiketini alır.
* İmajda OCI etiketleri (kaynak, sürüm, commit, lisans `AGPL-3.0-or-later`) ile provenance ve SBOM sertifikası bulunur.
* **İmaj ilk sürüm etiketinden (v0.9) önce yoktur**; o zamana kadar `docker compose up -d` imajı çekemez, "Kaynaktan derleme"yi kullan.
* **Görünürlük (bakımcının tek seferlik adımı):** ilk yayın GHCR'de **özel (private)** bir paket oluşturur. Herkesin
  `docker pull` yapabilmesi için GitHub'da paket ayarlarından (Packages > kapi > Package settings > Change visibility)
  paketi bir kez **public** yap.
* `compose.yaml` imajı `KAPI_IMAGE` ortam değişkeninden alır (varsayılan `ghcr.io/bnsirius/kapi:latest`). **Üretimde
  sürüm etiketine, tercihen özete sabitle** (`.env`: `KAPI_IMAGE=ghcr.io/bnsirius/kapi:0.9.0` ya da `...:0.9.0@sha256:<özet>`);
  `latest` her `pull`'da değişir. Özet: `docker buildx imagetools inspect ghcr.io/bnsirius/kapi:0.9.0`.
* Hazır imaj akışı henüz canlı denenmedi.

## Kurulum

Önkoşul: alan adının A/AAAA kaydı (ör. `kapi.ornek.alan`) VDS'e işaret eder, 80 ve 443 dışarıdan açıktır (80 doluysa yalnız 443 yolu aşağıdadır), VDS'te Docker ve Compose v2 vardır.

- **DNS kaydını ilk ziyaretten önce oluştur.** Kaydı `docker compose up -d` ve ilk tarayıcı ziyaretinden önce açıp DNS sağlayıcında doğru alan adı bölgesine (`zone`) girildiğini kontrol et. Kayıt yokken yapılan bir sorgu, yerel DNS çözümleyicide negatif önbelleği birkaç dakika boyunca (bazen daha uzun) tutarak kayıt eklendikten sonra da "sunucu bulunamadı" hatasına yol açabilir; ayrıca kayıt hazır değilken Caddy'nin başlattığı başarısız ACME denemeleri Let's Encrypt başarısız doğrulama hız sınırlarına yaklaşabilir.
- **Güvenlik duvarı (UFW ve `DOCKER-USER`).** Docker, yayımlanan portları `iptables` üzerinden yönlendirdiği için UFW kurallarını atlar. UFW'ye ek olarak sunucuda Docker trafiğini süzen bir `DOCKER-USER` zinciri varsa 443 (`tcp` ve `udp`; HTTP-01 kullanılıyorsa 80/`tcp`) bu zincire de eklenmelidir.

### 3 dosyayla kurulum (varsayılan)

VDS'e depo klonlamak, `cargo vendor` çalıştırmak ya da derlemek gerekmez; yalnız `compose.yaml`, `Caddyfile` ve `.env`
konur, imajı Docker GHCR'den çeker. `<SÜRÜM>` yerine yayımlanmış bir etiket yaz (örn. `v0.9.0`; `main` değil, etiket:
indirdiğin dosyalar çekeceğin imajla aynı sürümden olsun). İmaj ilk sürüm etiketinden (v0.9) önce yoktur.

```sh
mkdir -p ~/kapi && cd ~/kapi
curl -fsSLO https://raw.githubusercontent.com/BnSirius/kapi/<SÜRÜM>/deploy/docker/compose.yaml
curl -fsSLO https://raw.githubusercontent.com/BnSirius/kapi/<SÜRÜM>/deploy/docker/Caddyfile
curl -fsSL  https://raw.githubusercontent.com/BnSirius/kapi/<SÜRÜM>/deploy/docker/env.ornek -o .env
# .env: KAPI_DOMAIN ve ACME_EMAIL'i doldur; KAPI_IMAGE'i sürüme sabitle (örn. ghcr.io/bnsirius/kapi:0.9.0)
# Not: KAPI_DOMAIN veya ACME_EMAIL boşsa `docker compose` başlamayı reddeder (`${VAR:?}` zorunlu).
docker compose up -d
docker compose ps          # kapi "healthy", caddy "running" olmalı
docker compose exec kapi kapi setup-code --data-dir /data   # kurulum kodu; devamı "1. Kodu al" bölümünde
```

Kapsayıcı adı `kapi` değil `kapi-kapi-1`'dir (compose proje adı + servis); bu yüzden komutlar `docker compose exec kapi ...`
biçimindedir ve `compose.yaml`'ın bulunduğu dizinden çalışır.

### 80 portu doluysa (yalnız 443 + TLS-ALPN)

VDS'te 80 portunu başka bir servis kullanıyorsa (`compose.yaml` değiştirilmeden) yanına bir `compose.override.yaml` koyup Caddy'nin port listesini ez. Hostta başka bir vekil yalnız `127.0.0.1:443` dinliyorsa dış IP'yi (`<SUNUCU_IP>:443:443`) bağlamak çakışmayı önler:

```yaml
services:
  caddy:
    ports: !override
      - "<SUNUCU_IP>:443:443"
      - "<SUNUCU_IP>:443:443/udp"
```

80 portu açılmadığında Caddy, Let's Encrypt sertifikasını HTTP-01 yerine kendiliğinden **TLS-ALPN-01** ile 443 üzerinden alır (ek `Caddyfile` ayarı gerekmez; 443 dışarıdan erişilebilir ve DNS kaydı güncel olmalıdır).

### Kaynaktan derleme (yedek yol)

İmaj henüz yayımlanmadıysa ya da yerel değişiklik denemek istersen imajı kaynaktan derle. Depoyu klonla; imaj
bağımlılıkları depo kökündeki `vendor/` dizininden alır, depoda yoksa `cargo vendor --locked vendor` ile üret
(`.cargo/config.toml`'u geçici olarak kenara almak gerekir; komutlar kök README'dedir).

```sh
cd deploy/docker
cp env.ornek .env          # KAPI_DOMAIN ve ACME_EMAIL'i doldur
docker compose -f compose.yaml -f compose.build.yaml up -d --build
docker compose ps          # kapi "healthy", caddy "running" olmalı
```

`compose.build.yaml` yalnız `kapi` servisine `build:` ekler ve imajı `kapi:local` yapar (`KAPI_IMAGE` bu durumda yok
sayılır). Sonraki komutlarda (`ps`, `logs`, `restart`) iki `-f` bayrağını yazmak gerekmez; `up`/`build` için gerekir
(ya da `.env`'e `COMPOSE_FILE=compose.yaml:compose.build.yaml` yaz).

### Ön-yayın / deneme imajı (`workflow_dispatch` + ince imaj)

GHCR imajı henüz yayımlanmadan önce yerel makinede ya da VDS'te sıfırdan Rust derlemek istemezsen, GitHub Actions'ta
`.github/workflows/release.yml` iş akışını **`workflow_dispatch`** ile (girdisiz) elle çalıştırabilirsin. Bu koşu
`publish` ve `docker` (GHCR) işlerini çalıştırmaz, yalnız `build` işiyle `kapi-linux-x86_64` artifact'ını üretir
(`kapi-<sürüm>-x86_64-linux.tar.gz` ve `SHA256SUMS`; sürüm `X.Y.Z-dev.<commit>`, 30 gün saklanır).
İkili `ubuntu-22.04` (glibc 2.35) tabanlıdır ve `debian:bookworm-slim` (Debian 12) ile uyumludur.

Repoda ayrı bir ince `Dockerfile` dosyası yoktur. Artifact'ı indirip doğruladıktan sonra `deploy/docker/Dockerfile`'ın
**yalnız çalışma aşamasını** (`FROM debian:bookworm-slim` ve devamı; `COPY --from=build /out/kapi /usr/local/bin/kapi`
yerine arşivden çıkan `COPY kapi /usr/local/bin/kapi` satırıyla) kullanarak Rust derlemeden ince bir imaj oluşturabilirsin:

```sh
sha256sum -c SHA256SUMS
tar xzf kapi-*-x86_64-linux.tar.gz
# deploy/docker/Dockerfile'ın 2. aşamasını (FROM debian:bookworm-slim sonrası)
# `COPY kapi /usr/local/bin/kapi` olacak şekilde geçici Dockerfile.thin dosyasına kopyala,
# ardından çıkan kapi ikilisinin bulunduğu dizinde:
docker build -f Dockerfile.thin -t kapi:dev-<SHA> .
docker run --rm kapi:dev-<SHA> --version
```

Sonra `.env` dosyasında `KAPI_IMAGE=kapi:dev-<SHA>` yazıp standart `compose.yaml` ile başlat.
Not: `workflow_dispatch` artifact'ı için provenance attestation üretilmez (yalnız etiketli sürümde `publish` üretir).

### 1. Kodu al ve kasayı panelde oluştur (bir kez)

compose `KAPI_SETUP=1` ile gelir: veri dizininde kasa yoksa kapi **kurulum kipinde** başlar (kasa varsa bu ayar
yok sayılır ve günlüğe not düşer). Tek kullanımlık kurulum kodunu şu komutla al (K57; kod bellekte durur, diske yazılmaz):

```sh
docker compose exec kapi kapi setup-code --data-dir /data
```

Bekleyen kurulum yoksa komut açık bir mesajla sıfırdan farklı kodla çıkar; kod yanlış denemelerle tükendiyse bunu söyler
(`docker compose restart kapi` yeni kod üretir). Alternatif: kod başlangıçta günlüğe de **bir kez** yazılır
(`docker compose logs kapi`, "kapi ilk kurulum modu …" satırının altındaki ABCD-EFGH-… kodu).

1. Tarayıcıda `https://KAPI_DOMAIN/panel` adresini aç; giriş yerine **ilk kurulum** ekranı gelir.
2. Kodu, kasa parolanı (en az 8 karakter, iki kez), isteğe bağlı cihaz adını ve saat dilimini (tarayıcıdan önerilir) gir.
3. **Kurtarma anahtarı** bir kez gösterilir (sunucu saklamaz, günlüğe yazmaz). Parola yöneticine ya da kâğıda kaydet,
   "kaydettim" kutusunu işaretle ve devam et. Parola ve anahtar kaybolursa veri kurtarılamaz.
4. Sunucu kilitli kalır (K4); panel kilit açma ekranına geçer, parolanı bir kez daha yazarak gir.

Kod yalnız bu süreç için geçerlidir ve diske yazılmaz; `docker compose restart kapi` yeni kod üretir (kasa oluşmadıysa).
Yanlış kod 5. denemeden sonra bekletir, toplam 20 yanlışta geçersiz olur (kurulumu yeniden başlatarak sürdür).
Kod ve parola yalnız HTTPS ile kabul edilir (Caddy üzerinden `https://` adresi); düz http ile uzak erişimde
`SETUP_INSECURE_TRANSPORT` alırsın. Kurulumdan sonra `/v1/setup` hiç yoktur (`404`); istersen `.env`'den `KAPI_SETUP`
satırını silebilirsin (kasa varken zaten etkisizdir). Uçların davranışı [API sözleşmesinde](API-SOZLESMESI.md#513-i̇lk-kurulum-69-rusta-özgü).

**Yedek yol: `kapi init`.** SSH ile, betikten ya da paneli kurulum için hiç açmadan kurmak istersen, ilk `up`'tan önce

```sh
docker compose run --rm kapi init --data-dir /data
```

Parolayı iki kez sorar (en az 8 karakter) ve **kurtarma anahtarını bir kez** gösterir. `init` komutu `KAPI_*`
değişkenlerine bakmaz; kasa oluştuktan sonra `up` ettiğinde `KAPI_SETUP` kasa olduğu için yok sayılır. Mevcut bir
kasayı taşıyorsan `init` çalıştırma: kasa dizininin içeriğini `kapi-data` volume'una kopyala
(`kapi_kapi-data`, sahibi uid `10001`) ve taşımadan önce yedeğini al; anahtar dosyası
dizinde olduğundan kurulum kipi açılmaz.

### 2. İlk kilit açma

Sunucu **kilitli** başlar (kurulumdan hemen sonra da). Şu an kilit açma yöntemi yalnız web parolasıdır: tarayıcıda
`https://KAPI_DOMAIN/panel` adresini açıp kasa parolasını gir (kilitliyken giriş kasayı açar).
Sunucu yalnız web parolasıyla açılır (K4): otomatik kilit açma ve eşlenmiş masaüstü yöntemi yoktur;
`--role server --unlock-with-device` kullanım hatası olarak reddedilir (çıkış kodu 2).
Yeniden başlatma (güncelleme, çökme, VDS açılışı) kasayı yeniden kilitler; her seferinde parola
girmen gerekir.

Giriş ve kilit açma denemeleri istemci başına sınırlıdır: **5 başarısızlık / 15 dk**; istemci
IPv4'te tam adres, IPv6'da **/64 öneki**dir (adres `X-Forwarded-For`'tan okunur). Ayrıca tüm
istemciler için **toplam 200 başarısızlık / 15 dk** tavanı vardır (kaba kuvvet koruması; tavan
dolunca doğru parola da `429` alır). Bu tavan dağıtık bir saldırganla doldurulursa sahibi dışarıda
bırakmasın diye ağdan bağımsız bir kanal vardır:

```sh
docker compose exec kapi kapi unlock --data-dir /data
```

Komut parolayı gizli sorar (stdin terminal değilse tek satır okur) ve sunucunun veri dizinindeki
yalnız-sahip Unix soketine (`/data/kapi-unlock.sock`, kip `0600`, süreçle aynı uid'den başkası
kabul edilmez) iletir. Bu kanalın kendi yavaş sınırı vardır (2 sn'de 1 deneme) ve ağ sınırlayıcısını
saymaz/etkilemez. Soket kapanışta silinir. `docker compose exec` kapi kapsayıcısıyla aynı kullanıcıyla
(`10001`) çalışır; `-u` ile başka kullanıcı verirsen soket reddeder.

### Yeniden başlatma, güncelleme ve kilit riski (K4)

**Sunucu her yeniden başladığında kilitli açılır; kilidi açana kadar bulut kaynakları veri toplamaz ve `/public/*`
`404` verir.** Bu, bir hata değil tasarımdır, ama işletmede şunları bilmen gerekir:

- **Ne zaman kilitlenir.** `docker compose up -d` ile imaj yenilemek, `docker compose restart kapi`, kapsayıcının
  çökmesi (`restart: unless-stopped` onu geri getirir, ama **kilitli**), Docker'ın ya da VDS'nin yeniden başlaması
  (kernel güncellemesi, sağlayıcı bakımı dahil). Her seferinde kasayı panelden (ya da `docker compose exec kapi kapi unlock
  --data-dir /data`) elle açman gerekir. `HEALTHCHECK`'in `healthy` göstermesi **açık** demek değildir: `/health`
  kilitliyken de `200` verir.
- **Parola neden sunucuda saklanmaz.** Parola ve kurtarma anahtarı yapılandırmaya, ortama, diske ya da
  anahtar zincirine konmaz (K4); kasa anahtarı yalnız açıkken bellekte durur. Böylece diske/volume'a, `.env`'e, yedeğe ya da
  imaja erişen biri kasayı açamaz. Bedeli: sunucu kendi kendine açılamaz; otomatik kilit açma bilerek yoktur
  (`--unlock-with-device` sunucu rolünde reddedilir).
- **Kilitliyken ne olmaz.** Last.fm, ListenBrainz, Trakt, Steam, Hardcover, Maloja ve Koito yoklaması çalışmaz; scrobble alma ucu
  `503` verir (istemcin kendi kuyruğunda tutuyorsa sonra yeniden dener; tutmuyorsa o dinleme kaybolur); senkron işçisi durur
  (sunucuya push eden cihazlar `503` alır ve sonraki turlarda yeniden dener); `/public/*` `404` döner.
- **Kaçırılan veri aralığı.** Kaynaklar kilit açılınca **kaldığı yerden** devam eder: imleçler (Last.fm/Trakt/Maloja/Koito/
  ListenBrainz geçmişi) şifreli kasada durur ve ilk turda kilitli kalınan aralık, kaynağın geçmiş ucundan çekilir
  (Last.fm tamamlanan aralığın son 5 dakikasını yeniden sorgular; her tur sınırlıdır, uzun bir kesinti birkaç turda kapanır). Kaynağın geriye dönük vermediği şey kurtarılamaz:
  **anlık durumlar** (şimdi çalan şarkı, şimdi oynanan oyun, anlık izleme) ve kapi'ye doğrudan itilen, istemcide kuyruklanmayan
  scrobble'lar.
  Steam'de sayaç farkı görülebilir, ancak kesinti sırasında hangi saatte oynandığı geri getirilemez.
  Bu davranış kaynak belgelerinden ve `kapi-sources` kodundan okundu; gerçek bir kesintiyle canlı denenmedi.
- **İzleme önerisi.** `/health` yalnız süreç canlılığını söyler. Kilit durumu anonim `GET /v1/panel/session` ile dışarıdan
  okunur (kimlik gerektirmez, Host denetimine tabidir): kilitliyken `{"authenticated":false,"locked":true}` döner.
  Bir izleme aracı (Uptime Kuma, cron + `curl`) bunu dakikada birkaç kez sorup `"locked":true` görünce haber verebilir:

  ```sh
  curl -fsS https://KAPI_DOMAIN/v1/panel/session | grep -q '"locked":false' || echo "kapi kilitli ya da erişilemiyor"
  ```

  Bu uç genel istek sınırlarına tabidir; çok sık sorma (örneğin 1 dakikada bir yeter). `/public/*` `404`'ü karar için kullanılmaz: kaynak
  genel görünümü kapalıyken de `404` verir. Güncelleme ve VDS bakım pencerelerini kilidi açabileceğin bir zamana koy.
- **Güncellemede** kilit açma adımını sürecin parçası yap (aşağıdaki "Güncelleme" bölümü).

### 3. Senkron

Sunucu kasası gruba normal eşleştirmeyle katılır, cihazlar `kapi sync push-target
https://KAPI_DOMAIN` ile hedef ayarlar. Ayrıntılar [senkron kullanım rehberinde](SENKRON-KULLANIM.md#https-ile-sunucuya-gönderme).
Kasa kilitliyken alıcı `503` verir, bu yüzden
yeniden başlatmadan sonra önce kilidi aç.

## Güncelleme

Hazır imajla (varsayılan): önce yedek al (aşağıda; veri şeması yükselebilir, eski sürüme dönüş yedekle olur), sonra
`.env`'deki `KAPI_IMAGE` etiketini yeni sürüme çevir (`latest` kullanıyorsan gerekmez) ve:

```sh
cd ~/kapi                                  # compose.yaml'ın dizini
# gerekirse yeni sürümün compose.yaml/Caddyfile dosyalarını "3 dosyayla kurulum"daki gibi yeniden indir
docker compose pull                        # yeni kapi imajını çeker
docker compose up -d                       # değişen servisi yeniden oluşturur
docker compose ps && docker compose logs --tail 50 kapi
```

Kaynaktan derlediysen (yedek yol):

```sh
git pull                                   # yeni sürüm kaynağı (vendor/ güncel olmalı)
cd deploy/docker
docker compose -f compose.yaml -f compose.build.yaml build --pull   # taban imajları da yeniler
docker compose -f compose.yaml -f compose.build.yaml up -d
docker compose ps && docker compose logs --tail 50 kapi
```

**Kilit:** `up -d` kapi kapsayıcısını yeniden oluşturur, sunucu **kilitli** açılır ve kasayı elle açana kadar kaynaklar veri
toplamaz, `/public/*` `404` verir (bkz. [Yeniden başlatma, güncelleme ve kilit riski](#yeniden-başlatma-güncelleme-ve-kilit-riski-k4)).
Güncellemeyi bu yüzden başında olduğun bir zamana planla; açılış sonrası `curl -fsS https://KAPI_DOMAIN/v1/panel/session`
`"locked":true` diyorsa panelden ya da `docker compose exec kapi kapi unlock --data-dir /data` ile kasayı aç.

Ardından panelden kasayı yeniden aç. Caddy'yi yeniden başlatmak sertifikayı etkilemez
(`caddy-data` volume'unda durur). Eski imaja dönmek için `KAPI_IMAGE`'i önceki sürüm etiketine çevirip `docker compose up -d` çalıştır (kaynaktan
derlemede önceki commit'e geç, aynı komutlar); şema yükselmişse yalnız yedekten geri yükleme çalışır.

## Yedek ve geri yükleme

Kasa (`kapi-data`) tek doğru kaynaktır. Tutarlı kopya için kapi'yi durdur, sonra kopyala; çalışan
bir SQLite/SQLCipher dosyasının üstünden `tar` almak tutarsız olabilir.

```sh
cd deploy/docker
docker compose stop kapi
mkdir -p ~/kapi-yedek
docker run --rm -v kapi_kapi-data:/data:ro -v ~/kapi-yedek:/yedek debian:bookworm-slim \
  tar czf /yedek/kapi-kasa-$(date +%F).tgz -C /data .
docker compose start kapi                  # sonra paneli yeniden aç
```

- Yedek, kasa dosyalarını olduğu gibi (şifreli) içerir; parola ve kurtarma anahtarı olmadan açılmaz.
  Yine de yedeği şifreli/ayrı bir diske koy; kurtarma anahtarını **yedekle aynı yere koyma**.
- Boyutu ve arşivi kontrol et: `tar tzf ~/kapi-yedek/kapi-kasa-*.tgz | head`.
- İsteğe bağlı: `caddy-data` volume'unu da yedekle (sertifika ve ACME hesabı; kaybolursa Caddy yeniden
  alır, ama Let's Encrypt sınırlarına takılmamak için ardışık denemelerden kaçın).

Geri yükleme (kapi durmuşken, kasa volume'u boş ya da silinebilir olmalı):

```sh
docker compose stop kapi
docker run --rm -v kapi_kapi-data:/data -v ~/kapi-yedek:/yedek debian:bookworm-slim \
  sh -c 'rm -rf /data/* /data/.[!.]* 2>/dev/null; tar xzf /yedek/kapi-kasa-TARIH.tgz -C /data && chown -R 10001:10001 /data'
docker compose start kapi
```

## Riskler ve sınırlar

- **Kilit açıkken sunucu ele geçerse** bellekteki anahtar da ele geçer; parola panelden girilir ama
  süreç belleğinde tutulur. VDS'ye erişimi (SSH, Docker soketi) sıkı tut, Docker'ı root'suz ya da
  yalnız güvenilen kullanıcıyla kullan.
- **Alan adı** `KAPI_ALLOWED_HOSTS` ile sınırlıdır; doğrudan IP ile erişim `400` verir.
- Caddy, HTTP-01 ACME ve HTTP->HTTPS yönlendirmesi için 80 portunu kullanır; 80 doluysa yukarıdaki `compose.override.yaml` (`ports: !override`) ile yalnız 443 + TLS-ALPN-01 kullanılabilir.
- Sunucu rolünde yerel ActivityWatch ve Super Productivity toplayıcıları çalışmaz.
- **Saat dilimi.** Kasa saat dilimi (`PUT /v1/settings`) imajdaki `/usr/share/zoneinfo`'dan okunur; çalışma imajı `tzdata` kurar. Dilim veritabanı yoksa UTC dışı ad `400 TIMEZONE_INVALID` verir (sessizce UTC'ye düşülmez).
- Sabit iç adres (`172.28.0.0/24`) başka bir Docker ağıyla çakışırsa `compose.yaml`'daki `subnet`,
  `ip_range`, Caddy `ipv4_address` ve `KAPI_TRUSTED_PROXIES` birlikte değiştirilir.
- `docker compose logs` kapi'nin sabit metinli iletilerini içerir; erişim günlüğü yazılmaz.
- **Günlükler ve okuma hedefi (güvenlik denetimi A7).** Okuma hedefi `GET /v1/sync/read?...` URL sorgusunda
  gider; sorgu bir erişim günlüğüne düşerse hedef orada okunabilir. Bu yüzden `deploy/docker/Caddyfile` site bloğunda
  `log { output discard }` vardır (Caddy'de erişim günlüğü zaten varsayılan kapalıdır; bu satır onu açıkça kilitler ve
  `scripts/tests/test_docker_files.py` varlığını denetler). Dikkat edilecek iki şey: (1) Caddy'nin **hata** günlüğü
  (`docker compose logs caddy`; ör. kapi'ye ulaşılamadığında) istek adresini sorgusuyla birlikte yazabilir; bu günlüğü
  paylaşmadan önce `/v1/sync/read?` içeren satırları sil. (2) Önüne ayrı bir ters vekil ya da yük dengeleyici koyarsan onun
  erişim günlüğünde sorguyu kapat ya da sorgusuz biçim kullan; bu depo onu yönetmez.
- **İmaj sabitleme.** `caddy:2.10.2-alpine` ve `debian:bookworm-slim` etiketleri yeniden yayımlanabilir
  (`caddy:2.10.2-alpine` sürüm etiketidir ama özet değildir; etiketin varlığı çevrimdışı doğrulanamadı, `docker compose pull` hata verirse güncel bir 2.x etiketi yaz;
  `debian:bookworm-slim` kod adı etiketidir). Etiketler bilerek korundu (güvenlik yamaları gelsin); yeniden üretilebilirlik istiyorsan kurulumdan sonra
  özetleri sabitle: `docker buildx imagetools inspect caddy:2.10.2-alpine` çıktısındaki `sha256:` özetini
  `compose.yaml`'da `image: caddy:2.10.2-alpine@sha256:<özet>` olarak, Dockerfile'daki `FROM` satırlarına
  aynı biçimde yaz; güncellemeyi bilerek, özeti değiştirerek yap.

## Canlı doğrulama listesi (ilk kurulumda)

1. `docker compose pull` imajı çeker (kaynaktan derlemede `build` hatasız biter); `docker compose run --rm kapi --version` sürümü yazar.
2. `docker compose ps` kapi için `healthy` gösterir; `docker compose port kapi 8765` boş ya da `:0` döner
   (yayımlanmıyor).
3. `https://KAPI_DOMAIN/panel` geçerli sertifikayla açılır; ilk açılışta kurulum ekranı gelir (kod `docker compose logs kapi`'den), kurulumdan sonra parolayla kilit açılır. Kurulumdan sonra `curl -i https://KAPI_DOMAIN/v1/setup` `404` verir.
4. Yanıtta `Strict-Transport-Security`, `X-Frame-Options`, `Content-Security-Policy` **birer kez**
   vardır; çerezler `Secure` ve `__Host-` önekli (K1).
5. `curl -k -H 'Host: baska.ornek' https://SUNUCU_IP/` kapi'ye ulaşmaz (Caddy site eşleşmesi
   olmadığı için TLS/boş yanıt), doğrudan kapi'ye yanlış `Host` `400` verir.
6. `docker network inspect kapi_kapi-ic` `"Internal": true` gösterir; `kapi_kapi-cikis` yalnız
   kapi'ye, `kapi_kapi-genel` yalnız Caddy'ye bağlıdır (`docker network inspect` ile bak). Caddy
   `172.28.0.2`, kapi `172.28.0.128/25` içinde bir adres alır (kapi önce başlasa bile).
   `docker compose config` ve `docker compose exec caddy caddy validate --config
   /etc/caddy/Caddyfile` hatasız çalışır. Bir bulut toplayıcı (örn. Last.fm) açılınca kapi'nin
   giden bağlantısı çalışır (`kapi-cikis` ağı).
7. Yavaş-istemci (**kasa kurulduktan sonra** anlamlıdır; kurulum kipinde `/v1/sync/packets` gövdeyi okumadan hemen `503` döner): `curl -m 40 -X POST -H 'Content-Type: application/vnd.kapi.sync-packet' -H 'Content-Length: 100000' --data-binary @- https://KAPI_DOMAIN/v1/sync/packets` (stdin'e yazmadan bekle) en geç ~15 sn'de kesilir.
8. Caddy'nin kendi 413'ü (6 MB gövde) `X-Content-Type-Options` ve `Strict-Transport-Security` taşır.
9. `docker compose exec kapi kapi unlock --data-dir /data` kilitliyken parolayla kasayı açar.
10. Panelde giriş sınırlayıcısı gerçek istemci IP'siyle çalışır (başka ağdan 5 yanlış denemeden sonra
   `429`; kendi IP'n etkilenmez).
