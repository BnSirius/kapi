/* kapi özet uygulaması (app/) görsel kontrol düzeneği: TAMAMEN YAPAY veri, sahte /v1 API.
 * Gerçek kapi/ActivityWatch servisine, kasaya ya da hesaplara hiçbir istek atmaz.
 *
 * Senaryo (?senaryo=): dolu (varsayılan) | bos | yavas | hata | 202 | kismi | oturumsuz | yerel
 *   yerel: masaüstünün parolasız salt okunur oturumu (`kind: "local"`, `read_only: true`); yönetim uçları 403 PASSWORD_REQUIRED.
 *   kurulum: masaüstü ilk açılış sihirbazı (7.4b; `/app/kurulum`): `/v1/app/session` `kind:"setup"`, sihirbaz uçları (`/v1/setup*`) ve kurulum oturumuna açık dar küme
 *     (kaynaklar, medya, ayar, cihaz) mock örneğinde DURUM tutar (kalıcı değil; sayfa yenilenince başa döner). Diğer her uç 403 PASSWORD_REQUIRED (aşama `wizard`) ya da 503 SETUP_REQUIRED.
 *     Ek parametreler: &asama=fresh|resume|wizard (varsayılan fresh), &adim=<adım> (wizard + kurtarma onaylı: örn. sources),
 *     &anahtar=var|yok|zaman|ikinci (anahtar zinciri: çalışır | 409 SETUP_KEYRING_UNAVAILABLE | 504 SETUP_KEYRING_TIMEOUT | ilk deneme 409, ikincisi çalışır),
 *     &ortam=tam|bos (AW/SP kurulu ve çalışıyor | kurulu değil), &oturum=yok (kurulum oturumu yok), &kasa=hata (POST /v1/setup 500), &trakt=reddedildi.
 *     Kurulum yapay parolaları: devam ekranında `yanlis` yazılan parola 401 verir, diğerleri kabul edilir. Bitirince ~1,5 sn sonra `dolu` senaryosuna geçilir (yeni çekirdek).
 * Ö12-1: &rol=server|desktop (varsayılan desktop) → `GET /v1/panel/session` `instance_role`; server'da VDS menüsü ve /app/vds gizlenir.
 * Ö4 (K47): &relay=yok|normal|dolu → VDS sayfasında `GET /v1/sync/status` `relay` (saklanan veri, disk doluluğu; yok: alansız).
 * VDS sayfası (K34, `/app/vds`): GET /v1/vds, GET|PUT /v1/vds/read-mode, DELETE /v1/vds/copy, POST /v1/sync/join|join-confirm|join-finish, PUT /v1/sync/push-target ve
 *   POST /v1/panel/login mock örneğinde DURUM tutar. &vds=local (varsayılan) | pairing (istek oluşturulmuş) | vds (https hedefli) ile başlangıç modu;
 *   &kopya=var (daha önce inmiş yapay kopya: imported_total 42, through 17); &vdsparola=1 ya da senaryo yerel: yazmalar 403 PASSWORD_REQUIRED verir, `POST /v1/panel/login`
 *   ile (parola `yanlis` 401, gerisi geçer) açılır. Yapay `join` parmak izi `yanlis` ise 409 PAIR_FINGERPRINT.
 *   K59 otomatik bağlanma (Ö10): POST /v1/sync/join {connect} (yanıt auto:true; kod `yanlis` → 409 PAIR_UNKNOWN, `ulasilamaz` → 503 VDS_UNAVAILABLE) ve POST /v1/sync/join-step.
 *   &katilim=basari (varsayılan: 3 kez waiting, sonra done) | reddedildi (failed PAIR_REJECTED) | doldu (failed PAIR_EXPIRED) | bilinmiyor (failed PAIR_UNKNOWN)
 *   | ulasilamaz (ilk 2 join-step 503 VDS_UNAVAILABLE, sonra basari akışı). Parmak izleri ve cihaz adı yapaydır.
 * Takip listesi (7.2): GET /v1/discover/follows ve PUT|DELETE /v1/discover/follows/{movie|show}/{id} mock örneğinde durum tutar (kalıcı değil; `yerel` dahil yazılabilir,
 *   sunucudaki gibi). Başlangıçta bir film takipte (takvimde film satırı); bırakılan geçmiş dizisi takvimden düşer.
 * Güncelleme (7.5c): GET /v1/update ve POST /v1/update/check (kabuktaki bildirim şeridi). &guncelleme=yok (varsayılan) | var (v0.2.0) | guvenlik | hata (yeni sürüm var; "Şimdi denetle" `fetch` hatası bırakır) | kapali (denetim 409 UPDATE_DISABLED).
 * Wrapped (/v1/wrapped/{yıl}): içinde bulunulan yıl kısmi (`partial`, `through`), geçmiş yıllar tam; 2024 öncesi boş yıl.
 *   &wrapped=kisitli: görünüm müzik ve kullanımı kapatmış (bölüm null), başarım null. hata → 422, 202 → iş kuyruğu.
 *   Ek uçlar /day-parts, /busiest-days, /genres (K19/K52): &turler=var (varsayılan) | yok (genres available:false, kapsama düşük) | hata (/genres 500).
 * Ek: &gecikme=MS (her yanıta gecikme), &gorsel=0 (görselli türlerin stats sıralama satırlarından ve `/v1/now` slotlarından `image_event` alanını çıkarır: görselsiz durum;
 *     varsayılan açık; /v1/summary eski sözleşmedir ve alanı hiç taşımaz).
 *
 * Katalog (uydurma adlar) `window.__KAPI_MOCK_CATALOG` ile gelir (build.py catalog.js yazar).
 * Klasik betik: uygulama modülünden ÖNCE çalışır; test için `createMock(options, root)` dışa verilir
 * (`root.kapiMock.request(path)` → {status, headers, body}). */
(function (root) {
  'use strict';
  /* Parmak izi: panel harness'ıyla (scripts/panel-harness/mock.js) aynı üretici ve tohumlar; 64 onaltılık hane, arayüzde 8'er karakterlik 8 grup. */
  const hex = (seed) => { let out = ''; for (let i = 0; out.length < 64; i++) out += ((seed * 2654435761 + i * 40503) >>> 0).toString(16).padStart(8, '0'); return out.slice(0, 64); };

  const SCENARIOS = ['dolu', 'bos', 'yavas', 'hata', '202', 'kismi', 'oturumsuz', 'yerel', 'kurulum'];
  /** `yerel` senaryosunda 403 PASSWORD_REQUIRED dönen yönetim uçları (uygulama bunları çağırmaz; test ve harness içindir). */
  const MANAGEMENT = ['/v1/sources', '/v1/tokens', '/v1/views', '/v1/settings', '/v1/export', '/v1/sync', '/v1/account', '/v1/lock', '/v1/panel'];
  /** Yapay verinin başladığı yıl (`/v1/stats/top?period=all` ile aynı): daha önceki Wrapped yılları boştur. */
  const FIRST_YEAR = 2024;
  const DAY = 86400000;
  const TOTAL_KINDS = ['listen', 'watch', 'read', 'game', 'achievement', 'rating', 'work'];
  const COUNT_KEYS = TOTAL_KINDS;
  const SECOND_KEYS = ['listen', 'watch', 'read', 'game', 'app', 'domain', 'work'];
  const RANK_KINDS = ['tracks', 'artists', 'albums', 'movies', 'shows', 'episodes', 'books', 'games', 'achievements', 'apps', 'domains', 'devices', 'tasks', 'projects'];
  const SECTIONS = {
    music: { totals: ['listen'], rankings: ['tracks', 'artists', 'albums'], counts: ['listen'], seconds: ['listen'] },
    watch: { totals: ['watch'], rankings: ['movies', 'shows', 'episodes'], counts: ['watch'], seconds: ['watch'] },
    games: { totals: ['game', 'achievement'], rankings: ['games', 'achievements'], counts: ['game', 'achievement'], seconds: ['game'] },
    books: { totals: ['read'], rankings: ['books'], counts: ['read'], seconds: ['read'] },
    usage: { totals: null, rankings: ['apps', 'domains', 'devices'], counts: [], seconds: ['app', 'domain'] },
    work: { totals: ['work'], rankings: ['tasks', 'projects'], counts: ['work'], seconds: ['work'] },
  };

  // ---- yardımcılar -----------------------------------------------------------------------------
  function hashStr(s) { let h = 2166136261; for (let i = 0; i < s.length; i++) { h ^= s.charCodeAt(i); h = Math.imul(h, 16777619); } return h >>> 0; }
  function rng(seed) { let a = hashStr(String(seed)); return function () { a |= 0; a = (a + 0x6d2b79f5) | 0; let t = Math.imul(a ^ (a >>> 15), 1 | a); t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t; return ((t ^ (t >>> 14)) >>> 0) / 4294967296; }; }
  const pad = (n, w) => String(n).padStart(w || 2, '0');
  const utc = (y, m, d) => new Date(Date.UTC(y, m - 1, d));
  const addDays = (d, n) => new Date(d.getTime() + n * DAY);
  const dayKey = d => pad(d.getUTCFullYear(), 4) + '-' + pad(d.getUTCMonth() + 1) + '-' + pad(d.getUTCDate());
  const isoWd = d => (d.getUTCDay() === 0 ? 7 : d.getUTCDay());
  const tsOf = d => d.toISOString().slice(0, 19) + 'Z';
  function parseDay(k) { const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(k); if (!m) return null; const d = utc(+m[1], +m[2], +m[3]); return d.getUTCMonth() === +m[2] - 1 && d.getUTCDate() === +m[3] ? d : null; }
  function isoWeek(d) { const th = addDays(d, 4 - isoWd(d)); const y = th.getUTCFullYear(); return { year: y, week: Math.floor((th - Date.UTC(y, 0, 1)) / DAY / 7) + 1 }; }
  function weekStart(y, w) { const j4 = utc(y, 1, 4); return addDays(addDays(j4, 1 - isoWd(j4)), (w - 1) * 7); }
  const weeksIn = y => isoWeek(utc(y, 12, 28)).week;
  function keyFor(kind, d) {
    if (kind === 'year') return pad(d.getUTCFullYear(), 4);
    if (kind === 'month') return pad(d.getUTCFullYear(), 4) + '-' + pad(d.getUTCMonth() + 1);
    if (kind === 'week') { const w = isoWeek(d); return pad(w.year, 4) + '-W' + pad(w.week); }
    return dayKey(d);
  }
  function parsePeriod(key) {
    let m; let kind; let start; let end;
    if ((m = /^(\d{4})$/.exec(key))) { kind = 'year'; start = utc(+m[1], 1, 1); end = utc(+m[1] + 1, 1, 1); }
    else if ((m = /^(\d{4})-(\d{2})$/.exec(key))) { if (+m[2] < 1 || +m[2] > 12) return null; kind = 'month'; start = utc(+m[1], +m[2], 1); end = utc(+m[1], +m[2] + 1, 1); }
    else if ((m = /^(\d{4})-W(\d{2})$/.exec(key))) { if (+m[2] < 1 || +m[2] > weeksIn(+m[1])) return null; kind = 'week'; start = weekStart(+m[1], +m[2]); end = addDays(start, 7); }
    else if ((start = parseDay(key))) { kind = 'day'; end = addDays(start, 1); }
    else return null;
    if (start.getTime() < 0 || start.getUTCFullYear() > 9998) return null;
    return { kind, key, start, end };
  }
  function shift(p, n) {
    let a;
    if (p.kind === 'year') a = utc(p.start.getUTCFullYear() + n, 1, 1);
    else if (p.kind === 'month') a = utc(p.start.getUTCFullYear(), p.start.getUTCMonth() + 1 + n, 1);
    else a = addDays(p.start, (p.kind === 'week' ? 7 : 1) * n);
    return parsePeriod(keyFor(p.kind, a));
  }
  const defaultBucket = { year: 'month', month: 'day', week: 'day', day: 'hour' };

  // En büyük kalan yöntemiyle `total`ü ağırlıklara tamsayı olarak böler (toplam korunur).
  function allocate(total, weights) {
    const sum = weights.reduce((a, b) => a + b, 0);
    if (total <= 0 || sum <= 0) return weights.map(() => 0);
    const raw = weights.map(w => (w / sum) * total);
    const out = raw.map(Math.floor);
    let rest = total - out.reduce((a, b) => a + b, 0);
    const order = raw.map((v, i) => [v - Math.floor(v), i]).sort((a, b) => b[0] - a[0] || a[1] - b[1]);
    for (let k = 0; rest > 0; k++, rest--) out[order[k % order.length][1]]++;
    return out;
  }

  // ---- model ----------------------------------------------------------------------------------
  function createMock(options, scope) {
    options = options || {};
    scope = scope || root;
    const catalog = scope.__KAPI_MOCK_CATALOG;
    if (!catalog) throw new Error('[kapi-app-mock] katalog yok (catalog.js)');
    let scenario = SCENARIOS.indexOf(options.senaryo) >= 0 ? options.senaryo : 'dolu';
    const empty = scenario === 'bos';
    const withImages = !(options.gorsel === '0' || options.gorsel === 0);
    const wrappedView = options.wrapped === 'kisitli' ? 'kisitli' : 'tam';
    const delay = options.gecikme !== undefined && options.gecikme !== '' ? Math.max(0, Math.min(10000, Number(options.gecikme) || 0)) : scenario === 'yavas' ? 1800 : 0;
    const nowMs = Date.now();
    const nd = new Date(nowMs);
    const todayStr = dayKey(utc(nd.getFullYear(), nd.getMonth() + 1, nd.getDate()));
    const warn = function () { if (typeof console !== 'undefined') console.warn.apply(console, ['[kapi-app-mock]'].concat([].slice.call(arguments))); };

    const dayCache = new Map();
    const HOURS = {
      listen: [0.2, 0.1, 0.05, 0.05, 0.05, 0.1, 0.4, 0.9, 1.2, 1, 0.9, 0.8, 0.8, 0.9, 1, 1, 1.1, 1.3, 1.5, 1.7, 1.8, 1.5, 1, 0.5],
      watch: [0.8, 0.3, 0.05, 0, 0, 0, 0, 0, 0, 0.05, 0.1, 0.1, 0.2, 0.2, 0.2, 0.3, 0.4, 0.6, 1, 1.8, 2.4, 2.6, 2, 1.4],
      game: [1, 0.5, 0.1, 0, 0, 0, 0, 0, 0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.8, 1, 1.2, 1.4, 1.8, 2.4, 2.8, 2.4, 1.6],
      app: [0.1, 0.05, 0, 0, 0, 0, 0.1, 0.4, 1, 1.6, 1.8, 1.6, 1, 1.5, 1.8, 1.7, 1.5, 1, 0.6, 0.6, 0.8, 0.7, 0.4, 0.2],
    };
    function zeroDay() {
      return { counts: { listen: 0, watch: 0, read: 0, game: 0, achievement: 0, rating: 0, work: 0 }, seconds: { listen: 0, watch: 0, read: null, game: 0, app: 0, domain: 0, work: 0 } };
    }
    function dayData(ds) {
      if (dayCache.has(ds)) return dayCache.get(ds);
      let out = zeroDay();
      if (!empty && ds <= todayStr) {
        const d = parseDay(ds); const r = rng('day|' + ds); const wd = isoWd(d); const weekend = wd >= 6;
        const mood = 0.75 + 0.35 * Math.sin(Math.floor(d.getTime() / DAY) / 9);
        const listen = Math.round((weekend ? 28 : 52) * (0.35 + 1.3 * r()) * mood);
        const watch = r() < (weekend ? 0.75 : 0.45) ? 1 + Math.floor(r() * (weekend ? 3 : 2)) : 0;
        const game = r() < (weekend ? 0.7 : 0.35) ? 1 + Math.floor(r() * 2) : 0;
        const read = r() < 0.11 ? 1 : 0;
        const work = weekend ? (r() < 0.15 ? 1 : 0) : 2 + Math.floor(r() * 5);
        out = {
          counts: { listen, watch, read, game, achievement: game && r() < 0.5 ? 1 + Math.floor(r() * 2) : 0, rating: r() < 0.08 ? 1 : 0, work },
          seconds: {
            listen: listen * (190 + Math.floor(r() * 50)), watch: watch ? Math.round(watch * (2500 + r() * 4000)) : 0, read: null,
            game: game ? Math.round(game * (1500 + r() * 8000)) : 0,
            app: Math.round((weekend ? 9000 : 22000) * (0.5 + r()) * mood), domain: 0,
            work: work ? Math.round(work * (1400 + r() * 2600) * 10) / 10 : 0,
          },
        };
        out.seconds.domain = Math.round(out.seconds.app * (0.35 + 0.3 * r()));
      }
      dayCache.set(ds, out);
      return out;
    }
    function daysOf(start, end) { const a = []; for (let t = start.getTime(); t < end.getTime(); t += DAY) a.push(dayKey(new Date(t))); return a; }

    // Gün verisini saatlere böler (toplamlar korunur; work/read 0. saate yazılır).
    function hourRows(ds) {
      const d = dayData(ds); const r = rng('hours|' + ds); const wknd = isoWd(parseDay(ds)) >= 6;
      const noisy = base => base.map(w => w * (0.6 + 0.8 * r()) * (wknd && base === HOURS.app ? 0.8 : 1));
      const lc = allocate(d.counts.listen, noisy(HOURS.listen));
      const wc = allocate(d.counts.watch, noisy(HOURS.watch));
      const gc = allocate(d.counts.game, noisy(HOURS.game));
      const ls = allocate(d.seconds.listen, lc.map(x => x + 0.001)); const ws = allocate(d.seconds.watch, wc.map(x => x + 0.001));
      const gs = allocate(d.seconds.game, gc.map(x => x + 0.001));
      const as = allocate(d.seconds.app, noisy(HOURS.app)); const dm = allocate(d.seconds.domain, noisy(HOURS.app));
      const rows = [];
      for (let h = 0; h < 24; h++) {
        rows.push({
          key: ds + 'T' + pad(h), date: ds, start: tsOf(new Date(parseDay(ds).getTime() + h * 3600000)), end: tsOf(new Date(parseDay(ds).getTime() + (h + 1) * 3600000)),
          counts: { listen: lc[h], watch: wc[h], read: h === 0 ? d.counts.read : 0, game: gc[h], achievement: h === 0 ? d.counts.achievement : 0, rating: h === 0 ? d.counts.rating : 0, work: h === 0 ? d.counts.work : 0 },
          seconds: { listen: ls[h], watch: ws[h], read: null, game: gs[h], app: as[h], domain: dm[h], work: h === 0 ? d.seconds.work : 0 },
        });
      }
      return rows;
    }
    function sumRows(parts) {
      const counts = {}; const seconds = {};
      COUNT_KEYS.forEach(k => { counts[k] = parts.reduce((a, p) => a + p.counts[k], 0); });
      SECOND_KEYS.forEach(k => { seconds[k] = k === 'read' ? null : Math.round(parts.reduce((a, p) => a + (p.seconds[k] || 0), 0) * 10) / 10; });
      return { counts, seconds };
    }
    function seriesRows(start, end, bucket) {
      const rows = [];
      if (bucket === 'hour') { daysOf(start, end).forEach(ds => hourRows(ds).forEach(r => rows.push(r))); return rows; }
      if (bucket === 'day') {
        daysOf(start, end).forEach(ds => { const d = dayData(ds); const s = parseDay(ds); rows.push({ key: ds, date: ds, start: tsOf(s), end: tsOf(addDays(s, 1)), counts: Object.assign({}, d.counts), seconds: Object.assign({}, d.seconds) }); });
        return rows;
      }
      for (let s = start; s < end;) {
        let e; let key;
        if (bucket === 'week') { e = addDays(s, 7); key = keyFor('week', s); } else { e = utc(s.getUTCFullYear(), s.getUTCMonth() + 2, 1); key = keyFor('month', s); }
        const t = sumRows(daysOf(s, e).map(dayData));
        rows.push({ key, date: dayKey(s), start: tsOf(s), end: tsOf(e), counts: t.counts, seconds: t.seconds });
        s = e;
      }
      return rows;
    }

    function totalsOf(days, kinds) {
      const t = sumRows(days.map(dayData)); const out = {};
      (kinds || TOTAL_KINDS).forEach(k => {
        const timed = k === 'listen' || k === 'watch' || k === 'game' || k === 'work';
        out[k] = { count: t.counts[k], duration_s: timed ? t.seconds[k] : null, duration_known_count: timed ? t.counts[k] : 0, estimated_count: k === 'game' ? Math.round(t.counts[k] * 0.25) : 0 };
      });
      // izleme kırılımı: sıralamalarla aynı oran (%35 film, kalanı bölüm; `other` 0). movies+episodes+other == watch.
      if (out.watch) {
        const w = out.watch; const mc = Math.round(w.count * 0.35); const ec = w.count - mc;
        const ms = w.count ? Math.round(w.duration_s * (mc * 6000) / (mc * 6000 + ec * 2700 || 1)) : 0;
        const sub = (count, sec) => ({ count, duration_s: sec, duration_known_count: count, estimated_count: 0 });
        w.movies = Object.assign(sub(mc, ms), { distinct_count: mc ? Math.max(1, Math.round(mc * 0.85)) : 0 });
        w.episodes = sub(ec, w.duration_s - ms); w.other = sub(0, 0);
        w.shows_count = ec ? Math.min(catalog.shows.length, Math.max(1, Math.ceil(ec / 6))) : 0;
      }
      return { totals: out, sums: t };
    }

    // ---- sıralamalar ----------------------------------------------------------------------------
    function shares(n, seed) { const r = rng(seed); return Array.from({ length: n }, (_, i) => (1 / Math.pow(i + 1, 0.85)) * (0.45 + r() * 1.1)); }
    function permuted(n, seed) { const r = rng('perm|' + seed); const idx = Array.from({ length: n }, (_, i) => i); for (let i = n - 1; i > 0; i--) { const j = Math.floor(r() * (i + 1)); [idx[i], idx[j]] = [idx[j], idx[i]]; } return idx; }
    function weightsFor(n, seed) { const base = shares(n, 'w|' + seed); const p = permuted(n, seed); const out = new Array(n); p.forEach((slot, i) => { out[slot] = base[i]; }); return out; }
    // 4. parametre: tasks/projects/devices `id`si ya da imgId(...) ile görsel türlerin `image_event`i
    function row(name, count, seconds, id) { const o = { name, count, seconds, estimated_count: 0 }; if (id && typeof id === 'object') { if (id.image_event !== undefined) o.image_event = id.image_event; if (id.tmdb_id) o.tmdb_id = id.tmdb_id; } else if (id !== undefined && id !== null) o.id = id; return o; }
    let imgOn = withImages;
    const imgId = id => (imgOn ? { image_event: id } : undefined);
    // stats `movies`/`shows` satırlarının `tmdb_id`si (/v1/summary taşımaz; görselsiz modda da vardır). Dizi: 7000+n (Keşif takipleriyle aynı), film: 8000+n; her 5. filmin kimliği bilinmez.
    let tmdbOn = true;
    const tmdbOf = (kind, id) => { const n = Number(id.slice(1)); return tmdbOn && (kind === 'show' || n % 5 !== 0) ? (kind === 'show' ? 7000 : 8000) + n : undefined; };
    const idsOf = (kind, id) => { const t = tmdbOf(kind, id); const img = imgId(id); return img || t ? Object.assign({}, img, t ? { tmdb_id: t } : {}) : undefined; };
    const byCount = (a, b) => b.count - a.count || a.name.localeCompare(b.name, 'tr');
    const bySeconds = (a, b) => (b.seconds || 0) - (a.seconds || 0) || a.name.localeCompare(b.name, 'tr');

    function rankings(days, seedKey, limit, kinds, legacy) {
      imgOn = withImages && !legacy; // /v1/summary eski sözleşme: image_event yok
      tmdbOn = !legacy; // ... ve tmdb_id yok
      const { sums } = totalsOf(days);
      const out = {}; const c = catalog; const want = kinds || RANK_KINDS;
      const seed = seedKey;
      // müzik
      const tw = weightsFor(c.music.length, 'tracks|' + seed); const tc = allocate(sums.counts.listen, tw);
      const tracks = []; const artists = {}; const albums = {};
      c.music.forEach((m, i) => {
        if (!tc[i]) return;
        const sec = tc[i] * m.dur;
        tracks.push(row(m.track + ' · ' + m.artist, tc[i], sec, imgId(m.id)));
        const a = artists[m.artist] || (artists[m.artist] = row(m.artist, 0, 0, imgId(m.id))); a.count += tc[i]; a.seconds += sec;
        const k = m.album + ' · ' + m.artist; const al = albums[k] || (albums[k] = row(k, 0, 0, imgId(m.id))); al.count += tc[i]; al.seconds += sec;
      });
      out.tracks = tracks.sort(byCount); out.artists = Object.values(artists).sort(byCount); out.albums = Object.values(albums).sort(byCount);
      // izleme: %35 film, %65 bölüm
      const movieTotal = Math.round(sums.counts.watch * 0.35);
      const mc = allocate(movieTotal, weightsFor(c.movies.length, 'movies|' + seed));
      const eps = []; c.shows.forEach(s => s.episodes.forEach((e, n) => eps.push({ show: s, name: s.name + ' · S01E' + pad(n + 1) + ' · ' + e })));
      const ec = allocate(sums.counts.watch - movieTotal, weightsFor(eps.length, 'eps|' + seed));
      out.movies = c.movies.map((m, i) => (mc[i] ? row(m.title, mc[i], mc[i] * m.dur, idsOf('movie', m.id)) : null)).filter(Boolean).sort(byCount);
      out.episodes = eps.map((e, i) => (ec[i] ? row(e.name, ec[i], ec[i] * 2700, imgId(e.show.id)) : null)).filter(Boolean).sort(byCount);
      const showAgg = {}; eps.forEach((e, i) => { if (!ec[i]) return; const a = showAgg[e.show.name] || (showAgg[e.show.name] = row(e.show.name, 0, 0, idsOf('show', e.show.id))); a.count += ec[i]; a.seconds += ec[i] * 2700; });
      out.shows = Object.values(showAgg).sort(byCount);
      // izleme saniyesini dönem toplamına oturt (film+bölüm ham süresi ölçek tabanı)
      const wSec = sums.seconds.watch;
      const rawBase = out.movies.reduce((a, x) => a + x.seconds, 0) + out.episodes.reduce((a, x) => a + x.seconds, 0);
      [out.movies, out.episodes, out.shows].forEach(list => list.forEach(r => { r.seconds = rawBase ? Math.round(wSec * (r.seconds / rawBase)) : 0; }));
      // oyunlar
      const gw = weightsFor(c.games.length, 'games|' + seed); const gcnt = allocate(sums.counts.game, gw); const gsec = allocate(sums.seconds.game, gw);
      out.games = c.games.map((g, i) => (gcnt[i] ? Object.assign(row(g.name, gcnt[i], gsec[i], imgId(g.id)), { estimated_count: Math.round(gcnt[i] * 0.25) }) : null)).filter(Boolean).sort(bySeconds);
      const ac = allocate(sums.counts.achievement, gw);
      out.achievements = c.games.map((g, i) => (ac[i] ? row(g.name, ac[i], null, imgId(g.id)) : null)).filter(Boolean).sort(byCount);
      // kitaplar
      const order = permuted(c.books.length, 'books|' + seed);
      out.books = order.slice(0, Math.min(sums.counts.read, c.books.length)).map(i => row(c.books[i].title + ' · ' + c.books[i].author, 1, null, imgId(c.books[i].id))).sort(byCount);
      // kullanım
      const aw = weightsFor(c.apps.length, 'apps|' + seed); const as = allocate(sums.seconds.app, aw);
      out.apps = c.apps.map((n, i) => (as[i] ? row(n, Math.max(1, Math.round(as[i] / 2800)), as[i]) : null)).filter(Boolean).sort(bySeconds);
      const dw = weightsFor(c.domains.length, 'domains|' + seed); const ds = allocate(sums.seconds.domain, dw);
      out.domains = c.domains.map((n, i) => (ds[i] ? row(n, Math.max(1, Math.round(ds[i] / 2400)), ds[i]) : null)).filter(Boolean).sort(bySeconds);
      const vw = weightsFor(c.devices.length, 'devices|' + seed); const vs = allocate(sums.seconds.app, vw);
      out.devices = c.devices.map((d, i) => (vs[i] ? row(d.name, Math.max(1, Math.round(vs[i] / 2800)), vs[i], d.id) : null)).filter(Boolean).sort(bySeconds);
      // çalışma
      const kw = weightsFor(c.tasks.length, 'tasks|' + seed); const kc = allocate(sums.counts.work, kw);
      const kfrac = allocate(Math.round(sums.seconds.work), kw);
      out.tasks = c.tasks.map((t, i) => (kc[i] ? row(t.name, kc[i], kfrac[i] + 0.5, t.id) : null)).filter(Boolean).sort(bySeconds);
      const pAgg = {}; c.tasks.forEach((t, i) => { if (!kc[i]) return; const p = c.projects.find(x => x.id === t.project); const a = pAgg[p.id] || (pAgg[p.id] = row(p.name, 0, 0, p.id)); a.count += kc[i]; a.seconds += kfrac[i] + 0.5; });
      out.projects = Object.values(pAgg).sort(bySeconds);
      const res = {};
      want.forEach(k => { res[k] = (out[k] || []).slice(0, limit); });
      return res;
    }

    // ---- dönem yanıtları -----------------------------------------------------------------------
    function periodObj(p, bucket) { return { bucket: bucket === undefined ? defaultBucket[p.kind] : bucket, end: tsOf(p.end), key: p.key, kind: p.kind, start: tsOf(p.start), timezone: 'UTC' }; }
    function rangeObj(start, end, bucket) { return { bucket: bucket || null, end: tsOf(end), key: null, kind: 'range', start: tsOf(start), timezone: 'UTC' }; }
    function usageOf(days) { const s = sumRows(days.map(dayData)).seconds; return { app: Math.round(s.app), domain: Math.round(s.domain) }; }

    function comparison(p, compare, kinds, usage) {
      if (!compare) return null;
      const prev = shift(p, -1); if (!prev) return null;
      // Süren dönem önceki dönemin aynı uzunluktaki başıyla karşılaştırılır (sunucu: `Period::previous_at`):
      // başlamış gün sayısı kadar (gün döneminde başlamış saat kadar), önceki dönemin sonunu aşmadan.
      let partial = false;
      if (p.start.getTime() <= nowMs && nowMs < p.end.getTime()) {
        const unit = p.kind === 'day' ? 3600000 : DAY;
        const head = new Date(prev.start.getTime() + (Math.floor((nowMs - p.start.getTime()) / unit) + 1) * unit);
        if (head < prev.end) { prev.end = head; partial = true; }
      }
      const days = daysOf(prev.start, prev.end); const c = { partial, period: periodObj(prev) };
      if (kinds) c.totals = totalsOf(days, kinds).totals;
      if (usage) c.usage = usageOf(days);
      return c;
    }

    function statsSummary(p, q) {
      const days = daysOf(p.start, p.end); const limit = q.limit;
      const rk = rankings(days, p.key, limit, RANK_KINDS);
      return { comparison: comparison(p, q.compare, TOTAL_KINDS, true), period: periodObj(p), rankings: rk, series: seriesRows(p.start, p.end, defaultBucket[p.kind]), totals: totalsOf(days).totals, usage: usageOf(days) };
    }
    function statsDetail(section, p, q) {
      const sec = SECTIONS[section]; const days = daysOf(p.start, p.end);
      const rows = seriesRows(p.start, p.end, defaultBucket[p.kind]).map(r => {
        const counts = {}; sec.counts.forEach(k => { counts[k] = r.counts[k]; }); const seconds = {}; sec.seconds.forEach(k => { seconds[k] = r.seconds[k]; });
        return { counts, date: r.date, end: r.end, key: r.key, seconds, start: r.start };
      });
      const out = { comparison: comparison(p, q.compare, sec.totals, !sec.totals), period: periodObj(p), rankings: rankings(days, p.key, q.limit, sec.rankings), section, series: rows };
      if (sec.totals) out.totals = totalsOf(days, sec.totals).totals; else out.usage = usageOf(days);
      return out;
    }
    function statsTop(q) {
      let start; let end; let per; let seed;
      if (q.period === 'all') { start = utc(2024, 1, 1); end = addDays(parseDay(todayStr), 1); per = rangeObj(utc(1970, 1, 1), utc(9999, 1, 1)); seed = 'all'; }
      else if (q.period) { const p = parsePeriod(q.period); start = p.start; end = p.end; seed = p.key; per = periodObj(p, null); }
      else { start = parseDay(q.start); end = parseDay(q.end); per = rangeObj(start, end); seed = q.start + '..' + q.end; }
      const days = daysOf(start, end); const items = rankings(days, seed, q.limit, [q.kind])[q.kind];
      const t = totalsOf(days).totals;
      const secKinds = { games: 'game', apps: 'app', domains: 'domain', devices: 'app', tasks: 'work', projects: 'work' };
      const cntKinds = { tracks: 'listen', artists: 'listen', albums: 'listen', movies: 'watch', shows: 'watch', episodes: 'watch', books: 'read', achievements: 'achievement' };
      let total;
      if (cntKinds[q.kind]) total = { unit: 'count', value: t[cntKinds[q.kind]].count };
      else { const u = usageOf(days); const k = secKinds[q.kind]; total = { unit: 'seconds', value: k === 'game' ? t.game.duration_s : k === 'work' ? t.work.duration_s : u[k] }; }
      return { items, kind: q.kind, limit: q.limit, period: per, total };
    }
    function statsSeries(q) {
      let p; let start; let end; let per;
      if (q.period) { p = parsePeriod(q.period); start = p.start; end = p.end; }
      else { start = parseDay(q.start); end = parseDay(q.end); }
      const bucket = q.bucket || (p ? defaultBucket[p.kind] : 'day');
      per = p ? periodObj(p, bucket) : rangeObj(start, end, bucket);
      return { period: per, series: seriesRows(start, end, bucket) };
    }
    function summaryOld(q) {
      const y = q.year; const m = q.month; const start = m ? utc(y, m, 1) : utc(y, 1, 1); const end = m ? utc(y, m + 1, 1) : utc(y + 1, 1, 1);
      const days = daysOf(start, end); const rk = rankings(days, 'old|' + y + '|' + (m || 0), q.limit, ['albums', 'apps', 'artists', 'books', 'domains', 'games', 'movies', 'projects', 'shows', 'tasks', 'tracks'], true);
      const prevStart = m ? utc(y, m - 1, 1) : utc(y - 1, 1, 1); const prevEnd = start; const pd = daysOf(prevStart, prevEnd);
      const per = (s, e) => ({ end: tsOf(e), month: m || null, start: tsOf(s), timezone: 'UTC', year: s.getUTCFullYear() });
      const rows = seriesRows(start, end, m ? 'day' : 'month').map(r => ({ counts: r.counts, date: r.date, seconds: r.seconds }));
      return { comparison: { period: per(prevStart, prevEnd), totals: totalsOf(pd).totals, usage: usageOf(pd) }, period: per(start, end), rankings: rk, series: rows, totals: totalsOf(days).totals, usage: usageOf(days) };
    }

    // ---- Wrapped (docs/WRAPPED.md) ------------------------------------------------------------
    function wrapped(year) {
      const start = utc(year, 1, 1); const end = utc(year + 1, 1, 1);
      const days = year < FIRST_YEAR ? [] : daysOf(start, end);
      const dd = days.map(dayData);
      const rk = rankings(days, 'wrapped|' + year, 50, ['tracks', 'artists', 'albums', 'shows', 'movies', 'books', 'games', 'apps']);
      const all = rankings(days, 'wrapped|' + year, 1000, ['artists']);
      const tt = totalsOf(days).totals;
      const five = list => list.slice(0, 5);
      // Scrobble'lar süre vermez: müzik süresi uydurulmaz (null).
      const noSeconds = list => list.map(r => Object.assign({}, r, { seconds: null }));
      const listenTotal = { count: tt.listen.count, duration_s: null, duration_known_count: 0, estimated_count: 0 };
      let busiestDay = null; let streak = null; let run = null; const months = {};
      days.forEach((ds, i) => {
        const c = dd[i].counts.listen;
        if (c > 0) {
          if (!busiestDay || c > busiestDay.count) busiestDay = { date: ds, count: c };
          months[ds.slice(0, 7)] = (months[ds.slice(0, 7)] || 0) + c;
          run = run ? { days: run.days + 1, start: run.start, end: ds } : { days: 1, start: ds, end: ds };
          if (!streak || run.days > streak.days) streak = Object.assign({}, run);
        } else run = null;
      });
      let busiestMonth = null;
      Object.keys(months).sort().forEach(m => { if (!busiestMonth || months[m] > busiestMonth.count) busiestMonth = { month: m, count: months[m] }; });
      const distinct = all.artists.length;
      const music = {
        total: listenTotal, distinct_artists: distinct, new_artists: year === FIRST_YEAR ? distinct : Math.round(distinct * 0.18),
        top_tracks: noSeconds(five(rk.tracks)), top_artists: noSeconds(five(rk.artists)), top_albums: noSeconds(five(rk.albums)),
        busiest_month: busiestMonth, busiest_day: busiestDay, longest_streak: streak,
      };
      const watch = { total: tt.watch, top_shows: five(rk.shows), top_movies: five(rk.movies) };
      const books = { total: tt.read, truncated: false, books: rk.books.slice(0, 50) };
      const games = { total: tt.game, achievements: wrappedView === 'kisitli' ? null : tt.achievement, top_games: five(rk.games) };
      const usage = { app_seconds: Math.round(usageOf(days).app), top_apps: five(rk.apps).map(r => ({ name: r.name, count: r.count, seconds: r.seconds, estimated_count: 0 })) };
      const current = year === new Date(nowMs).getFullYear();
      return {
        year, period: { bucket: 'day', end: tsOf(end), key: pad(year, 4), kind: 'year', start: tsOf(start), timezone: 'UTC' },
        partial: current, through: current ? tsOf(new Date(Math.floor(nowMs / 60000) * 60000)) : null,
        music: wrappedView === 'kisitli' ? null : music, watch, books, games, usage: wrappedView === 'kisitli' ? null : usage,
      };
    }

    // Wrapped ek uçları (K19/K52): day-parts, busiest-days, genres. `&turler=yok` türleri `available:false` yapar, `&turler=hata` /genres'e 500 verir.
    const PARTS = [['night', 0, 6], ['morning', 6, 12], ['afternoon', 12, 18], ['evening', 18, 24]];
    const genreMode = ['var', 'yok', 'hata'].indexOf(options.turler) >= 0 ? options.turler : 'var';
    function wrappedHead(year) {
      const w = wrapped(year);
      return { year: w.year, period: w.period, partial: w.partial, through: w.through };
    }
    function wrappedDayParts(year) {
      const days = year < FIRST_YEAR ? [] : daysOf(utc(year, 1, 1), utc(year + 1, 1, 1));
      const acc = { listen: [0, 0, 0, 0], watch: [0, 0, 0, 0], game: [0, 0, 0, 0], app: [0, 0, 0, 0] };
      days.forEach(ds => {
        if (ds > todayStr) return;
        hourRows(ds).forEach((r, h) => {
          const i = Math.floor(h / 6);
          acc.listen[i] += r.counts.listen; acc.watch[i] += r.counts.watch; acc.game[i] += r.counts.game; acc.app[i] += Math.round(r.seconds.app);
        });
      });
      const counts = k => ({ total: acc[k].reduce((a, b) => a + b, 0), parts: PARTS.map((d, i) => ({ part: d[0], count: acc[k][i] })) });
      const secs = { total: acc.app.reduce((a, b) => a + b, 0), parts: PARTS.map((d, i) => ({ part: d[0], seconds: acc.app[i] })) };
      return Object.assign(wrappedHead(year), {
        day_parts: PARTS.map(d => ({ part: d[0], start_hour: d[1], end_hour: d[2] })),
        music: wrappedView === 'kisitli' ? null : counts('listen'), watch: counts('watch'), games: counts('game'), usage: wrappedView === 'kisitli' ? null : secs,
      });
    }
    function wrappedBusiest(year, kind) {
      const days = year < FIRST_YEAR ? [] : daysOf(utc(year, 1, 1), utc(year + 1, 1, 1));
      const top = f => days.filter(ds => ds <= todayStr).map(ds => ({ date: ds, v: f(dayData(ds)) })).filter(x => x.v > 0)
        .sort((a, b) => b.v - a.v || (a.date < b.date ? -1 : 1)).slice(0, 5);
      const cnt = c => ({ days: top(d => d.counts[c]).map(x => ({ date: x.date, count: x.v })) });
      return Object.assign(wrappedHead(year), {
        music: wrappedView === 'kisitli' ? null : cnt('listen'), watch: cnt('watch'), games: cnt('game'),
        usage: wrappedView === 'kisitli' ? null : { days: top(d => d.seconds.app).map(x => ({ date: x.date, seconds: Math.round(x.v) })) },
      });
    }
    function wrappedGenres(year) {
      const tt = year < FIRST_YEAR ? { listen: { count: 0 }, watch: { count: 0 } } : totalsOf(daysOf(utc(year, 1, 1), utc(year + 1, 1, 1))).totals;
      const section = (events, coverage, names) => {
        const withG = Math.round(events * coverage);
        const available = genreMode === 'var' && withG >= 5 && events > 0 && withG / events >= 0.1;
        return {
          events, events_with_genres: genreMode === 'var' ? withG : 0, coverage: events > 0 ? (genreMode === 'var' ? Math.round(withG / events * 1000) / 1000 : 0) : null, available,
          top_genres: available ? names.map((n, i) => ({ name: n[0], count: Math.round(withG * n[1]), share: n[1] })) : [],
        };
      };
      const music = section(tt.listen.count, 0.62, [['Rock', 0.41], ['Electronic', 0.33], ['Indie', 0.24], ['Jazz', 0.12], ['Hip hop', 0.07]]);
      const watch = section(tt.watch.count, 0.48, [['Drama', 0.52], ['Comedy', 0.31], ['Sci-Fi', 0.22], ['Thriller', 0.15]]);
      return Object.assign(wrappedHead(year), {
        available: music.available || watch.available,
        music: wrappedView === 'kisitli' ? null : music, watch,
      });
    }

    // ---- şimdi / keşif -------------------------------------------------------------------------
    function now() {
      const t = nowMs;
      if (empty || scenario === 'oturumsuz') return { app: null, game: null, listening: null, updated_at: tsOf(new Date(t)), watching: null };
      const slot = Math.floor(t / 240000); const m = catalog.music[slot % catalog.music.length]; const since = new Date(slot * 240000 + 20000);
      const app = { name: catalog.apps[Math.floor(t / 600000) % catalog.apps.length], since: tsOf(new Date(Math.floor(t / 600000) * 600000)) };
      if (scenario === 'kismi') return { app, game: null, listening: null, updated_at: tsOf(new Date(t)), watching: null };
      const show = catalog.shows[1]; const st = new Date(t - 22 * 60000);
      const img = id => (withImages ? { image_event: id } : {});
      return {
        app, game: Object.assign({ name: catalog.games[0].name, since: tsOf(new Date(t - 95 * 60000)) }, img(catalog.games[0].id)),
        listening: Object.assign({ album: m.album, artist: m.artist, since: tsOf(since), title: m.track }, img(m.id)),
        updated_at: tsOf(new Date(t)),
        watching: Object.assign({ episode: show.episodes[1], episode_number: 2, expires_at: tsOf(new Date(t + 24 * 60000)), season: 1, show: show.name, since: tsOf(st), started_at: tsOf(st), title: show.name + ' · S01E02', type: 'episode' }, img(show.id)),
      };
    }
    // Güncelleme durumu (7.5c; &guncelleme=yok (varsayılan) | var | guvenlik | hata | kapali): yapay sürümler, ağ yok.
    const updateMode = ['yok', 'var', 'guvenlik', 'hata', 'kapali'].indexOf(options.guncelleme) >= 0 ? options.guncelleme : 'yok';
    let updateChecks = 0; let lastCheckAt = 0; let updateCheckedAt = updateMode === 'yok' || updateMode === 'kapali' ? null : 1796000000;
    const updateBody = () => {
      const newer = updateMode === 'var' || updateMode === 'guvenlik' || updateMode === 'hata';
      return {
        checked_at: updateCheckedAt, current: '0.1.0', enabled: updateMode !== 'kapali', error: updateMode === 'hata' && updateChecks > 0 ? 'fetch' : null,
        hint: { apply_supported: false, command: newer ? 'yay -Syu kapi-bin' : null }, latest: newer ? '0.2.0' : null,
        notes_url: newer ? 'https://github.com/BnSirius/kapi/releases/tag/v0.2.0' : null, package: 'aur', released: newer ? '2026-12-01' : null,
        security: updateMode === 'guvenlik', update_available: newer,
      };
    };
    const posterRef = id => '/' + String(id).replace(/\W/g, '') + '.jpg';
    // Takip listesi (7.2): kalıcı değil, mock örneğiyle yaşar. `muted`: takibi bırakılan diziler (geçmişten gelse de takvime dönmez).
    const follows = new Map(); const muted = new Set(); let followSeq = 0;
    const followKey = (kind, id) => kind + ':' + id;
    const nameOf = (kind, id) => {
      const s = kind === 'show' ? catalog.shows.find(x => 7000 + Number(x.id.slice(1)) === id) : null;
      if (s) return s.name;
      const r = catalog.recommendations.find(x => x.tmdb_id === id && x.kind === kind);
      return r ? r.title : null;
    };
    const follow = (kind, id) => follows.set(followKey(kind, id), { kind, tmdb_id: id, name: nameOf(kind, id), seq: followSeq++ });
    if (!empty) { const first = catalog.recommendations.find(r => r.kind === 'movie'); if (first) follow('movie', first.tmdb_id); }
    const showRef = s => { const id = 7000 + Number(s.id.slice(1)); return { followed: follows.has(followKey('show', id)), image_event: withImages ? s.id : null, name: s.name, poster_path: withImages ? posterRef(s.id) : null, tmdb_id: id }; };
    function discoverContinue(limit) {
      if (empty) return { enriched: true, items: [] };
      const items = catalog.shows.slice(0, limit).map((s, i) => ({
        last_watched: { episode: 1 + (i % 3), season: 1, watched_at: tsOf(new Date(nowMs - (i + 1) * 2 * DAY)) },
        next: i === 3 ? { air_date: dayKey(addDays(parseDay(todayStr), 3)), episode: 1, season: 2 } : { air_date: null, episode: 2 + (i % 3), season: 1 },
        show: showRef(s), state: i === 3 ? 'upcoming' : 'ready',
      }));
      return { enriched: true, items };
    }
    function discoverCalendar(days) {
      const from = parseDay(todayStr); const to = addDays(from, days);
      const episodes = empty ? [] : catalog.shows.map((s, i) => ({ air_date: dayKey(addDays(from, 1 + i * 3)), episode: 3 + i, episode_name: i % 2 ? null : s.episodes[0], kind: 'episode', season: 1 + (i % 2), show: showRef(s) }))
        .filter(x => !muted.has(followKey('show', x.show.tmdb_id)));
      // Takip edilen filmlerin vizyon günü: bugünden 5 gün sonra başlayıp 4 günde bir.
      const movies = Array.from(follows.values()).filter(f => f.kind === 'movie').sort((a, b) => a.seq - b.seq).map((f, i) => ({
        air_date: dayKey(addDays(from, 5 + i * 4)), kind: 'movie',
        movie: { followed: true, image_event: null, name: f.name || 'TMDB #' + f.tmdb_id, poster_path: withImages ? '/mv' + pad(f.tmdb_id % 100) + '.jpg' : null, tmdb_id: f.tmdb_id },
      }));
      const items = episodes.concat(movies).filter(x => x.air_date < dayKey(to)).sort((a, b) => (a.air_date < b.air_date ? -1 : a.air_date > b.air_date ? 1 : 0));
      return { from: dayKey(from), items, partial: false, to: dayKey(to) };
    }
    function followList() {
      const items = Array.from(follows.values()).sort((a, b) => b.seq - a.seq).map(f => {
        const s = f.kind === 'show' ? catalog.shows.find(x => 7000 + Number(x.id.slice(1)) === f.tmdb_id) : null;
        return { added_at: tsOf(new Date(nowMs - 3600000 + f.seq * 1000)), image_event: s && withImages ? s.id : null, kind: f.kind, name: f.name, poster_path: withImages ? posterRef(f.kind + f.tmdb_id) : null, tmdb_id: f.tmdb_id };
      });
      return { enriched: true, items };
    }
    function titleList(limit, kind, id) {
      if (empty) return { results: [], seed: null };
      const results = catalog.recommendations.slice(0, limit).map((r, i) => ({ genres: r.genres.slice(0, 3), kind: r.kind, overview: r.overview.slice(0, 240), poster_path: i === 5 || !withImages ? null : '/rec' + pad(i + 1) + '.jpg', title: r.title, tmdb_id: r.tmdb_id, year: r.year, followed: follows.has(followKey(r.kind, r.tmdb_id)) }));
      const seed = id ? { kind: kind, title: kind === 'show' ? catalog.shows[0].name : catalog.movies[0].title, tmdb_id: id } : { kind: 'show', title: catalog.shows[1].name, tmdb_id: 7002 };
      return { results, seed };
    }

    function mediaEventDetail(eventId, scope) {
      const m = catalog.movies.find(x => x.id === eventId);
      if (m) {
        const n = Number(m.id.slice(1));
        const tmdbId = n % 5 !== 0 ? 8000 + n : null;
        return {
          event_id: eventId,
          media_type: 'movie',
          title: m.title,
          subtitle: String(m.year),
          image_event: m.id,
          tmdb_id: tmdbId,
          metadata: {
            provider: 'tmdb',
            overview: m.title + ' için yapay özet: kıyı kasabasında kesişen hikâyeleri ve sessiz bir gizemi takip eder.',
            show_overview: null,
            tagline: 'Her yolculuk geride bir iz bırakır.',
            episode_name: null,
            season: null,
            episode: null,
            release_year: m.year,
            developer: null,
            genres: ['Drama', 'Gizem'],
            duration_s: m.dur,
            seasons_count: null,
            episodes_count: null,
            author: null,
            platform: null,
            attribution: 'Veri kaynağı: yapay harness kataloğu',
          },
          history: {
            count: 2,
            total_seconds: m.dur * 2,
            first_at: '2025-09-12T19:00:00Z',
            last_at: '2025-10-18T21:15:00Z',
            recent: [
              { at: '2025-10-18T21:15:00Z', duration_s: m.dur, label: null },
              { at: '2025-09-12T19:00:00Z', duration_s: m.dur, label: null },
            ],
          },
          review_target: tmdbId ? { kind: 'movie', item_key: 'tmdb:' + tmdbId, title: m.title } : null,
          review: null,
        };
      }
      const s = catalog.shows.find(x => x.id === eventId);
      if (s) {
        const n = Number(s.id.slice(1));
        const tmdbId = 7000 + n;
        const isEpisode = scope === 'event';
        const epName = s.episodes[0];
        return {
          event_id: eventId,
          media_type: isEpisode ? 'episode' : 'show',
          title: isEpisode ? epName : s.name,
          subtitle: isEpisode ? s.name + ' · S01E01' : '1 sezon · ' + s.episodes.length + ' bölüm',
          image_event: s.id,
          tmdb_id: tmdbId,
          metadata: {
            provider: 'tmdb',
            overview: isEpisode
              ? epName + ' bölümü için yapay özet: ilk ipucu ortaya çıktığında dengeler değişir.'
              : s.name + ' dizisi için yapay özet: küçük bir topluluğun sakladığı sırlar açığa çıkar.',
            show_overview: isEpisode ? s.name + ' dizisi için yapay özet: küçük bir topluluğun sakladığı sırlar açığa çıkar.' : null,
            tagline: 'Sessizliğin ardındaki gerçek.',
            episode_name: isEpisode ? epName : null,
            season: isEpisode ? 1 : null,
            episode: isEpisode ? 1 : null,
            release_year: 2022 + (n % 3),
            developer: null,
            genres: ['Drama', 'Gerilim'],
            duration_s: isEpisode ? 2700 : null,
            seasons_count: isEpisode ? null : 1,
            episodes_count: isEpisode ? null : s.episodes.length,
            author: null,
            platform: null,
            attribution: 'Veri kaynağı: yapay harness kataloğu',
          },
          history: {
            count: isEpisode ? 1 : s.episodes.length,
            total_seconds: isEpisode ? 2700 : s.episodes.length * 2700,
            first_at: '2025-10-01T20:00:00Z',
            last_at: '2025-10-22T20:45:00Z',
            recent: s.episodes.slice(0, isEpisode ? 1 : s.episodes.length).map((e, i) => ({
              at: '2025-10-' + pad(10 + i * 4) + 'T20:00:00Z',
              duration_s: 2700,
              label: 'S01E' + pad(i + 1) + ' · ' + e,
            })),
          },
          review_target: { kind: 'show', item_key: 'tmdb:' + tmdbId, title: s.name },
          review: null,
        };
      }
      const g = catalog.games.find(x => x.id === eventId);
      if (g) {
        const n = Number(g.id.slice(1));
        return {
          event_id: eventId,
          media_type: 'game',
          title: g.name,
          subtitle: 'Örnek Stüdyo',
          image_event: g.id,
          tmdb_id: null,
          metadata: {
            provider: 'igdb',
            overview: g.name + ' için yapay özet: keşif, atmosfer ve taktiksel bulmacaları bir araya getirir.',
            show_overview: null,
            tagline: null,
            episode_name: null,
            season: null,
            episode: null,
            release_year: 2020 + (n % 5),
            developer: 'Örnek Stüdyo',
            genres: ['Macera', 'Bağımsız'],
            duration_s: null,
            seasons_count: null,
            episodes_count: null,
            author: null,
            platform: 'PC',
            attribution: 'Veri kaynağı: yapay harness kataloğu',
          },
          history: {
            count: 4,
            total_seconds: 14400,
            first_at: '2025-08-05T18:00:00Z',
            last_at: '2025-10-24T22:00:00Z',
            recent: [
              { at: '2025-10-24T22:00:00Z', duration_s: 5400, label: 'PC' },
              { at: '2025-10-19T19:30:00Z', duration_s: 3600, label: 'PC' },
            ],
          },
          review_target: { kind: 'game', item_key: 'steam:' + (500 + n), title: g.name },
          review: null,
        };
      }
      const b = catalog.books.find(x => x.id === eventId);
      if (b) {
        const n = Number(b.id.slice(1));
        return {
          event_id: eventId,
          media_type: 'book',
          title: b.title,
          subtitle: b.author,
          image_event: b.id,
          tmdb_id: null,
          metadata: {
            provider: 'hardcover',
            overview: b.title + ' için yapay özet: zaman, hafıza ve yolculuk üzerine sakin bir roman.',
            show_overview: null,
            tagline: null,
            episode_name: null,
            season: null,
            episode: null,
            release_year: 2016 + (n % 8),
            developer: null,
            genres: ['Edebiyat'],
            duration_s: null,
            seasons_count: null,
            episodes_count: null,
            author: b.author,
            platform: null,
            attribution: 'Veri kaynağı: yapay harness kataloğu',
          },
          history: {
            count: 1,
            total_seconds: null,
            first_at: '2025-10-14T16:00:00Z',
            last_at: '2025-10-14T16:00:00Z',
            recent: [{ at: '2025-10-14T16:00:00Z', duration_s: null, label: 'Bitirildi' }],
          },
          review_target: { kind: 'book', item_key: 'hardcover:' + (1000 + n), title: b.title },
          review: null,
        };
      }
      return null;
    }

    // ---- yönlendirme ---------------------------------------------------------------------------
    const err = (status, code, detail, headers) => ({ status, body: { code, detail }, headers: headers || {} });
    const ok = body => ({ status: 200, body, headers: {} });
    const ALLOWED = {
      '/v1/now': [], '/v1/app/session': [], '/v1/stats/summary': ['period', 'limit', 'device_id', 'compare', 'tz'],
      '/v1/stats/series': ['period', 'start', 'end', 'bucket', 'device_id', 'tz'], '/v1/stats/top': ['kind', 'period', 'start', 'end', 'limit', 'device_id', 'tz'],
      '/v1/summary': ['year', 'month', 'limit', 'device_id', 'tz'], '/v1/discover/continue': ['limit'], '/v1/discover/calendar': ['days'],
      '/v1/discover/recommendations': ['kind', 'tmdb_id', 'limit'], '/v1/discover/similar': ['kind', 'tmdb_id', 'limit'], '/v1/discover/follows': [],
    };
    const bad = d => err(400, 'QUERY_INVALID', d || 'geçersiz istek');
    function intParam(sp, name, def, min, max) {
      if (!sp.has(name)) return def; const raw = sp.get(name); if (!/^-?\d+$/.test(raw)) return NaN; const n = Number(raw); return n < min || n > max ? NaN : n;
    }

    function compute(path, sp) {
      const mdm = /^\/v1\/media\/events\/([^/]+)\/detail$/.exec(path);
      if (mdm) {
        for (const k of sp.keys()) if (k !== 'scope') return bad('Bilinmeyen sorgu parametresi: ' + k);
        const scope = sp.get('scope');
        if (scope !== null && scope !== 'event' && scope !== 'show') return bad('scope geçersiz');
        if (scenario === 'hata') return err(502, 'UPSTREAM_ERROR', 'Ayrıntılar alınamadı.');
        const detail = mediaEventDetail(decodeURIComponent(mdm[1]), scope || undefined);
        return detail ? ok(detail) : err(404, 'NOT_FOUND', 'bulunamadı');
      }
      const wm = /^\/v1\/wrapped\/([^/]*)(?:\/(day-parts|busiest-days|genres))?$/.exec(path);
      const allowed = path.indexOf('/v1/stats/detail/') === 0 ? ['period', 'limit', 'device_id', 'compare', 'tz'] : wm ? ['tz'] : ALLOWED[path];
      if (!allowed) return null;
      if (wm) {
        // Sunucudaki sıra: önce yıl (yol değeri, 400 BAD_REQUEST), sonra sorgu (400 QUERY_INVALID).
        const y = /^\d{4}$/.test(wm[1]) ? Number(wm[1]) : NaN;
        if (!(y >= 1970 && y <= new Date(nowMs).getFullYear())) return err(400, 'BAD_REQUEST', 'Yıl 1970 ile bu yıl arasında olmalı.');
        for (const k of sp.keys()) if (allowed.indexOf(k) < 0) return bad('Bilinmeyen sorgu parametresi: ' + k);
        if (sp.has('tz') && !/^[A-Za-z_]+(\/[A-Za-z_+-]+)*$/.test(sp.get('tz'))) return err(400, 'TIMEZONE_INVALID', 'Bilinmeyen saat dilimi.');
        if (scenario === 'hata') return err(422, 'VALIDATION', 'Hesap bütçesi aşıldı.');
        if (wm[2] === 'genres' && genreMode === 'hata') return err(500, 'INTERNAL', 'Türler hesaplanamadı.');
        if (wm[2] === 'day-parts') return ok(wrappedDayParts(y));
        if (wm[2] === 'busiest-days') return ok(wrappedBusiest(y));
        if (wm[2] === 'genres') return ok(wrappedGenres(y));
        return ok(wrapped(y));
      }
      for (const k of sp.keys()) if (allowed.indexOf(k) < 0) return bad('Bilinmeyen sorgu parametresi: ' + k);
      if (path === '/v1/now') return ok(now());
      if (path === '/v1/app/session') {
        if (scenario === 'oturumsuz') return ok({ authenticated: false, kind: null, locked: false });
        return ok(scenario === 'yerel' ? { authenticated: true, kind: 'local', locked: false, read_only: true } : { authenticated: true, kind: 'owner', locked: false, read_only: false });
      }
      if (path.indexOf('/v1/discover/') === 0) {
        if (path === '/v1/discover/follows') return ok(followList());
        if (scenario === 'hata') return path.indexOf('continue') > 0 ? err(502, 'DISCOVER_UPSTREAM', 'TMDB yanıtı alınamadı.') : err(409, 'TMDB_NOT_CONFIGURED', 'TMDB yapılandırılmamış.');
        if (path.endsWith('/continue')) { const l = intParam(sp, 'limit', 10, 1, 12); return Number.isNaN(l) ? bad() : ok(discoverContinue(l)); }
        if (path.endsWith('/calendar')) { const d = intParam(sp, 'days', 30, 1, 90); return Number.isNaN(d) ? bad() : ok(discoverCalendar(d)); }
        const l = intParam(sp, 'limit', 10, 1, 20); const id = intParam(sp, 'tmdb_id', 0, 1, 2147483647); const kind = sp.get('kind');
        if (Number.isNaN(l) || Number.isNaN(id) || (kind && kind !== 'movie' && kind !== 'show') || (!!kind !== sp.has('tmdb_id'))) return bad();
        if (path.endsWith('/similar') && !kind) return bad();
        return ok(titleList(l, kind, id));
      }
      if (scenario === 'hata') return err(422, 'VALIDATION', 'Sorgu bütçesi aşıldı; tarih aralığını daralt.');
      const maxLimit = path === '/v1/stats/summary' || path === '/v1/summary' ? 20 : 100;
      const limit = intParam(sp, 'limit', 10, 1, maxLimit); if (Number.isNaN(limit)) return bad('limit geçersiz');
      const cmp = sp.get('compare'); if (cmp !== null && ['true', 'false', '1', '0'].indexOf(cmp) < 0) return bad('compare geçersiz');
      const compare = !(cmp === 'false' || cmp === '0');
      if (path === '/v1/summary') { const y = intParam(sp, 'year', NaN, 1970, 9998); const m = intParam(sp, 'month', null, 1, 12); return Number.isNaN(y) || Number.isNaN(m) ? bad() : ok(summaryOld({ year: y, month: m, limit })); }
      if (path === '/v1/stats/summary' || path.indexOf('/v1/stats/detail/') === 0) {
        const p = parsePeriod(sp.get('period')); if (!p) return bad('period geçersiz');
        if (path === '/v1/stats/summary') return ok(statsSummary(p, { limit, compare }));
        const section = path.slice('/v1/stats/detail/'.length); if (!SECTIONS[section]) return err(404, 'NOT_FOUND', 'bulunamadı');
        return ok(statsDetail(section, p, { limit, compare }));
      }
      if (path === '/v1/stats/series') {
        const q = { period: sp.get('period'), start: sp.get('start'), end: sp.get('end'), bucket: sp.get('bucket') };
        let s; let e;
        if (q.period) { const p = parsePeriod(q.period); if (!p || q.start || q.end) return bad(); s = p.start; e = p.end; } else { s = parseDay(q.start || ''); e = parseDay(q.end || ''); if (!s || !e || s >= e) return bad(); }
        if (q.bucket && ['hour', 'day', 'week', 'month'].indexOf(q.bucket) < 0) return bad('bucket geçersiz');
        const b = q.bucket || (q.period ? defaultBucket[parsePeriod(q.period).kind] : 'day');
        const n = b === 'hour' ? (e - s) / 3600000 : b === 'day' ? (e - s) / DAY : b === 'week' ? (e - s) / DAY / 7 : (e.getUTCFullYear() - s.getUTCFullYear()) * 12 + e.getUTCMonth() - s.getUTCMonth();
        if (n > 400) return bad('En çok 400 kova.');
        if (b === 'week' && (isoWd(s) !== 1 || isoWd(e) !== 1)) return bad('Hafta kovası Pazartesi sınırında olmalı.');
        if (b === 'month' && (s.getUTCDate() !== 1 || e.getUTCDate() !== 1)) return bad('Ay kovası ayın 1\'inde başlamalı.');
        return ok(statsSeries(q));
      }
      if (path === '/v1/stats/top') {
        const kind = sp.get('kind'); if (RANK_KINDS.indexOf(kind) < 0) return bad('kind geçersiz');
        const q = { kind, limit, period: sp.get('period'), start: sp.get('start'), end: sp.get('end') };
        if (q.period && q.period !== 'all' && !parsePeriod(q.period)) return bad('period geçersiz');
        if (!q.period && !(parseDay(q.start || '') && parseDay(q.end || ''))) return bad('period ya da start+end gerekli');
        return ok(statsTop(q));
      }
      return null;
    }

    // ---- kurulum sihirbazı (7.4a/7.4b) ------------------------------------------------------------
    // Sunucudaki masaüstü sihirbazının (kapi-api/src/wizard.rs, webapp::setup_allowed) mock karşılığı. Durum bellekte durur.
    const WIZ_STEPS = ['welcome', 'environment', 'password', 'recovery', 'device_key', 'sources', 'checks', 'finish'];
    const SKIPPABLE = ['device_key', 'sources', 'checks'];
    const KEY_FRESH = 'KDTQ-7H2M-WX4P-9RJN-C6VB-ZY3E-5AFG';
    const KEY_RENEWED = 'MN8C-4XQW-2ZLP-6VTR-HJ9D-3BYE-7UKS';
    const MUSIC = ['lastfm', 'listenbrainz', 'maloja', 'koito'];
    const SRC_NAMES = ['lastfm', 'listenbrainz', 'maloja', 'koito', 'trakt', 'steam', 'hardcover', 'activitywatch', 'superproductivity'];
    const SRC_FIELDS = {
      lastfm: ['username', 'api_key', 'poll_seconds'], listenbrainz: ['username', 'user_agent', 'poll_seconds'], maloja: ['base_url', 'api_key', 'poll_seconds'], koito: ['base_url', 'api_key', 'poll_seconds'],
      trakt: ['client_id', 'client_secret', 'poll_seconds'], steam: ['api_key', 'steamid64', 'poll_seconds'], hardcover: ['token', 'poll_seconds'],
      activitywatch: ['base_url', 'browser_apps', 'hostname', 'hyprland_listener', 'poll_seconds'], superproductivity: ['base_url', 'token', 'day_start_hour', 'timezone', 'poll_seconds'],
    };
    const SRC_TEST = { lastfm: ['username', 'api_key'], listenbrainz: ['username', 'user_agent'], maloja: ['base_url', 'api_key'], koito: ['base_url', 'api_key'], trakt: ['client_id', 'client_secret'], steam: ['api_key', 'steamid64'], hardcover: ['token'], activitywatch: ['base_url'], superproductivity: ['base_url', 'token'] };
    const SECRETS = ['api_key', 'token', 'client_id', 'client_secret', 'steamid64'];
    const wiz = {
      phase: ['fresh', 'resume', 'wizard'].indexOf(options.asama) >= 0 ? options.asama : 'fresh',
      ack: false, step: 'recovery', skipped: [], enrolled: false, keyTries: 0, finishedAt: 0,
      keyMode: ['var', 'yok', 'zaman', 'ikinci'].indexOf(options.anahtar) >= 0 ? options.anahtar : 'var',
      env: options.ortam === 'bos' ? 'bos' : 'tam',
      noSession: options.oturum === 'yok', createFails: options.kasa === 'hata', traktDenied: options.trakt === 'reddedildi',
      sources: {}, tmdb: { enabled: false, token: false }, media: { auto_enabled: true, music_enabled: false, user_agent: '' },
      timezone: 'UTC', deviceName: 'Masaüstü', traktPolls: 0, traktState: 'none',
    };
    // `adim` verilmişse kurtarma anahtarı onaylanmış, kasa açık bir devam durumu kurulur.
    if (wiz.phase !== 'fresh' && WIZ_STEPS.indexOf(options.adim) >= 0) { wiz.ack = true; wiz.step = options.adim; }
    SRC_NAMES.forEach(function (n) { wiz.sources[n] = { enabled: false, settings: {} }; });
    const srcStatus = n => { const on = wiz.sources[n].enabled; return { enabled: on, name: n, state: on ? 'ok' : 'off', reason: on && n === 'trakt' && wiz.traktState !== 'connected' ? 'trakt_auth_required' : null }; };
    const srcDetail = n => {
      const settings = { enabled: wiz.sources[n].enabled, poll_seconds: 60 };
      Object.keys(wiz.sources[n].settings).forEach(function (k) { if (SECRETS.indexOf(k) >= 0) settings[k + '_set'] = true; else settings[k] = wiz.sources[n].settings[k]; });
      return { settings, status: srcStatus(n) };
    };
    const wizPhase = () => (wiz.finishedAt && Date.now() - wiz.finishedAt > 1500 ? 'done' : wiz.phase);
    const stageErr = () => err(409, 'SETUP_STAGE', 'Bu adım kurulumun şu aşamasında yapılamaz.');
    const KEY_OK = /^[A-Za-z_]+(\/[A-Za-z_+-]+)*$/;
    function wizardState() { return { step: wiz.step, recovery_ack: wiz.ack, skipped: wiz.skipped.slice() }; }
    function exactKeys(body, allowed) { return !body || Object.keys(body).every(k => allowed.indexOf(k) >= 0); }
    function mockSourceTest(n, body) {
      body = body || {};
      const have = k => (body[k] !== undefined ? body[k] : wiz.sources[n].settings[k]);
      if (n === 'activitywatch') return wiz.env === 'tam' ? { ok: true, reason: null, watchers: { window: true, afk: true, web: false } } : { ok: false, reason: 'aw_unreachable', watchers: { window: false, afk: false, web: false } };
      if (n === 'superproductivity') return wiz.env === 'bos' ? { ok: false, reason: 'superproductivity_unavailable' } : have('token') ? { ok: true, reason: null } : { ok: false, reason: 'superproductivity_auth_required' };
      if (n === 'lastfm') {
        if (!have('api_key')) return { has_history: false, latest_at: null, now_playing: false, ok: false, reason: 'lastfm_key_missing' };
        if (have('username') === 'hatali') return { has_history: false, latest_at: null, now_playing: false, ok: false, reason: 'lastfm_user_not_found' };
        return { has_history: true, latest_at: tsOf(new Date(nowMs - 3600000)).replace('Z', '.000000Z'), now_playing: false, ok: true, reason: null };
      }
      if (MUSIC.indexOf(n) >= 0) return { has_history: true, latest_at: tsOf(new Date(nowMs - 7200000)).replace('Z', '.000000Z'), ok: true, reason: null };
      if (n === 'steam') return have('api_key') && have('steamid64') ? { game_count: 12, library_visible: true, now_playing: false, ok: true, reason: null } : { game_count: null, library_visible: false, now_playing: false, ok: false, reason: 'steam_credentials_missing' };
      if (n === 'hardcover') return have('token') ? { ok: true, reason: null } : { ok: false, reason: 'hardcover_auth_required' };
      return { client_ok: !!have('client_id'), connected: wiz.traktState === 'connected', connected_ok: wiz.traktState === 'connected', ok: !!have('client_id'), reason: have('client_id') ? null : 'trakt_invalid_client', secret_checked: false };
    }
    function putSourceMock(n, body) {
      if (!body || typeof body !== 'object') return err(400, 'FIELD_TYPE', 'geçersiz istek');
      const allowed = SRC_FIELDS[n].concat(['enabled', 'backfill_on_first_enable', 'backfill_days', 'replace_music_source']);
      if (!exactKeys(body, allowed)) return err(400, 'FIELD_INVALID', 'geçersiz istek');
      if (body.backfill_on_first_enable !== undefined) {
        const modes = n === 'activitywatch' ? ['none', 'days', 'all'] : n === 'trakt' ? ['none', 'days', 'all'] : MUSIC.indexOf(n) >= 0 ? ['none', 'days', 'all', 'previous_source'] : [];
        if (modes.indexOf(body.backfill_on_first_enable) < 0) return err(400, 'FIELD_INVALID', 'geçersiz istek');
        const max = n === 'activitywatch' ? 90 : 36500;
        if (body.backfill_on_first_enable === 'days' && !(body.backfill_days >= 1 && body.backfill_days <= max)) return err(400, 'FIELD_INVALID', 'geçersiz istek');
      }
      if (body.replace_music_source !== undefined && (body.replace_music_source !== true || MUSIC.indexOf(n) < 0)) return err(400, 'FIELD_INVALID', 'geçersiz istek');
      if (body.enabled === true && MUSIC.indexOf(n) >= 0) {
        const other = MUSIC.filter(m => m !== n && wiz.sources[m].enabled);
        if (other.length && !body.replace_music_source) return err(400, 'FIELD_INVALID', 'geçersiz istek');
        other.forEach(m => { wiz.sources[m].enabled = false; });
      }
      Object.keys(body).forEach(k => {
        if (k === 'enabled') wiz.sources[n].enabled = body[k] === true;
        else if (SRC_FIELDS[n].indexOf(k) >= 0) wiz.sources[n].settings[k] = body[k];
      });
      return ok(srcDetail(n));
    }
    /** Kurulum modundaki tüm yönlendirme; `undefined` → normal akışa devam (kurulum bittikten sonra). */
    function setupHandle(method, path, sp, body) {
      const phase = wizPhase();
      if (phase === 'done') { scenario = 'dolu'; return undefined; }
      if (wiz.finishedAt) return err(503, 'SETUP_REQUIRED', 'kurulum gerekli');
      if (path === '/v1/app/session') {
        if (wiz.noSession) return ok({ authenticated: false, kind: null, locked: false });
        return ok({ authenticated: true, kind: 'setup', locked: phase === 'resume', read_only: false });
      }
      if (path === '/v1/setup' && method === 'GET') return ok({ code_active: false, mode: 'app', setup_required: true, stage: phase });
      if (wiz.noSession) return err(401, 'UNAUTHORIZED', 'yetkisiz erişim');
      if (path === '/v1/setup/environment' && method === 'GET') {
        const tam = wiz.env === 'tam';
        return ok({ keyring: { available: wiz.keyMode !== 'yok' }, systemd_user: { available: true }, activitywatch: { installed_hint: tam }, superproductivity: { installed_hint: tam } });
      }
      if (path === '/v1/setup' && method === 'POST') {
        if (phase !== 'fresh') return err(404, 'NOT_FOUND', 'bulunamadı');
        if (!body || typeof body !== 'object') return err(400, 'FIELD_TYPE', 'geçersiz istek');
        if (!exactKeys(body, ['password', 'device_name', 'timezone'])) return err(400, 'FIELD_UNKNOWN', 'geçersiz istek');
        if (typeof body.password !== 'string') return err(400, 'FIELD_TYPE', 'geçersiz istek');
        if (Array.from(body.password).length < 8) return err(400, 'ACCOUNT_PASSWORD_SHORT', 'Parola çok kısa');
        if (body.timezone !== undefined && !KEY_OK.test(body.timezone) && body.timezone !== 'UTC') return err(400, 'TIMEZONE_INVALID', 'Bilinmeyen saat dilimi.');
        if (wiz.createFails) return err(500, 'SETUP_FAILED', 'Kurulum tamamlanamadı; veri dizini izinlerini kontrol et.');
        wiz.phase = 'wizard'; wiz.ack = false; wiz.step = 'recovery'; wiz.deviceName = body.device_name || wiz.deviceName; wiz.timezone = body.timezone || 'UTC';
        return ok({ recovery_key: KEY_FRESH });
      }
      if (path === '/v1/setup/resume' && method === 'POST') {
        if (phase !== 'resume') return stageErr();
        if (!body || typeof body.password !== 'string') return err(400, 'FIELD_TYPE', 'geçersiz istek');
        if (body.password === 'yanlis') return err(401, 'UNAUTHORIZED', 'yetkisiz erişim');
        wiz.phase = 'wizard';
        return ok({ recovery_key: wiz.ack ? null : KEY_RENEWED });
      }
      if (path === '/v1/account/recovery-key' && method === 'POST') {
        if (phase !== 'wizard') return err(503, 'SETUP_REQUIRED', 'kurulum gerekli');
        if (!body || typeof body.password !== 'string') return err(400, 'ACCOUNT_INPUT', 'geçersiz istek');
        if (body.password === 'yanlis') return err(400, 'ACCOUNT_PASSWORD_WRONG', 'Parola yanlış');
        return ok({ recovery_key: KEY_RENEWED });
      }
      if (path === '/v1/setup/device-key' && method === 'POST') {
        if (phase !== 'wizard') return stageErr();
        wiz.keyTries++;
        if (wiz.keyMode === 'yok' || (wiz.keyMode === 'ikinci' && wiz.keyTries < 2)) return err(409, 'SETUP_KEYRING_UNAVAILABLE', 'Anahtar zinciri yok.');
        if (wiz.keyMode === 'zaman') return err(504, 'SETUP_KEYRING_TIMEOUT', 'Anahtar zinciri yanıt vermedi.');
        wiz.enrolled = true;
        return ok({ enrolled: true });
      }
      if (path === '/v1/setup/wizard') {
        if (phase !== 'wizard') return stageErr();
        if (method === 'GET') return ok(wizardState());
        if (method === 'PUT') {
          if (!body || !exactKeys(body, ['step', 'recovery_ack', 'skipped'])) return err(400, 'FIELD_UNKNOWN', 'geçersiz istek');
          if (body.step !== undefined) { if (WIZ_STEPS.indexOf(body.step) < 0) return err(400, 'FIELD_INVALID', 'geçersiz istek'); wiz.step = body.step; }
          if (body.recovery_ack !== undefined) { if (body.recovery_ack !== true) return err(400, 'FIELD_INVALID', 'geçersiz istek'); wiz.ack = true; }
          if (body.skipped !== undefined) { if (!Array.isArray(body.skipped) || body.skipped.some(x => SKIPPABLE.indexOf(x) < 0)) return err(400, 'FIELD_INVALID', 'geçersiz istek'); wiz.skipped = body.skipped.filter((x, i, a) => a.indexOf(x) === i); }
          return ok(wizardState());
        }
      }
      if (path === '/v1/setup/finish' && method === 'POST') {
        if (phase !== 'wizard') return stageErr();
        if (!exactKeys(body, ['ack_no_device_key'])) return err(400, 'FIELD_UNKNOWN', 'geçersiz istek');
        if (!wiz.enrolled && !(body && body.ack_no_device_key === true)) return err(409, 'SETUP_NEEDS_DEVICE_KEY_ACK', 'Cihaz anahtarı kayıtlı değil; parolayla devam etmeyi onayla.');
        wiz.finishedAt = Date.now();
        return ok({ finished: true, device_key: wiz.enrolled });
      }
      if (path.indexOf('/v1/setup') === 0) return err(404, 'NOT_FOUND', 'bulunamadı');
      // Kurulum oturumuna açık dar küme (webapp::setup_allowed): yalnız aşama `wizard` iken.
      const sm = /^\/v1\/sources\/([^/]+)(\/test)?$/.exec(path);
      const allowed = (method === 'GET' && (path === '/v1/sources' || path === '/v1/settings' || path === '/v1/device' || path === '/v1/media/config' || path === '/v1/sources/trakt/auth'))
        || (method === 'PUT' && (path === '/v1/settings' || path === '/v1/device' || path === '/v1/media/config'))
        || (method === 'POST' && (path === '/v1/sources/trakt/auth' || path === '/v1/media/tmdb/test')) || (!!sm && (sm[2] ? method === 'POST' : method === 'GET' || method === 'PUT'));
      // K34: sihirbazın VDS adımı (webapp::setup_allowed: katılan yarı, adres, durum, okuma biçimi) aynı yapay VDS durumunu kullanır; kurulum oturumu parola istemez.
      const vdsAllowed = (method === 'GET' && (path === '/v1/vds' || path === '/v1/vds/read-mode' || path === '/v1/sync/status'))
        || (method === 'POST' && (path === '/v1/sync/join' || path === '/v1/sync/join-step' || path === '/v1/sync/join-confirm' || path === '/v1/sync/join-finish'))
        || (method === 'PUT' && (path === '/v1/sync/push-target' || path === '/v1/vds/read-mode'));
      if (vdsAllowed && phase === 'wizard') { const vr = vdsHandle(method, path, body); if (vr) return vr; }
      if (!allowed) return phase === 'wizard' ? err(403, 'PASSWORD_REQUIRED', 'Bu işlem parola ister.') : err(503, 'SETUP_REQUIRED', 'kurulum gerekli');
      if (phase !== 'wizard') return err(503, 'SETUP_REQUIRED', 'kurulum gerekli');
      if (path === '/v1/sources') return ok(SRC_NAMES.map(n => ({ enabled: wiz.sources[n].enabled, name: n, status: srcStatus(n) })));
      if (path === '/v1/sources/trakt/auth') {
        if (method === 'POST') { wiz.traktPolls = 0; wiz.traktState = 'pending'; return ok({ expires_in: 600, user_code: '5AF3C0DE', verification_url: 'https://trakt.tv/activate' }); }
        if (wiz.traktState === 'pending') { wiz.traktPolls++; if (wiz.traktPolls >= 2) wiz.traktState = wiz.traktDenied ? 'expired' : 'connected'; }
        return ok({ reason: wiz.traktState === 'expired' ? 'trakt_auth_denied' : null, state: wiz.traktState });
      }
      if (sm) {
        const n = sm[1];
        if (SRC_NAMES.indexOf(n) < 0) return err(404, 'NOT_FOUND', 'bulunamadı');
        if (sm[2]) { if (!exactKeys(body, SRC_TEST[n])) return err(400, 'FIELD_INVALID', 'geçersiz istek'); return ok(mockSourceTest(n, body)); }
        return method === 'GET' ? ok(srcDetail(n)) : putSourceMock(n, body);
      }
      if (path === '/v1/media/config') {
        if (method === 'PUT') {
          if (!exactKeys(body, ['auto_enabled', 'igdb_client_id', 'igdb_client_secret', 'igdb_enabled', 'music_enabled', 'tmdb_enabled', 'tmdb_token', 'user_agent'])) return err(400, 'FIELD_INVALID', 'geçersiz istek');
          wiz.tmdb.enabled = body.tmdb_enabled === true; wiz.media.music_enabled = body.music_enabled === true; wiz.media.user_agent = body.user_agent || '';
          if (body.auto_enabled !== undefined) wiz.media.auto_enabled = body.auto_enabled;
          if (typeof body.igdb_enabled === 'boolean') wiz.media.igdb_enabled = body.igdb_enabled;
          if (typeof body.igdb_client_id === 'string' && body.igdb_client_id && typeof body.igdb_client_secret === 'string' && body.igdb_client_secret) wiz.media.igdb_configured = true;
          if (typeof body.tmdb_token === 'string' && body.tmdb_token) wiz.tmdb.token = true; else if (body.tmdb_token === null) wiz.tmdb.token = false;
        }
        return ok({ artist_image_supported: true, auto: { last_error: null, last_limited: null, last_rejected_host: null, last_results: { not_found: 0, ready: 0, ready_no_cover: 0, unavailable: {} }, last_round_at: null, last_round_processed: 0, total_processed: 0, total_results: { not_found: 0, ready: 0, ready_no_cover: 0, unavailable: {} } }, auto_enabled: wiz.media.auto_enabled, default_user_agent: 'kapi/0.1.0 (https://github.com/BnSirius/kapi)', igdb_configured: !!wiz.media.igdb_configured, igdb_enabled: !!wiz.media.igdb_enabled, music_enabled: wiz.media.music_enabled, tmdb_enabled: wiz.tmdb.enabled, tmdb_token_set: wiz.tmdb.token, user_agent: wiz.media.user_agent });
      }
      if (path === '/v1/media/tmdb/test') return wiz.tmdb.token ? ok({ ok: true }) : ok({ ok: false, reason: 'upstream_error' });
      if (path === '/v1/settings') {
        if (method === 'PUT') { if (!body || !exactKeys(body, ['timezone']) || typeof body.timezone !== 'string') return err(400, 'FIELD_INVALID', 'geçersiz istek'); wiz.timezone = body.timezone; }
        return ok({ timezone: wiz.timezone });
      }
      if (path === '/v1/device') {
        if (method === 'PUT') { if (!body || !exactKeys(body, ['name']) || typeof body.name !== 'string') return err(400, 'FIELD_INVALID', 'geçersiz istek'); wiz.deviceName = body.name; }
        return ok({ id: 'dev_mock0001', name: wiz.deviceName });
      }
      return err(404, 'NOT_FOUND', 'bulunamadı');
    }

    // ---- VDS sayfası (K34): yapay durum ------------------------------------------------------------
    const vdsMode0 = ['local', 'pairing', 'vds'].indexOf(options.vds) >= 0 ? options.vds : 'local';
    const vdsSt = {
      mode: vdsMode0, joining: vdsMode0 === 'pairing' ? 'requested' : null, readMode: 'cache', elevated: false,
      origin: vdsMode0 === 'vds' ? 'https://vds.example.test' : null,
      copy: { imported_total: options.kopya === 'var' ? 42 : 0, through: options.kopya === 'var' ? 17 : 0 },
      auto: false, polls: 0, // K59: bekleyen otomatik katılım ve join-step çağrı sayısı
    };
    const vdsNeedsPw = () => (scenario === 'yerel' || options.vdsparola === '1') && !vdsSt.elevated;
    const vdsBody = () => ({
      mode: vdsSt.mode, origin: vdsSt.origin, server_device_id: vdsSt.mode === 'vds' ? 'dev_srv00001' : null, server_status: vdsSt.mode === 'vds' ? 'active' : null,
      acked_through: vdsSt.mode === 'vds' ? 128 : null, push_error: null, joining: vdsSt.joining, read_mode: vdsSt.readMode,
      reads_from_vds: vdsSt.mode === 'vds' && vdsSt.readMode === 'cache', panel_grant: false,
      copy: {
        active: vdsSt.mode === 'vds' && vdsSt.readMode === 'full',
        last_attempt_at: vdsSt.copy.through ? 1764000000 : null,
        last_ok_at: vdsSt.copy.through ? 1764000000 : null,
        error: null,
        imported_total: vdsSt.copy.imported_total,
        through: vdsSt.copy.through,
        applied: vdsSt.mode === 'vds' ? vdsSt.copy.through : 0,
        total: vdsSt.mode === 'vds' && vdsSt.copy.through ? vdsSt.copy.through : null,
        percent: vdsSt.mode === 'vds' && vdsSt.copy.through ? 100 : null,
        complete: vdsSt.mode === 'vds' && vdsSt.copy.through > 0,
      },
    });
    /** `undefined` → VDS ucu değil. */
    function vdsHandle(method, path, body) {
      if (path === '/v1/panel/login' && method === 'POST') {
        if (!body || typeof body.password !== 'string') return err(400, 'FIELD_INVALID', 'geçersiz istek');
        if (body.password === 'yanlis') return err(401, 'UNAUTHORIZED', 'parola yanlış');
        vdsSt.elevated = true; return { status: 204, body: null, headers: {} };
      }
      if (path === '/v1/vds' && method === 'GET') return ok(vdsBody());
      // Ö4 (K47): &relay=yok|normal|dolu → GET /v1/sync/status sunucu rolü gibi `relay` döner (yok: alansız). Parametre yoksa uç bu mock'ta tanımsız kalır.
      if (path === '/v1/sync/status' && method === 'GET' && ['yok', 'normal', 'dolu'].includes(options.relay)) {
        const GIB = 1073741824;
        const relay = options.relay === 'dolu'
          ? { packets: 48200, bytes: 38 * GIB, disk_free_bytes: GIB, disk_total_bytes: 40 * GIB, near_full: true }
          : { packets: 3400, bytes: Math.round(1.2 * GIB), disk_free_bytes: 30 * GIB, disk_total_bytes: 40 * GIB, near_full: false };
        return ok({ enabled: true, folder: null, instance_role: 'server', join: null, left_group: false, pairing: null, push: null, ...(options.relay === 'yok' ? {} : { relay }) });
      }
      if (path === '/v1/vds/read-mode') {
        if (method === 'GET') return ok({ read_mode: vdsSt.readMode });
        if (method !== 'PUT') return undefined;
        if (vdsNeedsPw()) return err(403, 'PASSWORD_REQUIRED', 'Bu işlem parola ister.');
        if (!body || (body.read_mode !== 'cache' && body.read_mode !== 'full')) return err(400, 'FIELD_INVALID', 'geçersiz istek');
        vdsSt.readMode = body.read_mode; return ok({ read_mode: vdsSt.readMode });
      }
      if (path === '/v1/vds/copy' && method === 'DELETE') {
        if (vdsNeedsPw()) return err(403, 'PASSWORD_REQUIRED', 'Bu işlem parola ister.');
        if (vdsSt.readMode === 'full') return err(409, 'COPY_ACTIVE', 'tam kopya açık');
        const n = vdsSt.copy.imported_total; vdsSt.copy = { imported_total: 0, through: 0 };
        return ok({ events_removed: n * 20, usage_removed: n * 5, snapshots_removed: n ? 3 : 0, authors_reset: n ? 2 : 0 });
      }
      if (method === 'POST' && path === '/v1/sync/join-step') {
        if (vdsNeedsPw()) return err(403, 'PASSWORD_REQUIRED', 'Bu işlem parola ister.');
        if (!vdsSt.auto) return err(404, 'NOT_FOUND', 'bekleyen otomatik katılım yok');
        const sc = options.katilim || 'basari';
        vdsSt.polls++;
        if (sc === 'ulasilamaz' && vdsSt.polls <= 2) return err(503, 'VDS_UNAVAILABLE', 'VDS yanıt vermedi');
        const fail = code => { vdsSt.auto = false; vdsSt.joining = null; vdsSt.mode = 'local'; return ok({ state: 'failed', code }); };
        if (sc === 'reddedildi') return vdsSt.polls > 2 ? fail('PAIR_REJECTED') : ok({ state: 'waiting' });
        if (sc === 'doldu') return vdsSt.polls > 2 ? fail('PAIR_EXPIRED') : ok({ state: 'waiting' });
        if (sc === 'bilinmiyor') return vdsSt.polls > 2 ? fail('PAIR_UNKNOWN') : ok({ state: 'waiting' });
        if (vdsSt.polls < (sc === 'ulasilamaz' ? 5 : 4)) return ok({ state: 'waiting' });
        vdsSt.auto = false; vdsSt.joining = null; vdsSt.mode = 'vds'; vdsSt.origin = 'https://vds.example.test';
        return ok({ state: 'done', head_revision: 3, key_epoch: 1, reconciled_sources: [], push: { url: vdsSt.origin, server_device_id: 'dev_srv00001', server_status: 'active', acked_through: 0 } });
      }
      if (method === 'POST' && (path === '/v1/sync/join' || path === '/v1/sync/join-confirm' || path === '/v1/sync/join-finish')) {
        if (vdsNeedsPw()) return err(403, 'PASSWORD_REQUIRED', 'Bu işlem parola ister.');
        if (!body || typeof body !== 'object') return err(400, 'FIELD_INVALID', 'geçersiz istek');
        if (path === '/v1/sync/join' && body.connect !== undefined) {
          if (typeof body.connect !== 'string' || !body.connect || body.invite !== undefined || body.fingerprint !== undefined) return err(400, 'FIELD_INVALID', 'geçersiz istek');
          if (body.connect === 'ulasilamaz') return err(503, 'VDS_UNAVAILABLE', 'VDS yanıt vermedi');
          if (body.connect === 'yanlis') return err(409, 'PAIR_UNKNOWN', 'VDS daveti tanımıyor');
          vdsSt.auto = true; vdsSt.polls = 0; vdsSt.joining = 'requested'; vdsSt.mode = 'pairing';
          return ok({ auto: true, request: 'KAPI-ISTEK-v1:AAAAAAAAAAAAAAAAAAAAAAAAAAAA', owner_fingerprint: hex(52), sign_fingerprint: hex(54), kx_fingerprint: hex(51), folder: null });
        }
        if (path === '/v1/sync/join') {
          if (!body.invite || !body.fingerprint) return err(400, 'SYNC_INPUT', 'geçersiz istek');
          if (body.fingerprint === 'yanlis') return err(409, 'PAIR_FINGERPRINT', 'parmak izi uyuşmuyor');
          vdsSt.joining = 'requested'; vdsSt.mode = 'pairing';
          return ok({ request: 'KAPI-ISTEK-v1:AAAAAAAAAAAAAAAAAAAAAAAAAAAA', owner_fingerprint: hex(52), sign_fingerprint: hex(54), kx_fingerprint: hex(51), folder: null });
        }
        if (path === '/v1/sync/join-confirm') {
          if (!body.offer) return err(400, 'SYNC_INPUT', 'geçersiz istek');
          if (vdsSt.joining !== 'requested') return err(409, 'PAIR_PHASE', 'sırayla ilerle');
          vdsSt.joining = 'confirmed'; return ok({ confirm: 'KAPI-ONAY-v1:BBBBBBBBBBBBBBBBBBBBBBBBBBBB' });
        }
        if (!body.complete) return err(400, 'SYNC_INPUT', 'geçersiz istek');
        if (vdsSt.joining !== 'confirmed') return err(409, 'PAIR_PHASE', 'sırayla ilerle');
        vdsSt.joining = null; vdsSt.mode = 'local';
        return ok({ head_revision: 3, key_epoch: 1, reconciled_sources: [] });
      }
      if (method === 'PUT' && path === '/v1/sync/push-target') {
        if (vdsNeedsPw()) return err(403, 'PASSWORD_REQUIRED', 'Bu işlem parola ister.');
        const m = body && typeof body.url === 'string' ? /^https:\/\/([^/?#@\s]+)$/i.exec(body.url) : null;
        if (!m) return err(400, 'SYNC_PUSH_URL', 'adres kabul edilmedi');
        vdsSt.mode = 'vds'; vdsSt.origin = 'https://' + m[1].toLowerCase();
        return ok({ url: vdsSt.origin, server_device_id: 'dev_srv00001', server_status: 'active', acked_through: 0 });
      }
      return undefined;
    }

    const jobs = new Map(); let jobSeq = 0;
    const JOBBED = p => p.indexOf('/v1/stats/') === 0 || p === '/v1/summary' || p.indexOf('/v1/wrapped/') === 0;

    function handle(method, url, body) {
      const u = new URL(url, 'http://kapi.test'); const path = u.pathname; const sp = u.searchParams;
      if (scenario === 'kurulum' || wiz.finishedAt) { const r = setupHandle(method, path, sp, body); if (r) return r; }
      // Ö12-1: &rol=server|desktop → GET /v1/panel/session `instance_role` (sunucu rolünde uygulama VDS sayfasını gizler). Parametre yoksa alan döner: desktop.
      if (path === '/v1/panel/session' && method === 'GET') return ok({ authenticated: true, locked: false, instance_role: options.rol === 'server' ? 'server' : 'desktop' });
      if (scenario === 'oturumsuz' && path !== '/v1/app/session') return err(401, 'UNAUTHORIZED', 'yetkisiz erişim');
      const jm = /^\/v1\/summary\/jobs\/([^/]+)$/.exec(path);
      if (jm) {
        const job = jobs.get(jm[1]);
        if (!job) return err(404, 'NOT_FOUND', 'bulunamadı');
        if (method === 'DELETE') { jobs.delete(jm[1]); return { status: 204, body: null, headers: {} }; }
        job.polls++;
        if (job.polls < job.need) return { status: 202, body: { job_id: jm[1], status: 'pending' }, headers: {} };
        jobs.delete(jm[1]);
        return compute(job.path, new URLSearchParams(job.search));
      }
      if (scenario !== 'kurulum' && scenario !== 'oturumsuz') { const vr = vdsHandle(method, path, body); if (vr) return vr; }
      if (scenario === 'yerel' && MANAGEMENT.some(m => path === m || path.indexOf(m + '/') === 0)) return err(403, 'PASSWORD_REQUIRED', 'Bu işlem parola ister.');
      // Güncelleme (7.5c): GET /v1/update ve POST /v1/update/check (yerel oturum dahil, sunucudaki gibi). Durum mock örneğiyle yaşar.
      if (path === '/v1/update' && method === 'GET') return ok(updateBody());
      if (path === '/v1/update/check' && method === 'POST') {
        if (updateMode === 'kapali') return { status: 409, body: { code: 'UPDATE_DISABLED', detail: 'Otomatik güncelleme denetimi kapalı; önce aç.' }, headers: {} };
        if (updateChecks > 0 && updateMode !== 'hata' && Date.now() - lastCheckAt < 60000) return err(429, 'RATE_LIMITED', 'Çok fazla istek', { 'Retry-After': String(Math.max(1, 60 - Math.floor((Date.now() - lastCheckAt) / 1000))) });
        updateChecks++; lastCheckAt = Date.now(); updateCheckedAt = Math.floor(lastCheckAt / 1000);
        return ok(updateBody());
      }
      // Takip listesi yazımı: sunucuda sahip oturumu ve parolasız yerel oturum yapar (`yerel` dahil), görünüme bağlı oturum 403 alır.
      const fm = /^\/v1\/discover\/follows\/([^/]+)\/([^/]+)$/.exec(path);
      if (fm && (method === 'PUT' || method === 'DELETE')) {
        if (sp.keys().next().done === false) return bad('Bilinmeyen sorgu parametresi');
        const id = /^\d{1,10}$/.test(fm[2]) ? Number(fm[2]) : NaN;
        if ((fm[1] !== 'movie' && fm[1] !== 'show') || !(id >= 1 && id <= 2147483647)) return err(404, 'NOT_FOUND', 'bulunamadı');
        if (scenario === 'hata') return err(502, 'DISCOVER_UPSTREAM', 'Kaydedilemedi.');
        if (method === 'PUT') { follow(fm[1], id); muted.delete(followKey(fm[1], id)); } else { follows.delete(followKey(fm[1], id)); if (fm[1] === 'show') muted.add(followKey('show', id)); }
        return ok({ followed: method === 'PUT', kind: fm[1], tmdb_id: id });
      }
      if (method !== 'GET') return err(405, 'METHOD_NOT_ALLOWED', 'yöntem desteklenmiyor');
      const res = compute(path, sp);
      if (!res) { warn('KAPSANMAYAN UÇ', method, path); return err(404, 'NOT_FOUND', 'bulunamadı'); }
      if (scenario === '202' && res.status === 200 && JOBBED(path)) {
        const id = 'a1b2c3d4-0000-4000-8000-' + pad(++jobSeq, 12);
        jobs.set(id, { path, search: u.search, polls: 0, need: 3 });
        return { status: 202, body: { job_id: id, status: 'pending' }, headers: {} };
      }
      return res;
    }

    function request(url, init) {
      const method = String((init && init.method) || 'GET').toUpperCase();
      let body;
      if (init && typeof init.body === 'string') { try { body = JSON.parse(init.body); } catch (e) { body = undefined; } }
      const r = handle(method, url, body);
      return new Promise(function (resolve) { setTimeout(function () { resolve(r); }, delay); });
    }
    function toResponse(r) {
      const headers = Object.assign({ 'Content-Type': 'application/json', 'Cache-Control': 'no-store' }, r.headers);
      return new Response(r.status === 204 ? null : JSON.stringify(r.body), { status: r.status, headers });
    }
    return { scenario, request, toResponse, catalog, handle };
  }

  root.__kapiAppMock = { createMock };
  if (typeof root.location === 'undefined' || typeof root.fetch !== 'function') return;

  // Tarayıcı: fetch'i sar. /v1/image/* ve /v1 dışı istekler olduğu gibi (yalnız yerel statik sunucuya) gider.
  const params = new URLSearchParams(root.location.search);
  // Tüm URL parametreleri seçeneğe aktarılır (createMock bilinmeyen anahtarları yok sayar); tek tek listelemek unutulan parametreyi sessizce öldürüyordu.
  const mock = createMock(Object.fromEntries(params), root);
  const realFetch = root.fetch.bind(root);
  root.kapiMock = mock;
  root.fetch = function (input, init) {
    const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
    const path = new URL(url, root.location.href).pathname;
    if (path.indexOf('/v1/') !== 0 || path.indexOf('/v1/image/') === 0) return realFetch(input, init);
    const signal = (init && init.signal) || (typeof input === 'object' && input.signal);
    return new Promise(function (resolve, reject) {
      if (signal && signal.aborted) return reject(new DOMException('aborted', 'AbortError'));
      if (signal) signal.addEventListener('abort', function () { reject(new DOMException('aborted', 'AbortError')); }, { once: true });
      mock.request(url, init).then(function (r) { resolve(mock.toResponse(r)); });
    });
  };
  if (typeof console !== 'undefined') console.info('[kapi-app-mock] etkin; senaryo=' + mock.scenario + ' (yapay veri, gerçek servis yok)');
})(typeof window !== 'undefined' ? window : globalThis);
