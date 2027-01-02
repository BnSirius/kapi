# kapi Site Card Example (`examples/site-karti/`)

English | [Türkçe](#türkçe)

A zero-dependency, build-free "Now listening / Recently played" widget that reads kapi's unauthenticated `/public/*` JSON endpoints.

## What It Shows

- **Currently playing** via `GET /public/now` (`listening` slot: track title, artist, album).
- **Recent listens** via `GET /public/timeline?type=listen&limit=5`.
- **Cover art** via `GET /public/media/events/{id}/image`, fetched with `mode: "cors"` and `credentials: "omit"` and rendered through `URL.createObjectURL` (`blob:` URL). Because kapi sends `Cross-Origin-Resource-Policy: same-origin` on image responses, a cross-origin `<img src>` would be blocked by the browser; fetching into a `blob:` URL stays within the configured CORS allowlist without leaking credentials.

Key behaviour in `kart.js`:
- All server strings are inserted via `textContent` / `alt` only (no `innerHTML` or HTML parsing).
- Polls every 45 s while visible, pauses immediately when the tab is hidden (`visibilitychange`), and refreshes when visible again.
- Treats `404` as "public view closed" (backs off to 5 min), honors `Retry-After` on `429` with exponential backoff up to 5 min while preserving the last good list, and revokes `blob:` URLs when tracks roll off.

## Usage

Set the `data-base` attribute on `#kapi-kart` in `index.html`:

- **Same origin** (kapi proxied under the same site): leave `data-base=""` empty.
- **Cross origin** (kapi on another origin, e.g. `https://kapi.example.test`):
  ```html
  <section id="kapi-kart" class="kart" data-base="https://kapi.example.test" aria-label="Now listening and recent listens">
  ```
  `data-base` must be an `http(s)` origin only (no path, query, fragment, or credentials). Opening `index.html` over `file://` requires an explicit `data-base`.

### Server Setup

1. **Enable the built-in `public` view** (disabled by default): enable it in `/panel/#/gorunumler` or via `PUT /v1/views/public` with `enabled: true`.
2. **Allow the card's origin for cross-origin deployments**: set `KAPI_PUBLIC_CORS_ORIGINS="https://your-site.example"` (or `--public-cors-origin https://your-site.example` / `public_cors_origins` in `kapi.toml`). Wildcards (`*`) and `null` are not accepted.

### Recommended CSP Header

For a cross-origin deployment (replace `https://kapi.example.test` with your kapi origin, or `'self'` for same-origin):

```text
Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; img-src blob:; connect-src https://kapi.example.test; base-uri 'none'; form-action 'none'
```

## Running Tests

Deterministic `node --test` suite using mock `fetch` (synthetic data only):

```sh
/usr/bin/python3 -I -S scripts/agent-safe-run.py node --test examples/site-karti/kart.test.mjs
```

## Related Documentation

- [API Reference (EN)](../../docs/en/API.md)
- [Dış API Sözleşmesi (TR)](../../docs/API-SOZLESMESI.md)

---

## Türkçe

Bağımlılıksız, derleme gerektirmeyen ve kapi'nin kimliksiz `/public/*` JSON uçlarını okuyan "Şu an dinleniyor / Son dinlenenler" site kartı örneği.

### Ne Gösterir

- **Şu an dinlenen parça:** `GET /public/now` (`listening` slotu: parça adı, sanatçı, albüm).
- **Son dinlenenler:** `GET /public/timeline?type=listen&limit=5`.
- **Kapak görselleri:** `GET /public/media/events/{id}/image`. Sunucu bu yanıtta `Cross-Origin-Resource-Policy: same-origin` gönderdiği için farklı origin'deki doğrudan `<img src>` engellenir; kart görselleri `mode: "cors"` ve `credentials: "omit"` ile çekip `URL.createObjectURL` (`blob:` URL) üzerinden gösterir.

`kart.js` temel davranışları:
- Sunucudan gelen tüm metinler yalnız `textContent` / `alt` ile yazılır (`innerHTML` veya HTML ayrıştırma yoktur).
- Sekme görünürken 45 sn'de bir yoklar, sekme gizlenince (`visibilitychange`) bekleyen zamanlayıcıyı ve uçuştaki istekleri durdurur, görünür olunca hemen yeniler.
- `404` yanıtında "Public görünüm kapalı" durumuna geçip 5 dk aralıkla yoklar; `429` yanıtında `Retry-After` ve üstel geri çekilme (en çok 5 dk) uygular, son geçerli listeyi korur; listeden çıkan kapakların `blob:` URL'lerini serbest bırakır.

### Kullanım

`index.html` içindeki `#kapi-kart` öğesinin `data-base` özniteliğini ayarlayın:

- **Aynı origin** (kapi aynı site altında reverse proxy ile sunuluyorsa): `data-base=""` boş bırakın.
- **Farklı origin** (kapi başka bir adresteyse, ör. `https://kapi.example.test`):
  ```html
  <section id="kapi-kart" class="kart" data-base="https://kapi.example.test" aria-label="Şu an dinlenen ve son dinlenenler">
  ```
  `data-base` yalnızca `http(s)` origin içermelidir (yol, sorgu, parça veya kullanıcı bilgisi olamaz). Dosya `file://` üzerinden açılıyorsa `data-base` zorunludur.

### Sunucu Yapılandırması

1. **Yerleşik `public` görünümünü açın** (varsayılan kapalıdır): `/panel/#/gorunumler` üzerinden veya `PUT /v1/views/public` (`enabled: true`) ile etkinleştirin.
2. **Farklı origin kullanımı için CORS izin listesini verin:** sunucuda `KAPI_PUBLIC_CORS_ORIGINS="https://siteniz.example"` ortam değişkenini (veya `--public-cors-origin` / `kapi.toml` içinde `public_cors_origins`) tanımlayın. `*` ve `null` kabul edilmez.

### Önerilen CSP Başlığı

Farklı origin kurulumu için (`https://kapi.example.test` yerine kendi kapi origin'inizi, aynı origin için `'self'` yazın):

```text
Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; img-src blob:; connect-src https://kapi.example.test; base-uri 'none'; form-action 'none'
```

### Testleri Çalıştırma

Sahte `fetch` ve yapay verilerle deterministik `node --test` paketi:

```sh
/usr/bin/python3 -I -S scripts/agent-safe-run.py node --test examples/site-karti/kart.test.mjs
```

### İlgili Belgeler

- [Dış API Sözleşmesi (TR)](../../docs/API-SOZLESMESI.md)
- [API Reference (EN)](../../docs/en/API.md)
