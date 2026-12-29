/* kapi özet uygulaması (app/) görsel kontrol düzeneği: TAMAMEN YAPAY veri, sahte /v1 API.
 * Gerçek kapi/ActivityWatch servisine, kasaya ya da hesaplara hiçbir istek atmaz.
 *
 * Modüller (build.py sırasıyla <script src="/app/mock/mock-*.js"> olarak yükler; Node/Vitest'te yerel dosya okunur):
 *   mock-stats.js    — takvim/dönem matematiği, deterministik PRNG, seri/sıralama/Wrapped/şimdi üreteçleri
 *   mock-discover.js — keşif (continue/calendar/recommendations/similar/follows) ve medya olay detayı
 *   mock-setup.js    — masaüstü ilk açılış kurulum sihirbazı (7.4a/7.4b)
 *   mock-vds.js      — VDS senkronizasyon, eşleşme (K34/K59) ve yerel kopya durumu
 *   mock.js          — ince yönlendirici, güncelleme uçları, fetch sarmalayıcı ve ortak yapılandırma
 *
 * Senaryo (?senaryo=): dolu (varsayılan) | bos | yavas | hata | 202 | kismi | oturumsuz | yerel | kurulum
 * Katalog (uydurma adlar) `window.__KAPI_MOCK_CATALOG` ile gelir (build.py catalog.js yazar).
 * Klasik betik: uygulama modülünden ÖNCE çalışır; test için `createMock(options, root)` dışa verilir. */
(function (root) {
  'use strict';

  const MODULE_FILES = ['mock-stats.js', 'mock-discover.js', 'mock-setup.js', 'mock-vds.js'];
  const SCENARIOS = ['dolu', 'bos', 'yavas', 'hata', '202', 'kismi', 'oturumsuz', 'yerel', 'kurulum'];
  const MANAGEMENT = ['/v1/sources', '/v1/tokens', '/v1/views', '/v1/settings', '/v1/export', '/v1/sync', '/v1/account', '/v1/lock', '/v1/panel'];
  const ALLOWED = {
    '/v1/now': [], '/v1/app/session': [], '/v1/search': ['q', 'kind', 'limit'],
    '/v1/stats/summary': ['period', 'limit', 'device_id', 'compare', 'tz'],
    '/v1/stats/series': ['period', 'start', 'end', 'bucket', 'device_id', 'tz'], '/v1/stats/top': ['kind', 'period', 'start', 'end', 'limit', 'device_id', 'tz'],
    '/v1/summary': ['year', 'month', 'limit', 'device_id', 'tz'], '/v1/discover/continue': ['limit'], '/v1/discover/calendar': ['days'],
    '/v1/discover/recommendations': ['kind', 'tmdb_id', 'limit'], '/v1/discover/similar': ['kind', 'tmdb_id', 'limit'], '/v1/discover/follows': [],
  };
  const CATALOG_KINDS = ['show', 'season', 'episode', 'movie', 'game', 'book', 'artist', 'album', 'track'];
  const RESERVED_MEDIA_IDS = new Set(['events', 'config', 'tmdb', 'igdb']);

  function buildCatalogStore(catalog, empty, tsOf, nowMs, DAY) {
    const items = new Map();
    const children = new Map();
    const seasonEpisodes = new Map();
    const histories = new Map();
    const reviews = [];
    if (empty) return { items, children, seasonEpisodes, histories, reviews };

    const baseUnix = Math.floor(nowMs / 1000) - 86400;
    const norm = s => String(s || '').toLocaleLowerCase('tr-TR');
    const makeHistory = (prefix, count, type, source, title, subtitle, dur) => {
      const list = [];
      for (let i = 0; i < count; i++) {
        list.push({
          id: prefix + '-h' + String(i + 1).padStart(2, '0'),
          type,
          source,
          title,
          subtitle,
          started_at: tsOf(new Date(nowMs - (i + 1) * 3 * DAY)),
          duration_s: dur,
        });
      }
      return list;
    };
    const sumHistory = list => ({
      count: list.length,
      total_seconds: list.reduce((a, e) => a + (e.duration_s || 0), 0),
      first_at: list.length ? list[list.length - 1].started_at : null,
      last_at: list.length ? list[0].started_at : null,
    });
    const addItem = (entry, hist) => {
      histories.set(entry.id, hist);
      items.set(entry.id, Object.assign({
        subtitle: null,
        release_year: null,
        identifiers: [],
        metadata: {},
        children_summary: {},
        history_summary: sumHistory(hist),
        review: null,
        created_at: baseUnix - 86400 * 30,
        updated_at: baseUnix,
      }, entry));
    };

    catalog.movies.forEach((m, idx) => {
      const id = 'cat-movie-' + m.id;
      const tmdbVal = String(8001 + idx);
      const rev = idx === 0 ? {
        kind: 'movie',
        item_key: 'tmdb:' + tmdbVal,
        title: m.title,
        rating: 8,
        body: m.title + ' için yapay değerlendirme: görsel dili güçlü ve sürükleyici.',
        spoiler: false,
        visibility: 'public',
        created_at: '2025-10-15T18:00:00Z',
        updated_at: '2025-10-18T20:00:00Z',
      } : null;
      if (rev) reviews.push(rev);
      addItem({
        id,
        kind: 'movie',
        title: m.title,
        subtitle: String(m.year),
        release_year: m.year,
        identifiers: [{ scheme: 'tmdb', value: tmdbVal }],
        metadata: {
          provider: 'tmdb',
          overview: m.title + ' için yapay katalog özeti: kıyı kasabasında geçen gizemli bir yolculuk.',
          tagline: 'Her iz bir hikâye taşır.',
          genres: ['Drama', 'Gizem'],
          duration_s: m.dur,
          attribution: 'Veri kaynağı: yapay harness kataloğu',
        },
        review: rev,
      }, makeHistory(id, idx === 0 ? 5 : 2, 'watch', 'trakt', m.title, String(m.year), m.dur));
    });

    catalog.shows.forEach((s, idx) => {
      const showId = 'cat-show-' + s.id;
      const tmdbVal = String(7001 + idx);
      const rev = idx === 0 ? {
        kind: 'show',
        item_key: 'tmdb:' + tmdbVal,
        title: s.name,
        rating: 9,
        body: 'Sezon finalindeki beklenmedik dönüş tüm hikâyeyi yeniden çerçeveliyor.',
        spoiler: true,
        visibility: 'private',
        created_at: '2025-10-05T19:00:00Z',
        updated_at: '2025-10-22T21:00:00Z',
      } : null;
      if (rev) reviews.push(rev);
      const seasonNodes = [];
      let totalEps = 0;
      const showHist = [];
      for (let sn = 1; sn <= 2; sn++) {
        const seasonId = 'cat-season-' + s.id + '-' + sn;
        const epNames = sn === 1 ? s.episodes : s.episodes.map(e => e + ' II');
        const epNodes = [];
        const seasonHist = [];
        epNames.forEach((epTitle, ei) => {
          totalEps += 1;
          const epId = 'cat-ep-' + s.id + '-' + sn + '-' + (ei + 1);
          const epHist = makeHistory(epId, 1, 'watch', 'trakt', epTitle, s.name + ' · S0' + sn + 'E0' + (ei + 1), 2700);
          seasonHist.push(...epHist);
          showHist.push(...epHist);
          addItem({
            id: epId,
            kind: 'episode',
            title: epTitle,
            subtitle: s.name + ' · S0' + sn + 'E0' + (ei + 1),
            release_year: 2021 + sn,
            identifiers: [{ scheme: 'tmdb', value: tmdbVal + ':s' + sn + ':e' + (ei + 1) }],
            metadata: {
              provider: 'tmdb',
              overview: epTitle + ' bölümü için yapay özet.',
              duration_s: 2700,
              genres: ['Drama'],
            },
          }, epHist);
          epNodes.push({
            id: epId,
            kind: 'episode',
            title: epTitle,
            subtitle: 'S0' + sn + 'E0' + (ei + 1),
            release_year: 2021 + sn,
            position: ei + 1,
            play_count: epHist.length,
            total_seconds: 2700,
            last_at: epHist[0].started_at,
          });
        });
        children.set(seasonId, epNodes);
        seasonEpisodes.set(showId + ':' + sn, epNodes);
        addItem({
          id: seasonId,
          kind: 'season',
          title: 'Sezon ' + sn,
          subtitle: s.name,
          release_year: 2021 + sn,
          identifiers: [{ scheme: 'tmdb', value: tmdbVal + ':s' + sn }],
          metadata: { provider: 'tmdb', genres: ['Drama'] },
          children_summary: { episode_count: epNodes.length },
        }, seasonHist);
        seasonNodes.push({
          id: seasonId,
          kind: 'season',
          title: 'Sezon ' + sn,
          subtitle: epNodes.length + ' bölüm',
          release_year: 2021 + sn,
          position: sn,
          play_count: seasonHist.length,
          total_seconds: seasonHist.reduce((a, e) => a + (e.duration_s || 0), 0),
          last_at: seasonHist[0] ? seasonHist[0].started_at : null,
        });
      }
      children.set(showId, seasonNodes);
      addItem({
        id: showId,
        kind: 'show',
        title: s.name,
        subtitle: '2 sezon · ' + totalEps + ' bölüm',
        release_year: 2022,
        identifiers: [{ scheme: 'tmdb', value: tmdbVal }, { scheme: 'imdb', value: 'tt000' + tmdbVal }],
        metadata: {
          provider: 'tmdb',
          overview: s.name + ' dizisi için yapay katalog özeti.',
          tagline: 'Sessizliğin ardındaki gerçek.',
          genres: ['Drama', 'Gerilim'],
          attribution: 'Veri kaynağı: yapay harness kataloğu',
        },
        children_summary: { season_count: 2, episode_count: totalEps },
        review: rev,
      }, showHist);
    });

    catalog.games.forEach((g, idx) => {
      const id = 'cat-game-' + g.id;
      addItem({
        id,
        kind: 'game',
        title: g.name,
        subtitle: 'Örnek Stüdyo',
        release_year: 2020 + (idx % 5),
        identifiers: [{ scheme: 'steam', value: String(501 + idx) }],
        metadata: {
          provider: 'igdb',
          developer: 'Örnek Stüdyo',
          platform: 'PC',
          overview: g.name + ' oyunu için yapay katalog özeti.',
          genres: ['Macera', 'Bağımsız'],
        },
      }, makeHistory(id, 3, 'game', 'steam', g.name, 'PC', 5400));
    });

    catalog.books.forEach((b, idx) => {
      const id = 'cat-book-' + b.id;
      addItem({
        id,
        kind: 'book',
        title: b.title,
        subtitle: b.author,
        release_year: 2016 + (idx % 8),
        identifiers: [{ scheme: 'hardcover', value: String(1001 + idx) }],
        metadata: {
          provider: 'hardcover',
          author: b.author,
          overview: b.title + ' kitabı için yapay katalog özeti.',
          genres: ['Edebiyat'],
        },
      }, makeHistory(id, 1, 'read', 'hardcover', b.title, b.author, null));
    });

    const artistMap = new Map();
    const albumMap = new Map();
    catalog.music.forEach((m) => {
      if (!artistMap.has(m.artist)) artistMap.set(m.artist, []);
      if (!albumMap.has(m.artist + '|' + m.album)) albumMap.set(m.artist + '|' + m.album, []);
      albumMap.get(m.artist + '|' + m.album).push(m);
    });
    let aIdx = 0;
    let alIdx = 0;
    for (const [artistName] of artistMap.entries()) {
      aIdx += 1;
      const artistId = 'cat-artist-' + String(aIdx).padStart(2, '0');
      const albumNodes = [];
      const artistHist = [];
      for (const [key, tracks] of albumMap.entries()) {
        const [aName, albumTitle] = key.split('|');
        if (aName !== artistName) continue;
        alIdx += 1;
        const albumId = 'cat-album-' + String(alIdx).padStart(2, '0');
        const trackNodes = [];
        const albumHist = [];
        tracks.forEach((t, ti) => {
          const trackId = 'cat-track-' + t.id;
          const th = makeHistory(trackId, 2, 'listen', 'lastfm', t.track, artistName + ' · ' + albumTitle, t.dur);
          albumHist.push(...th);
          artistHist.push(...th);
          addItem({
            id: trackId,
            kind: 'track',
            title: t.track,
            subtitle: artistName + ' · ' + albumTitle,
            release_year: 2023,
            identifiers: [{ scheme: 'musicbrainz', value: 'mb-' + t.id }],
            metadata: { duration_s: t.dur, artist: artistName, album: albumTitle },
          }, th);
          trackNodes.push({
            id: trackId,
            kind: 'track',
            title: t.track,
            subtitle: artistName,
            release_year: 2023,
            position: ti + 1,
            play_count: th.length,
            total_seconds: t.dur * th.length,
            last_at: th[0].started_at,
          });
        });
        children.set(albumId, trackNodes);
        addItem({
          id: albumId,
          kind: 'album',
          title: albumTitle,
          subtitle: artistName,
          release_year: 2023,
          identifiers: [{ scheme: 'musicbrainz', value: 'mb-alb-' + alIdx }],
          metadata: { artist: artistName },
          children_summary: { track_count: trackNodes.length },
        }, albumHist);
        albumNodes.push({
          id: albumId,
          kind: 'album',
          title: albumTitle,
          subtitle: artistName,
          release_year: 2023,
          position: albumNodes.length + 1,
          play_count: albumHist.length,
          total_seconds: albumHist.reduce((a, e) => a + (e.duration_s || 0), 0),
          last_at: albumHist[0] ? albumHist[0].started_at : null,
        });
      }
      children.set(artistId, albumNodes);
      addItem({
        id: artistId,
        kind: 'artist',
        title: artistName,
        subtitle: albumNodes.length + ' albüm',
        release_year: null,
        identifiers: [{ scheme: 'musicbrainz', value: 'mb-art-' + aIdx }],
        metadata: {},
        children_summary: { album_count: albumNodes.length },
      }, artistHist);
    }

    return { items, children, seasonEpisodes, histories, reviews, norm };
  }

  function ensureModules(scope) {
    const existing = scope.__kapiAppMockModules || root.__kapiAppMockModules;
    if (existing && existing.stats && existing.discover && existing.setup && existing.vds) return existing;
    // Vitest testleri mock.js'i tek başına `?raw` + `new Function('window', src)(scope)` ile çalıştırır.
    const proc = typeof globalThis !== 'undefined' ? globalThis.process : undefined;
    if (proc && typeof proc.getBuiltinModule === 'function') {
      const fs = proc.getBuiltinModule('fs');
      const path = proc.getBuiltinModule('path');
      const cwd = proc.cwd();
      const candidates = [path.join(cwd, 'scripts', 'app-harness'), path.resolve(cwd, '..', 'scripts', 'app-harness')];
      const base = candidates.find(dir => fs.existsSync(path.join(dir, MODULE_FILES[0])));
      if (base) {
        scope.__kapiAppMockModules = scope.__kapiAppMockModules || {};
        for (const file of MODULE_FILES) {
          const code = fs.readFileSync(path.join(base, file), 'utf8');
          new Function('window', code)(scope);
        }
        return scope.__kapiAppMockModules;
      }
    }
    throw new Error('[kapi-app-mock] alt modüller yüklenemedi (mock-stats/discover/setup/vds.js)');
  }

  function createMock(options, scope) {
    options = options || {};
    scope = scope || root;
    const mods = ensureModules(scope);
    const catalog = scope.__KAPI_MOCK_CATALOG;
    if (!catalog) throw new Error('[kapi-app-mock] katalog yok (catalog.js)');

    // URL parametreleri: panel/tests/harness-params.mjs tüm options.<ad> referanslarını burada doğrular.
    let scenario = SCENARIOS.indexOf(options.senaryo) >= 0 ? options.senaryo : 'dolu';
    const empty = scenario === 'bos';
    const withImages = !(options.gorsel === '0' || options.gorsel === 0);
    const wrappedView = options.wrapped === 'kisitli' ? 'kisitli' : 'tam';
    const genreMode = ['var', 'yok', 'hata'].indexOf(options.turler) >= 0 ? options.turler : 'var';
    const updateMode = ['yok', 'var', 'guvenlik', 'hata', 'kapali'].indexOf(options.guncelleme) >= 0 ? options.guncelleme : 'yok';
    const role = options.rol === 'server' ? 'server' : 'desktop';
    const delay = options.gecikme !== undefined && options.gecikme !== '' ? Math.max(0, Math.min(10000, Number(options.gecikme) || 0)) : scenario === 'yavas' ? 1800 : 0;
    const moduleOptions = Object.assign({}, options, {
      asama: options.asama,
      adim: options.adim,
      anahtar: options.anahtar,
      ortam: options.ortam,
      oturum: options.oturum,
      kasa: options.kasa,
      trakt: options.trakt,
      vds: options.vds,
      kopya: options.kopya,
      vdsparola: options.vdsparola,
      katilim: options.katilim,
      relay: options.relay,
    });

    const { DAY, RANK_KINDS, SECTIONS, defaultBucket, pad, utc, addDays, dayKey, isoWd, tsOf, parseDay, parsePeriod, createStatsApi } = mods.stats;
    const nowMs = Date.now();
    const nd = new Date(nowMs);
    const todayStr = dayKey(utc(nd.getFullYear(), nd.getMonth() + 1, nd.getDate()));
    const warn = function () { if (typeof console !== 'undefined') console.warn.apply(console, ['[kapi-app-mock]'].concat([].slice.call(arguments))); };
    const err = (status, code, detail, headers) => ({ status, body: { code, detail }, headers: headers || {} });
    const ok = body => ({ status: 200, body, headers: {} });
    const bad = d => err(400, 'QUERY_INVALID', d || 'geçersiz istek');
    function intParam(sp, name, def, min, max) {
      if (!sp.has(name)) return def; const raw = sp.get(name); if (!/^-?\d+$/.test(raw)) return NaN; const n = Number(raw); return n < min || n > max ? NaN : n;
    }

    const stats = createStatsApi({ catalog, scenario, empty, withImages, wrappedView, genreMode, nowMs, todayStr });
    const discover = mods.discover.createDiscoverApi({ catalog, empty, withImages, nowMs, todayStr, DAY, pad, addDays, dayKey, parseDay, tsOf });
    const catalogStore = buildCatalogStore(catalog, empty, tsOf, nowMs, DAY);
    const vds = mods.vds.createVdsHandler({ options: moduleOptions, scenario, err, ok });
    const setup = mods.setup.createSetupHandler({ options: moduleOptions, nowMs, tsOf, err, ok, vdsHandle: vds.vdsHandle, onDone: () => { scenario = 'dolu'; } });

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

    function compute(path, sp) {
      const mdm = /^\/v1\/media\/events\/([^/]+)\/detail$/.exec(path);
      if (mdm) {
        for (const k of sp.keys()) if (k !== 'scope') return bad('Bilinmeyen sorgu parametresi: ' + k);
        const sc = sp.get('scope');
        if (sc !== null && sc !== 'event' && sc !== 'show') return bad('scope geçersiz');
        if (scenario === 'hata') return err(502, 'UPSTREAM_ERROR', 'Ayrıntılar alınamadı.');
        const detail = discover.mediaEventDetail(decodeURIComponent(mdm[1]), sc || undefined);
        return detail ? ok(detail) : err(404, 'NOT_FOUND', 'bulunamadı');
      }
      if (path === '/v1/search') {
        for (const k of sp.keys()) if (ALLOWED['/v1/search'].indexOf(k) < 0) return bad('Bilinmeyen sorgu parametresi: ' + k);
        const rawQ = sp.get('q');
        if (rawQ === null) return bad('q gerekli');
        const q = rawQ.trim();
        if (!q || q.length > 200 || /[\u0000-\u001f\u007f-\u009f]/.test(q)) return bad('q geçersiz');
        const kind = sp.get('kind');
        if (kind !== null && CATALOG_KINDS.indexOf(kind) < 0) return bad('kind geçersiz');
        const limit = intParam(sp, 'limit', 20, 1, 50);
        if (Number.isNaN(limit)) return bad('limit geçersiz');
        if (scenario === 'hata') return err(503, 'INTERNAL', 'Arama şu anda kullanılamıyor.');
        if (empty) return ok({ query: q, items: [], reviews: [] });
        const needle = catalogStore.norm(q);
        const matchedItems = Array.from(catalogStore.items.values())
          .filter(it => (!kind || it.kind === kind) && (catalogStore.norm(it.title).includes(needle) || catalogStore.norm(it.subtitle).includes(needle)))
          .slice(0, limit)
          .map(it => ({ id: it.id, kind: it.kind, title: it.title, subtitle: it.subtitle, release_year: it.release_year }));
        const matchedReviews = (kind && ['show', 'movie', 'game', 'book'].indexOf(kind) < 0)
          ? []
          : catalogStore.reviews
              .filter(r => (!kind || r.kind === kind) && (catalogStore.norm(r.title).includes(needle) || catalogStore.norm(r.body).includes(needle)))
              .slice(0, limit);
        return ok({ query: q, items: matchedItems, reviews: matchedReviews });
      }
      const catSub = /^\/v1\/media\/([^/]+)\/(children|history)$/.exec(path);
      if (catSub) {
        const rawId = decodeURIComponent(catSub[1]);
        if (RESERVED_MEDIA_IDS.has(rawId)) return null;
        if (!rawId || rawId.length > 200 || /[\s\u0000-\u001f\u007f]/.test(rawId)) return err(404, 'NOT_FOUND', 'bulunamadı');
        if (catSub[2] === 'children') {
          for (const k of sp.keys()) if (k !== 'season') return bad('Bilinmeyen sorgu parametresi: ' + k);
          const season = sp.has('season') ? intParam(sp, 'season', 0, 1, 10000) : null;
          if (season !== null && Number.isNaN(season)) return bad('season geçersiz');
          if (scenario === 'hata') return err(503, 'INTERNAL', 'Alt öğeler alınamadı.');
          if (!catalogStore.items.has(rawId)) return err(404, 'NOT_FOUND', 'bulunamadı');
          const list = season !== null
            ? (catalogStore.seasonEpisodes.get(rawId + ':' + season) || [])
            : (catalogStore.children.get(rawId) || []);
          return ok({ parent_id: rawId, season, items: list });
        }
        for (const k of sp.keys()) if (k !== 'limit' && k !== 'cursor') return bad('Bilinmeyen sorgu parametresi: ' + k);
        const limit = intParam(sp, 'limit', 25, 1, 100);
        if (Number.isNaN(limit)) return bad('limit geçersiz');
        let offset = 0;
        if (sp.has('cursor')) {
          const cur = sp.get('cursor');
          if (!cur || cur.length > 512 || !/^off:(\d+)$/.test(cur)) return bad('cursor geçersiz');
          offset = Number(cur.slice(4));
        }
        if (scenario === 'hata') return err(503, 'INTERNAL', 'Geçmiş alınamadı.');
        if (!catalogStore.items.has(rawId)) return err(404, 'NOT_FOUND', 'bulunamadı');
        const all = catalogStore.histories.get(rawId) || [];
        const slice = all.slice(offset, offset + limit);
        const nextCursor = offset + limit < all.length ? 'off:' + (offset + limit) : null;
        return ok({ media_item_id: rawId, items: slice, next_cursor: nextCursor });
      }
      const catItem = /^\/v1\/media\/([^/]+)$/.exec(path);
      if (catItem) {
        const rawId = decodeURIComponent(catItem[1]);
        if (!RESERVED_MEDIA_IDS.has(rawId)) {
          for (const k of sp.keys()) return bad('Bilinmeyen sorgu parametresi: ' + k);
          if (!rawId || rawId.length > 200 || /[\s\u0000-\u001f\u007f]/.test(rawId)) return err(404, 'NOT_FOUND', 'bulunamadı');
          if (scenario === 'hata') return err(503, 'INTERNAL', 'Öğe alınamadı.');
          const found = catalogStore.items.get(rawId);
          return found ? ok(found) : err(404, 'NOT_FOUND', 'bulunamadı');
        }
      }
      const wm = /^\/v1\/wrapped\/([^/]*)(?:\/(day-parts|busiest-days|genres))?$/.exec(path);
      const allowed = path.indexOf('/v1/stats/detail/') === 0 ? ['period', 'limit', 'device_id', 'compare', 'tz'] : wm ? ['tz'] : ALLOWED[path];
      if (!allowed) return null;
      if (wm) {
        const y = /^\d{4}$/.test(wm[1]) ? Number(wm[1]) : NaN;
        if (!(y >= 1970 && y <= new Date(nowMs).getFullYear())) return err(400, 'BAD_REQUEST', 'Yıl 1970 ile bu yıl arasında olmalı.');
        for (const k of sp.keys()) if (allowed.indexOf(k) < 0) return bad('Bilinmeyen sorgu parametresi: ' + k);
        if (sp.has('tz') && !/^[A-Za-z_]+(\/[A-Za-z_+-]+)*$/.test(sp.get('tz'))) return err(400, 'TIMEZONE_INVALID', 'Bilinmeyen saat dilimi.');
        if (scenario === 'hata') return err(422, 'VALIDATION', 'Hesap bütçesi aşıldı.');
        if (wm[2] === 'genres' && genreMode === 'hata') return err(500, 'INTERNAL', 'Türler hesaplanamadı.');
        if (wm[2] === 'day-parts') return ok(stats.wrappedDayParts(y));
        if (wm[2] === 'busiest-days') return ok(stats.wrappedBusiest(y));
        if (wm[2] === 'genres') return ok(stats.wrappedGenres(y));
        return ok(stats.wrapped(y));
      }
      for (const k of sp.keys()) if (allowed.indexOf(k) < 0) return bad('Bilinmeyen sorgu parametresi: ' + k);
      if (path === '/v1/now') return ok(stats.now());
      if (path === '/v1/app/session') {
        if (scenario === 'oturumsuz') return ok({ authenticated: false, kind: null, locked: false });
        return ok(scenario === 'yerel' ? { authenticated: true, kind: 'local', locked: false, read_only: true } : { authenticated: true, kind: 'owner', locked: false, read_only: false });
      }
      if (path.indexOf('/v1/discover/') === 0) {
        if (path === '/v1/discover/follows') return ok(discover.followList());
        if (scenario === 'hata') return path.indexOf('continue') > 0 ? err(502, 'DISCOVER_UPSTREAM', 'TMDB yanıtı alınamadı.') : err(409, 'TMDB_NOT_CONFIGURED', 'TMDB yapılandırılmamış.');
        if (path.endsWith('/continue')) { const l = intParam(sp, 'limit', 10, 1, 12); return Number.isNaN(l) ? bad() : ok(discover.discoverContinue(l)); }
        if (path.endsWith('/calendar')) { const d = intParam(sp, 'days', 30, 1, 90); return Number.isNaN(d) ? bad() : ok(discover.discoverCalendar(d)); }
        const l = intParam(sp, 'limit', 10, 1, 20); const id = intParam(sp, 'tmdb_id', 0, 1, 2147483647); const kind = sp.get('kind');
        if (Number.isNaN(l) || Number.isNaN(id) || (kind && kind !== 'movie' && kind !== 'show') || (!!kind !== sp.has('tmdb_id'))) return bad();
        if (path.endsWith('/similar') && !kind) return bad();
        return ok(discover.titleList(l, kind, id));
      }
      if (scenario === 'hata') return err(422, 'VALIDATION', 'Sorgu bütçesi aşıldı; tarih aralığını daralt.');
      const maxLimit = path === '/v1/stats/summary' || path === '/v1/summary' ? 20 : 100;
      const limit = intParam(sp, 'limit', 10, 1, maxLimit); if (Number.isNaN(limit)) return bad('limit geçersiz');
      const cmp = sp.get('compare'); if (cmp !== null && ['true', 'false', '1', '0'].indexOf(cmp) < 0) return bad('compare geçersiz');
      const compare = !(cmp === 'false' || cmp === '0');
      if (path === '/v1/summary') { const y = intParam(sp, 'year', NaN, 1970, 9998); const m = intParam(sp, 'month', null, 1, 12); return Number.isNaN(y) || Number.isNaN(m) ? bad() : ok(stats.summaryOld({ year: y, month: m, limit })); }
      if (path === '/v1/stats/summary' || path.indexOf('/v1/stats/detail/') === 0) {
        const p = parsePeriod(sp.get('period')); if (!p) return bad('period geçersiz');
        if (path === '/v1/stats/summary') return ok(stats.statsSummary(p, { limit, compare }));
        const section = path.slice('/v1/stats/detail/'.length); if (!SECTIONS[section]) return err(404, 'NOT_FOUND', 'bulunamadı');
        return ok(stats.statsDetail(section, p, { limit, compare }));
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
        return ok(stats.statsSeries(q));
      }
      if (path === '/v1/stats/top') {
        const kind = sp.get('kind'); if (RANK_KINDS.indexOf(kind) < 0) return bad('kind geçersiz');
        const q = { kind, limit, period: sp.get('period'), start: sp.get('start'), end: sp.get('end') };
        if (q.period && q.period !== 'all' && !parsePeriod(q.period)) return bad('period geçersiz');
        if (!q.period && !(parseDay(q.start || '') && parseDay(q.end || ''))) return bad('period ya da start+end gerekli');
        return ok(stats.statsTop(q));
      }
      return null;
    }

    const jobs = new Map(); let jobSeq = 0;
    const JOBBED = p => p.indexOf('/v1/stats/') === 0 || p === '/v1/summary' || p.indexOf('/v1/wrapped/') === 0;

    function handle(method, url, body) {
      const u = new URL(url, 'http://kapi.test'); const path = u.pathname; const sp = u.searchParams;
      if (scenario === 'kurulum' || setup.isFinished()) { const r = setup.setupHandle(method, path, body); if (r) return r; }
      if (path === '/v1/panel/session' && method === 'GET') return ok({ authenticated: true, locked: false, instance_role: role });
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
      if (scenario !== 'kurulum' && scenario !== 'oturumsuz') { const vr = vds.vdsHandle(method, path, body); if (vr) return vr; }
      if (scenario === 'yerel' && MANAGEMENT.some(m => path === m || path.indexOf(m + '/') === 0)) return err(403, 'PASSWORD_REQUIRED', 'Bu işlem parola ister.');
      if (path === '/v1/update' && method === 'GET') return ok(updateBody());
      if (path === '/v1/update/check' && method === 'POST') {
        if (updateMode === 'kapali') return { status: 409, body: { code: 'UPDATE_DISABLED', detail: 'Otomatik güncelleme denetimi kapalı; önce aç.' }, headers: {} };
        if (updateChecks > 0 && updateMode !== 'hata' && Date.now() - lastCheckAt < 60000) return err(429, 'RATE_LIMITED', 'Çok fazla istek', { 'Retry-After': String(Math.max(1, 60 - Math.floor((Date.now() - lastCheckAt) / 1000))) });
        updateChecks++; lastCheckAt = Date.now(); updateCheckedAt = Math.floor(lastCheckAt / 1000);
        return ok(updateBody());
      }
      const fm = /^\/v1\/discover\/follows\/([^/]+)\/([^/]+)$/.exec(path);
      if (fm && (method === 'PUT' || method === 'DELETE')) {
        if (sp.keys().next().done === false) return bad('Bilinmeyen sorgu parametresi');
        const id = /^\d{1,10}$/.test(fm[2]) ? Number(fm[2]) : NaN;
        if ((fm[1] !== 'movie' && fm[1] !== 'show') || !(id >= 1 && id <= 2147483647)) return err(404, 'NOT_FOUND', 'bulunamadı');
        if (scenario === 'hata') return err(502, 'DISCOVER_UPSTREAM', 'Kaydedilemedi.');
        if (method === 'PUT') discover.follow(fm[1], id); else discover.unfollow(fm[1], id);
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

  const params = new URLSearchParams(root.location.search);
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
