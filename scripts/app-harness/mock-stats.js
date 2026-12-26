/* kapi özet uygulaması mock — istatistik, takvim matematiği, seri/sıralama ve Wrapped üreteçleri.
 * Tamamen yapay veri; deterministik PRNG ile aynı dönem her çağrıda aynı rakamları üretir. */
(function (root) {
  'use strict';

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
  const defaultBucket = { year: 'month', month: 'day', week: 'day', day: 'hour' };
  const PARTS = [['night', 0, 6], ['morning', 6, 12], ['afternoon', 12, 18], ['evening', 18, 24]];
  const HOURS = {
    listen: [0.2, 0.1, 0.05, 0.05, 0.05, 0.1, 0.4, 0.9, 1.2, 1, 0.9, 0.8, 0.8, 0.9, 1, 1, 1.1, 1.3, 1.5, 1.7, 1.8, 1.5, 1, 0.5],
    watch: [0.8, 0.3, 0.05, 0, 0, 0, 0, 0, 0, 0.05, 0.1, 0.1, 0.2, 0.2, 0.2, 0.3, 0.4, 0.6, 1, 1.8, 2.4, 2.6, 2, 1.4],
    game: [1, 0.5, 0.1, 0, 0, 0, 0, 0, 0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.8, 1, 1.2, 1.4, 1.8, 2.4, 2.8, 2.4, 1.6],
    app: [0.1, 0.05, 0, 0, 0, 0, 0.1, 0.4, 1, 1.6, 1.8, 1.6, 1, 1.5, 1.8, 1.7, 1.5, 1, 0.6, 0.6, 0.8, 0.7, 0.4, 0.2],
  };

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

  function createStatsApi(ctx) {
    const { catalog, scenario, empty, withImages, wrappedView, genreMode, nowMs, todayStr } = ctx;
    const dayCache = new Map();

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

    function shares(n, seed) { const r = rng(seed); return Array.from({ length: n }, (_, i) => (1 / Math.pow(i + 1, 0.85)) * (0.45 + r() * 1.1)); }
    function permuted(n, seed) { const r = rng('perm|' + seed); const idx = Array.from({ length: n }, (_, i) => i); for (let i = n - 1; i > 0; i--) { const j = Math.floor(r() * (i + 1)); [idx[i], idx[j]] = [idx[j], idx[i]]; } return idx; }
    function weightsFor(n, seed) { const base = shares(n, 'w|' + seed); const p = permuted(n, seed); const out = new Array(n); p.forEach((slot, i) => { out[slot] = base[i]; }); return out; }
    function row(name, count, seconds, id) { const o = { name, count, seconds, estimated_count: 0 }; if (id && typeof id === 'object') { if (id.image_event !== undefined) o.image_event = id.image_event; if (id.tmdb_id) o.tmdb_id = id.tmdb_id; } else if (id !== undefined && id !== null) o.id = id; return o; }
    let imgOn = withImages;
    const imgId = id => (imgOn ? { image_event: id } : undefined);
    let tmdbOn = true;
    const tmdbOf = (kind, id) => { const n = Number(id.slice(1)); return tmdbOn && (kind === 'show' || n % 5 !== 0) ? (kind === 'show' ? 7000 : 8000) + n : undefined; };
    const idsOf = (kind, id) => { const t = tmdbOf(kind, id); const img = imgId(id); return img || t ? Object.assign({}, img, t ? { tmdb_id: t } : {}) : undefined; };
    const byCount = (a, b) => b.count - a.count || a.name.localeCompare(b.name, 'tr');
    const bySeconds = (a, b) => (b.seconds || 0) - (a.seconds || 0) || a.name.localeCompare(b.name, 'tr');

    function rankings(days, seedKey, limit, kinds, legacy) {
      imgOn = withImages && !legacy;
      tmdbOn = !legacy;
      const { sums } = totalsOf(days);
      const out = {}; const c = catalog; const want = kinds || RANK_KINDS;
      const seed = seedKey;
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
      const movieTotal = Math.round(sums.counts.watch * 0.35);
      const mc = allocate(movieTotal, weightsFor(c.movies.length, 'movies|' + seed));
      const eps = []; c.shows.forEach(s => s.episodes.forEach((e, n) => eps.push({ show: s, name: s.name + ' · S01E' + pad(n + 1) + ' · ' + e })));
      const ec = allocate(sums.counts.watch - movieTotal, weightsFor(eps.length, 'eps|' + seed));
      out.movies = c.movies.map((m, i) => (mc[i] ? row(m.title, mc[i], mc[i] * m.dur, idsOf('movie', m.id)) : null)).filter(Boolean).sort(byCount);
      out.episodes = eps.map((e, i) => (ec[i] ? row(e.name, ec[i], ec[i] * 2700, imgId(e.show.id)) : null)).filter(Boolean).sort(byCount);
      const showAgg = {}; eps.forEach((e, i) => { if (!ec[i]) return; const a = showAgg[e.show.name] || (showAgg[e.show.name] = row(e.show.name, 0, 0, idsOf('show', e.show.id))); a.count += ec[i]; a.seconds += ec[i] * 2700; });
      out.shows = Object.values(showAgg).sort(byCount);
      const wSec = sums.seconds.watch;
      const rawBase = out.movies.reduce((a, x) => a + x.seconds, 0) + out.episodes.reduce((a, x) => a + x.seconds, 0);
      [out.movies, out.episodes, out.shows].forEach(list => list.forEach(r => { r.seconds = rawBase ? Math.round(wSec * (r.seconds / rawBase)) : 0; }));
      const gw = weightsFor(c.games.length, 'games|' + seed); const gcnt = allocate(sums.counts.game, gw); const gsec = allocate(sums.seconds.game, gw);
      out.games = c.games.map((g, i) => (gcnt[i] ? Object.assign(row(g.name, gcnt[i], gsec[i], imgId(g.id)), { estimated_count: Math.round(gcnt[i] * 0.25) }) : null)).filter(Boolean).sort(bySeconds);
      const ac = allocate(sums.counts.achievement, gw);
      out.achievements = c.games.map((g, i) => (ac[i] ? row(g.name, ac[i], null, imgId(g.id)) : null)).filter(Boolean).sort(byCount);
      const order = permuted(c.books.length, 'books|' + seed);
      out.books = order.slice(0, Math.min(sums.counts.read, c.books.length)).map(i => row(c.books[i].title + ' · ' + c.books[i].author, 1, null, imgId(c.books[i].id))).sort(byCount);
      const aw = weightsFor(c.apps.length, 'apps|' + seed); const as = allocate(sums.seconds.app, aw);
      out.apps = c.apps.map((n, i) => (as[i] ? row(n, Math.max(1, Math.round(as[i] / 2800)), as[i]) : null)).filter(Boolean).sort(bySeconds);
      const dw = weightsFor(c.domains.length, 'domains|' + seed); const ds = allocate(sums.seconds.domain, dw);
      out.domains = c.domains.map((n, i) => (ds[i] ? row(n, Math.max(1, Math.round(ds[i] / 2400)), ds[i]) : null)).filter(Boolean).sort(bySeconds);
      const vw = weightsFor(c.devices.length, 'devices|' + seed); const vs = allocate(sums.seconds.app, vw);
      out.devices = c.devices.map((d, i) => (vs[i] ? row(d.name, Math.max(1, Math.round(vs[i] / 2800)), vs[i], d.id) : null)).filter(Boolean).sort(bySeconds);
      const kw = weightsFor(c.tasks.length, 'tasks|' + seed); const kc = allocate(sums.counts.work, kw);
      const kfrac = allocate(Math.round(sums.seconds.work), kw);
      out.tasks = c.tasks.map((t, i) => (kc[i] ? row(t.name, kc[i], kfrac[i] + 0.5, t.id) : null)).filter(Boolean).sort(bySeconds);
      const pAgg = {}; c.tasks.forEach((t, i) => { if (!kc[i]) return; const p = c.projects.find(x => x.id === t.project); const a = pAgg[p.id] || (pAgg[p.id] = row(p.name, 0, 0, p.id)); a.count += kc[i]; a.seconds += kfrac[i] + 0.5; });
      out.projects = Object.values(pAgg).sort(bySeconds);
      const res = {};
      want.forEach(k => { res[k] = (out[k] || []).slice(0, limit); });
      return res;
    }

    function periodObj(p, bucket) { return { bucket: bucket === undefined ? defaultBucket[p.kind] : bucket, end: tsOf(p.end), key: p.key, kind: p.kind, start: tsOf(p.start), timezone: 'UTC' }; }
    function rangeObj(start, end, bucket) { return { bucket: bucket || null, end: tsOf(end), key: null, kind: 'range', start: tsOf(start), timezone: 'UTC' }; }
    function usageOf(days) { const s = sumRows(days.map(dayData)).seconds; return { app: Math.round(s.app), domain: Math.round(s.domain) }; }

    function comparison(p, compare, kinds, usage) {
      if (!compare) return null;
      const prev = shift(p, -1); if (!prev) return null;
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
      let p; let start; let end;
      if (q.period) { p = parsePeriod(q.period); start = p.start; end = p.end; }
      else { start = parseDay(q.start); end = parseDay(q.end); }
      const bucket = q.bucket || (p ? defaultBucket[p.kind] : 'day');
      const per = p ? periodObj(p, bucket) : rangeObj(start, end, bucket);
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

    function wrapped(year) {
      const start = utc(year, 1, 1); const end = utc(year + 1, 1, 1);
      const days = year < FIRST_YEAR ? [] : daysOf(start, end);
      const dd = days.map(dayData);
      const rk = rankings(days, 'wrapped|' + year, 50, ['tracks', 'artists', 'albums', 'shows', 'movies', 'books', 'games', 'apps']);
      const all = rankings(days, 'wrapped|' + year, 1000, ['artists']);
      const tt = totalsOf(days).totals;
      const five = list => list.slice(0, 5);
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
    function wrappedHead(year) { const w = wrapped(year); return { year: w.year, period: w.period, partial: w.partial, through: w.through }; }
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
    function wrappedBusiest(year) {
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
          top_genres: available ? names.map(n => ({ name: n[0], count: Math.round(withG * n[1]), share: n[1] })) : [],
        };
      };
      const music = section(tt.listen.count, 0.62, [['Rock', 0.41], ['Electronic', 0.33], ['Indie', 0.24], ['Jazz', 0.12], ['Hip hop', 0.07]]);
      const watch = section(tt.watch.count, 0.48, [['Drama', 0.52], ['Comedy', 0.31], ['Sci-Fi', 0.22], ['Thriller', 0.15]]);
      return Object.assign(wrappedHead(year), { available: music.available || watch.available, music: wrappedView === 'kisitli' ? null : music, watch });
    }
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

    return { statsSummary, statsDetail, statsTop, statsSeries, summaryOld, wrapped, wrappedDayParts, wrappedBusiest, wrappedGenres, now };
  }

  root.__kapiAppMockModules = root.__kapiAppMockModules || {};
  root.__kapiAppMockModules.stats = {
    DAY, TOTAL_KINDS, COUNT_KEYS, SECOND_KEYS, RANK_KINDS, SECTIONS, defaultBucket,
    pad, utc, addDays, dayKey, isoWd, tsOf, parseDay, keyFor, parsePeriod, createStatsApi,
  };
})(typeof window !== 'undefined' ? window : globalThis);
