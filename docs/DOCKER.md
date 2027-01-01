# Docker kurulumu

VDS'de kapi'yi Docker ile çalıştırmak için dosyalar `deploy/docker/` altındadır: `Dockerfile`,
`compose.yaml`, `compose.build.yaml` (kaynaktan derleme geçersiz kılması) ve `env.ornek`. Sunucu rolünün
API davranışı [API sözleşmesinde](API-SOZLESMESI.md#rust-dönemi-ekleri-p1) anlatılır.

Varsayılan `compose.yaml` **yalnızca `kapi` kapsayıcısını** ayağa kaldırır ve hostta yalnız
`127.0.0.1:8765` adresine bağlar. HTTPS ters vekilini veya tünelini (Caddy, Nginx, Traefik, Cloudflare
Tunnel, Tailscale Serve) kendin seçersin. Sürüm etiketinde GHCR'ye itilen hazır imaj varsayılandır;
kaynaktan derleme yedek yoldur (`compose.build.yaml`).

> **0.1.0 hazırlığı:** GHCR imajı yayınlanana kadar [kaynaktan derleme](#kaynaktan-derleme-yedek-yol) yolunu kullan.

## Mimari

```
internet ──HTTPS──> Kendi ters vekilin / tünelin ──> 127.0.0.1:8765 (kapi)
                    (Caddy / Nginx / Traefik /           └─ /data (kapi-data volume'u)
                     Cloudflare Tunnel / Tailscale)
```

- **kapi** hostta yalnız `127.0.0.1:8765`'i dinler (`127.0.0.1:${KAPI_BIND_PORT:-8765}:8765`); doğrudan
  dış arayüzde (`0.0.0.0`) düz HTTP yayımlanmaz.
- **Ters vekil / tünel:** TLS sonlandırmasını ve `Host`, `X-Forwarded-For`, `X-Forwarded-Proto`
  başlıklarını kendi vekilin yönetir. kapi bu başlıklara yalnızca TCP eşi `KAPI_TRUSTED_PROXIES`
  içindeyse güvenir; boş bırakıldığında `X-Forwarded-*` yok sayılır.
- **Güvenlik başlıkları:** CSP, `X-Frame-Options`, `nosniff`, `Referrer-Policy`, `Cache-Control: no-store`
  ve HSTS yanıt başlıklarını kapi kendisi gönderir; vekilinde bunları tekrar eklemene gerek yoktur.
- **Kaynak tavanları ve sertleştirme:** `pids_limit: 256`, `mem_limit: 1g`, `read_only: true`,
  `cap_drop: [ALL]`, `no-new-privileges:true`, root olmayan kullanıcı (`10001`). Büyük kasa/özet
  işlerinde bellek yetmezse `mem_limit`'i artır.
- **Gövde sınırı:** kapi uç başına kendi sınırını uygular (en büyüğü 4 MiB senkron paketi). Vekilinde
  en az `5 MB` istek gövdesi izni ve uzun bağlantılar için (`/v1/stream` SSE) okuma zaman aşımı ayarı bırak.
- **İmaj:** Derleme aşaması `--locked --offline` ve `vendor/` ile ağsız derler; SQLCipher ve OpenSSL
  ikiliye statik gömülür. Çalışma imajı `debian:bookworm-slim` tabanlıdır. `HEALTHCHECK` kapsayıcı
  içinden `GET /health` çağırır (`/health` anonim çağırana yalnız `{"status":"ok"}` döner; kilit
  durumu `GET /v1/panel/session`'dan okunur).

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

- `trusted_proxies` tek IP ya da CIDR alır; örnek `172.17.0.1` ya da `172.20.0.0/24`. Çok geniş ağlar
  reddedilir: IPv4 öneki en az `/8`, IPv6 en az `/32` (`0.0.0.0/0`, `::/0` reddedilir). Host bitleri
  sıfır olmalı (`10.0.0.1/8` reddedilir). Mümkün olan en dar aralığı (yalnız vekilinin IP'si) ver.
- `public_cors_origins` (varsayılan boş = CORS yok): başka bir sitenin tarayıcıdan **yalnız**
  tokensız `/public/*` uçlarını okuyabilmesi için tam `scheme://host[:port]` originleri.
- **Katı:** bilinmeyen anahtar, bilinmeyen `KAPI_*` ortam değişkeni ve adında `password`, `secret`,
  `token`, `key`, `recovery`, `credential`, `auth` ya da `cookie` geçen anahtarlar reddedilir.
- Yalnız `serve` bu kaynaklara bakar. `init`, `token`, `sync` vb. için `--data-dir` bayrağı gerekir.

## Hazır imaj (GHCR)

`v*` etiketi atıldığında `release.yml` imajı `deploy/docker/Dockerfile`'dan derleyip GitHub Container
Registry'ye iter (`ghcr.io/bnsirius/kapi`, `linux/amd64`):

```sh
docker pull ghcr.io/bnsirius/kapi:0.1.0
```

- Etiketler: sürüm (`v0.1.0` için `0.1.0`) ve kararlı sürümde `latest`. Önsürümler yalnız sürüm etiketini alır.
- İlk yayın GHCR'de paketi **private** oluşturur; herkesin çekebilmesi için GitHub Packages ayarlarından
  bir kez **public** yap.
- Üretimde `.env` içinde `KAPI_IMAGE=ghcr.io/bnsirius/kapi:0.1.0` (veya `@sha256:<özet>`) ile sabitle.

## Kurulum

### 2 dosyayla kurulum (varsayılan — GHCR imajı)

VDS'e depo klonlamak gerekmez; yalnız `compose.yaml` ve `.env` indirilir:

```sh
mkdir -p ~/kapi && cd ~/kapi
curl -fsSLO https://raw.githubusercontent.com/BnSirius/kapi/v0.1.0/deploy/docker/compose.yaml
curl -fsSL  https://raw.githubusercontent.com/BnSirius/kapi/v0.1.0/deploy/docker/env.ornek -o .env
# .env içine KAPI_DOMAIN, KAPI_IMAGE ve (vekilin için) KAPI_TRUSTED_PROXIES yaz
docker compose up -d
docker compose ps          # kapi "healthy" olmalı
docker compose exec kapi kapi setup-code --data-dir /data
```

### Kaynaktan derleme (yedek yol)

GHCR imajı henüz yayımlanmadıysa veya yerel değişiklik denemek istersen:

```sh
cd deploy/docker
cp env.ornek .env          # KAPI_DOMAIN ve KAPI_TRUSTED_PROXIES doldur
docker compose -f compose.yaml -f compose.build.yaml up -d --build
docker compose ps          # kapi "healthy" olmalı
```

`compose.build.yaml` yalnızca `build:` ekler ve imajı `kapi:local` yapar (`KAPI_IMAGE` yok sayılır).

### Ters vekil ve tünel örnekleri

`kapi` hostta `127.0.0.1:8765` üzerinde dinler. Hangi aracı kullanıyorsan ona yönlendir ve vekilin
kapsayıcıya ulaşan iç IP'sini `.env` içindeki `KAPI_TRUSTED_PROXIES` alanına yaz (host üzerinden
`127.0.0.1:8765`'e giden vekillerde kapsayıcıya gelen IP genelde Compose ağ geçididir; `docker network
inspect kapi_default` ile `Gateway` satırına bakabilirsin).

**Caddy (hostta kuruluysa):**
```caddyfile
kapi.ornek.org {
    log { output discard }
    reverse_proxy 127.0.0.1:8765
}
```

**Nginx (hostta kuruluysa):**
```nginx
location / {
    proxy_pass http://127.0.0.1:8765;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $remote_addr;
    proxy_set_header X-Forwarded-Proto https;
    proxy_buffering off;          # /v1/stream SSE için
    client_max_body_size 5m;
}
```

**Cloudflare Tunnel (`cloudflared`):**
- Zero Trust panelinde (veya `config.yml` içinde) `kapi.ornek.org` hedefini `http://127.0.0.1:8765`
  olarak yönlendir. Hostta 80/443 açman gerekmez.

**Tailscale Serve (yalnız kendi cihazlarına özel HTTPS):**
```sh
tailscale serve --bg http://127.0.0.1:8765
```
*(Bu durumda `KAPI_DOMAIN` olarak `<makine>.<tailnet>.ts.net` adını yaz.)*

> **Erişim günlüğü notu:** Okuma hedefi `GET /v1/sync/read?...` URL sorgusunda gider. Vekilinde mümkünse
> erişim günlüğünü kapat veya sorgu dizgisini (`query`) günlüğe yazma.

### 1. Kodu al ve kasayı panelde oluştur (bir kez)

`KAPI_SETUP=1` varsayılan açıktır: veri dizininde kasa yoksa kapi **kurulum kipinde** başlar (kasa varsa
yok sayılır). Tek kullanımlık kurulum kodunu al (kod bellekte durur, diske yazılmaz):

```sh
docker compose exec kapi kapi setup-code --data-dir /data
```

1. Tarayıcıda `https://KAPI_DOMAIN/panel` adresini aç; ilk kurulum ekranı gelir.
2. Kodu, kasa parolanı (en az 8 karakter), cihaz adını ve saat dilimini gir.
3. **Kurtarma anahtarı** bir kez gösterilir — güvenli yere kaydet.
4. Sunucu kilitli kalır; parolanı girerek kasayı aç.

**Yedek yol (`kapi init`):**
```sh
docker compose run --rm kapi init --data-dir /data
```

### 2. İlk kilit açma ve SSH üzerinden kilit açma

Sunucu her zaman **kilitli** başlar. Tarayıcıda `https://KAPI_DOMAIN/panel` üzerinden parolanla açabilirsin.
Ağ kaba-kuvvet sınırına takılırsa veya SSH üzerinden açmak istersen:

```sh
docker compose exec kapi kapi unlock --data-dir /data
```

### Yeniden başlatma, güncelleme ve kilit riski (K4)

**Sunucu her yeniden başladığında kilitli açılır; kilidi açana kadar bulut kaynakları veri toplamaz ve
`/public/*` `404` verir.** Bu tasarım gereğidir; parola ve kurtarma anahtarı sunucu diskinde saklanmaz.

- `HEALTHCHECK`'in `healthy` göstermesi kasanın **açık** olduğu anlamına gelmez (`/health` kilitliyken de `200` döner).
- Kilit durumunu dışarıdan izlemek için (Uptime Kuma / cron):
  ```sh
  curl -fsS https://KAPI_DOMAIN/v1/panel/session | grep -q '"locked":false' || echo "kapi kilitli"
  ```
- Kilit açılınca bulut kaynakları kaldığı imleçten geçmişi tamamlar; yalnızca kilitli aralıktaki anlık
  durumlar (`now playing`) geri getirilemez.

### 3. Senkron

Sunucu kasası gruba normal eşleştirmeyle katılır; cihazlar `kapi sync push-target https://KAPI_DOMAIN`
ile hedef ayarlar. Ayrıntılar: [SENKRON-KULLANIM.md](SENKRON-KULLANIM.md#https-ile-sunucuya-gönderme).

## Güncelleme

```sh
cd ~/kapi
docker compose pull
docker compose up -d
docker compose ps && docker compose logs --tail 50 kapi
```

Güncelleme kapsayıcıyı yeniden başlattığı için kasayı panelden veya `docker compose exec kapi kapi unlock --data-dir /data`
ile tekrar aç.

## Yedek ve geri yükleme

Tutarlı kopya için kapi'yi durdurup `kapi-data` volume'unu arşivle:

```sh
docker compose stop kapi
mkdir -p ~/kapi-yedek
docker run --rm -v kapi_kapi-data:/data:ro -v ~/kapi-yedek:/yedek debian:bookworm-slim \
  tar czf /yedek/kapi-kasa-$(date +%F).tgz -C /data .
docker compose start kapi
```

Geri yükleme:

```sh
docker compose stop kapi
docker run --rm -v kapi_kapi-data:/data -v ~/kapi-yedek:/yedek debian:bookworm-slim \
  sh -c 'rm -rf /data/* /data/.[!.]* 2>/dev/null; tar xzf /yedek/kapi-kasa-TARIH.tgz -C /data && chown -R 10001:10001 /data'
docker compose start kapi
```
