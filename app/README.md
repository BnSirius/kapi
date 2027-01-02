# kapi özet uygulaması (`app/`)

Türkçe | [English](#english)

React 19 + React Router 8 + Recharts 3 + Vite 8 + TypeScript. `/app/` altında kapi ikilisi tarafından sunulur
(API ve oturum kuralları: [docs/API-SOZLESMESI.md](../docs/API-SOZLESMESI.md)). Uygulama yalnız **okur ve gösterir**;
puan, liste, "izledim" gibi genel yönetim yazma eylemleri paneldedir. İstisnalar: ilk açılış sihirbazı (yalnız `kind:"setup"` kurulum oturumunda, kaynak/medya/ayar/cihaz anahtarı yazar), kendi bekleyen hesaplama işini iptal eden
`DELETE /v1/summary/jobs/{id}` (API katmanı yapar), Keşif'in takip listesi (`PUT|DELETE /v1/discover/follows/{kind}/{tmdb_id}`,
`FollowButton`; toplanmış veriyi değiştirmez, parolasız yerel oturum da yazabilir) ve inceleme yazımı (`PUT|DELETE /v1/reviews/{kind}/{item_key}`).

## Komutlar (repo kökünden; hepsi izole çalıştırıcıyla)

```sh
# Tip denetimi
/usr/bin/python3 -I -S scripts/agent-safe-run.py node app/node_modules/typescript/bin/tsc -p app/tsconfig.json
# Testler (vitest + jsdom)
/usr/bin/python3 -I -S scripts/agent-safe-run.py node app/node_modules/vitest/vitest.mjs run --root app --configLoader runner
# Derleme: app/dist ve spec/openapi/app-assets.json üretir (ikiliye gömülür; manifest testi bununla eşleşmeli)
/usr/bin/python3 -I -S scripts/app-build.py
# Yapay veriyle tarayıcı kontrolü: scripts/app-harness/README.md
```

Gerçek kapi servisine, kasaya ya da hesaplara istek atılmaz.

## CSP kuralları

Sunucu her `/app*` yanıtına şunu koyar: `default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self';
font-src 'self'; connect-src 'self'`. Sonuçları:

* Satır içi `<script>`/`<style>` yok; `style=""` içeren HTML **dizgesi** yok. React'in `style` prop'u CSSOM ile
  yazıldığı için serbesttir (`Skeleton`, `Poster`'daki `--angle` böyle çalışır).
* `data:`/`blob:` görsel yok (`vite.config.ts` → `assetsInlineLimit: 0`); SVG'ler dosya olarak `public/`'te durur.
  Görseller yalnız `/v1/image/events/{olay_id}` ve `/v1/image/discover/{kind}/{tmdb_id}` ile gelir.
* Harici CDN, harici yazı tipi, `eval`/`new Function` yok. Yazı tipi `@fontsource-variable/inter` (yerel woff2).
* Çıktı uzantıları `scripts/app-build.py` tablosunda olmalıdır (svg, woff2, css, js … var).

## Yapı

```
src/
  main.tsx, App.tsx          giriş, rotalar (basename /app)
  styles/                    tokens.css (renk, kaynak rengi, boşluk, radius, gölge, tipografi; açık/koyu),
                             reset.css, shell.css (kabuk), components.css (ortak bileşenler). Tek global CSS, k- öneki.
  lib/                       period.ts (dönem anahtarları, ISO hafta), format.ts (tr-TR sayı/süre/yüzde),
                             series.ts (seri → grafik/ritim/ısı haritası), sources.ts (kaynak meta), theme.ts
  api/                       types.ts (kapi.json şemalarından elle), client.ts, endpoints.ts, useQuery.ts, hooks.ts
  components/                Poster, Shelf, Hero, StatCard, RhythmDots, Heatmap, SectionHeader, Skeleton,
                             EmptyState, ErrorState, Duration, AreaSeries/BarSeries
  shell/                     Shell, Sidebar, TabBar (telefon), TopBar, PeriodPicker, usePeriod, nav.ts, ThemeToggle
  pages/                     Sayfa bileşenleri
  pages/wrapped/             Wrapped sunumu (/app/wrapped/:yıl, kabuk dışı, tembel parça + kendi CSS'i): model.ts (kartlar,
                             saf), share.ts (canvas PNG 1080×1920 / 1080×1080, "tainted" yedeği), ShareSheet, WrappedPage
  lib/wrapped.ts             Wrapped'a giden/dönen bağlantılar (dönem seçici, yıl özeti)
  pages/setup/               İlk açılış sihirbazı (/app/kurulum, kabuk dışı, tembel parça + setup.css) ve cihaz anahtarı onarımı
                             (/app/kurulum/onarim): SetupPage, useSetupState (adım makinesi), steps/*, sourceCatalog, errors, recovery
  api/setup.ts               Sihirbaz uçları (kurulum oturumu: 401'de /app/giris'e yönlenmez), kaynak/medya/cihaz anahtarı
public/                      logo-dark/light.svg, icon.svg
```

**Tema**: `<html data-theme="light|dark">`; öznitelik yoksa sistem tercihi. Koyu varsayılan paletin zemini `#07080b`.
Kaynak renkleri `--c-music|watch|games|books|usage|work`; bileşen kökünde `data-source="music"` verilirse `--src`
olarak çocuklara iner (`StatCard`, `Poster`, grafikler bunu kullanır).

**Dönem**: URL'de yaşar (`?period=2026-11`, `2026`, `2026-W47`, `2026-11-19`; `&compare=0` karşılaştırmayı kapatır).
Sayfalar `usePeriod()` döndürdüğü `params` ({period, compare}) ile `useStatsSummary(params)` / `useStatsDetail(...)`
çağırır. Menü gezintisi sorgu dizesini korur.

**API katmanı**: `getJson` çerezle (`credentials: 'same-origin'`) çalışır; 401 → `/app/giris`; hata gövdesi
(`{detail, code}`) `ApiError`; 429 → `Retry-After`; 202 → `/v1/summary/jobs/{id}` yoklaması (üst sınır, iptalde
sunucuda iş de iptal edilir); en çok 3 eşzamanlı istek. `useQuery(key, fetcher)` önbellek + iptal verir; `useNow()`
`/v1/now`'ı 15 sn'de bir yoklar, sekme gizliyken durur.

## Parçalama (bundle)

Sayfalar `App.tsx`'te `React.lazy` ile ayrı parçalardır; recharts yalnız `components/ChartsImpl.tsx` içindedir ve
`Charts.tsx` tembel sarmalayıcıları (Skeleton yedeği) onu yükler. Ortak kütüphaneler `vite.config.ts`
`build.rolldownOptions.output.codeSplitting.groups` ile `vendor-react|router|motion|charts` parçalarıdır. Çıktı adı
`assets/<ad>-<hash>.js` kalmalıdır (sunucunun immutable önbellek kuralı). `modulePreload.polyfill` kapalı kalır (CSP).

## Yeni sayfa ekleme

1. `src/pages/Ornek.tsx` yaz; verisini `usePeriod()` + `useStatsDetail('music', params)` gibi kancalarla al;
   `loading` iken `Skeleton`, `error` iken `ErrorState`, boşken `EmptyState` göster.
2. `src/App.tsx` içindeki `PAGES` haritasına `'/yol': lazy(() => import('./pages/Ornek').then((m) => ({ default: m.Ornek })))` ekle (menüde olmayan yeni yol ise `shell/nav.ts`'e satır ekle;
   `period: false` verirsen üst çubukta dönem seçici görünmez).
3. Sayfaya özel stil gerekirse `styles/` altına dosya aç ve `index.css`'ten içe aktar (CSP: satır içi stil yok).
4. Test: `src/**/*.test.tsx`; yeni uç kullanıyorsan `scripts/app-harness/mock.js`'e ekle ve `mock.schema.test.ts`'e URL'ini yaz.

## Oturum ve salt okuma

`useSession()` `/v1/app/session`'ı okur. `read_only: true` (masaüstünün parolasız `local` oturumu ya da `view`) iken menüdeki
yönetim paneli "parola gerekir" diye işaretlenir ve "Parolayla giriş" (`/app/giris`) bağlantısı çıkar. Yönetim uçlarının
`403 PASSWORD_REQUIRED` yanıtı `describeError`/`ErrorState`'te anlaşılır mesaj ve parolayla giriş bağlantısı olur.

## Bilinen eksikler

* **Görsel kimliği**: `/v1/stats/*` sıralama satırlarındaki `image_event` (görselli türlerde grubun dönemdeki, görünümün izin
  verdiği en yeni olayı) `Poster`a verilir; `RankingRow.id` yalnız tasks/projects/devices içindir. `/v1/now` slotları (`listening`, `watching`, `game`) opsiyonel `image_event` taşır (hero ve rozetler bunu kullanır; yoksa ışımalı yedek). `/v1/summary` ve keşif
  yanıtlarında yoktur (keşifte `poster_path` TMDB referansıdır, görsel proxy'ye bağlı değildir); orada ve görseli olmayan
  olaylarda `Poster` kaynak renginde yedek gösterir. Harness varsayılan olarak `image_event` üretir, `&gorsel=0` çıkarır.
* Sunucu saat dilimi (`tz`) gönderilmez; dönem sınırları kasa ayarına göredir.

---

## English

### Stack & Scope

React 19 + React Router 8 + Recharts 3 + Vite 8 + TypeScript, embedded in the `kapi` binary and served under `/app/` (see [docs/en/API.md](../docs/en/API.md)). The web app is primarily read-only; admin actions live in `/panel`. Exceptions are the desktop first-run setup wizard (`kind: "setup"` session), cancelling pending summary jobs (`DELETE /v1/summary/jobs/{id}`), Discover follows (`PUT|DELETE /v1/discover/follows/{kind}/{tmdb_id}`), and reviews (`PUT|DELETE /v1/reviews/{kind}/{item_key}`).

### Isolated Commands (from repo root)

```sh
# Type-check
/usr/bin/python3 -I -S scripts/agent-safe-run.py node app/node_modules/typescript/bin/tsc -p app/tsconfig.json
# Unit tests (vitest + jsdom)
/usr/bin/python3 -I -S scripts/agent-safe-run.py node app/node_modules/vitest/vitest.mjs run --root app --configLoader runner
# Build app/dist and update spec/openapi/app-assets.json
/usr/bin/python3 -I -S scripts/app-build.py
```

For browser inspection with synthetic data, see [scripts/app-harness/README.md](../scripts/app-harness/README.md).

### CSP Rules

Every `/app*` response carries `default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; font-src 'self'; connect-src 'self'`:
- No inline `<script>` or `<style>` tags and no HTML strings with `style=""` (React `style` props via CSSOM are fine).
- No `data:` or `blob:` images (`assetsInlineLimit: 0`); static SVGs live in `public/`, and media artwork comes through `/v1/image/events/{id}` and `/v1/image/discover/{kind}/{tmdb_id}`.
- No external CDNs, external fonts (`@fontsource-variable/inter` is bundled locally), `eval`, or `modulePreload.polyfill`.

### Layout & Adding a Page

- `src/api/` — cookie-authenticated JSON client (`credentials: 'same-origin'`, `202` job polling, `useQuery`, `useNow` 15 s polling), setup client, and TypeScript types aligned with `spec/openapi/kapi.json`.
- `src/shell/`, `src/components/`, `src/styles/` — app shell, period picker (`?period=...&compare=0`), reusable UI primitives, and global CSS (`k-` prefix, `data-theme="light|dark"`).
- `src/pages/` — lazy-loaded routes (`pages/wrapped/` for `/app/wrapped/:year`, `pages/setup/` for `/app/kurulum` and `/app/kurulum/onarim`).
- To add a page: create `src/pages/<Name>.tsx`, register it in `PAGES` in `src/App.tsx` (and `shell/nav.ts` if shown in navigation), import any page CSS from `styles/index.css`, add `*.test.tsx`, and mirror any new API routes in `scripts/app-harness/mock.js` + `mock.schema.test.ts`.

### Read-Only Sessions

`useSession()` reads `/v1/app/session`. When `read_only: true` (desktop passwordless `local` session or a `view`-bound token session), admin panel navigation is marked as requiring a password, and `403 PASSWORD_REQUIRED` responses surface a direct link to `/app/giris`.
