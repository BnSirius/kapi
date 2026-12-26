/* kapi özet uygulaması mock — keşif (devam, takvim, öneri, benzer, takip) ve medya olay detayı. */
(function (root) {
  'use strict';

  function baseMetadata(overrides) {
    return Object.assign({
      provider: null,
      overview: null,
      show_overview: null,
      tagline: null,
      episode_name: null,
      season: null,
      episode: null,
      release_year: null,
      developer: null,
      genres: [],
      duration_s: null,
      seasons_count: null,
      episodes_count: null,
      author: null,
      platform: null,
      attribution: 'Veri kaynağı: yapay harness kataloğu',
    }, overrides);
  }

  function createDiscoverApi(ctx) {
    const { catalog, empty, withImages, nowMs, todayStr, DAY, pad, addDays, dayKey, parseDay, tsOf } = ctx;
    const posterRef = id => '/' + String(id).replace(/\W/g, '') + '.jpg';
    const follows = new Map();
    const muted = new Set();
    let followSeq = 0;

    const followKey = (kind, id) => kind + ':' + id;
    const nameOf = (kind, id) => {
      const s = kind === 'show' ? catalog.shows.find(x => 7000 + Number(x.id.slice(1)) === id) : null;
      if (s) return s.name;
      const r = catalog.recommendations.find(x => x.tmdb_id === id && x.kind === kind);
      return r ? r.title : null;
    };
    const follow = (kind, id) => {
      follows.set(followKey(kind, id), { kind, tmdb_id: id, name: nameOf(kind, id), seq: followSeq++ });
      muted.delete(followKey(kind, id));
    };
    const unfollow = (kind, id) => {
      follows.delete(followKey(kind, id));
      if (kind === 'show') muted.add(followKey('show', id));
    };
    if (!empty) {
      const first = catalog.recommendations.find(r => r.kind === 'movie');
      if (first) follow('movie', first.tmdb_id);
    }

    const showRef = s => {
      const id = 7000 + Number(s.id.slice(1));
      return {
        followed: follows.has(followKey('show', id)),
        image_event: withImages ? s.id : null,
        name: s.name,
        poster_path: withImages ? posterRef(s.id) : null,
        tmdb_id: id,
      };
    };

    function discoverContinue(limit) {
      if (empty) return { enriched: true, items: [] };
      const items = catalog.shows.slice(0, limit).map((s, i) => ({
        last_watched: { episode: 1 + (i % 3), season: 1, watched_at: tsOf(new Date(nowMs - (i + 1) * 2 * DAY)) },
        next: i === 3 ? { air_date: dayKey(addDays(parseDay(todayStr), 3)), episode: 1, season: 2 } : { air_date: null, episode: 2 + (i % 3), season: 1 },
        show: showRef(s),
        state: i === 3 ? 'upcoming' : 'ready',
      }));
      return { enriched: true, items };
    }

    function discoverCalendar(days) {
      const from = parseDay(todayStr);
      const to = addDays(from, days);
      const episodes = empty ? [] : catalog.shows.map((s, i) => ({
        air_date: dayKey(addDays(from, 1 + i * 3)),
        episode: 3 + i,
        episode_name: i % 2 ? null : s.episodes[0],
        kind: 'episode',
        season: 1 + (i % 2),
        show: showRef(s),
      })).filter(x => !muted.has(followKey('show', x.show.tmdb_id)));
      const movies = Array.from(follows.values()).filter(f => f.kind === 'movie').sort((a, b) => a.seq - b.seq).map((f, i) => ({
        air_date: dayKey(addDays(from, 5 + i * 4)),
        kind: 'movie',
        movie: {
          followed: true,
          image_event: null,
          name: f.name || 'TMDB #' + f.tmdb_id,
          poster_path: withImages ? '/mv' + pad(f.tmdb_id % 100) + '.jpg' : null,
          tmdb_id: f.tmdb_id,
        },
      }));
      const items = episodes.concat(movies).filter(x => x.air_date < dayKey(to)).sort((a, b) => (a.air_date < b.air_date ? -1 : a.air_date > b.air_date ? 1 : 0));
      return { from: dayKey(from), items, partial: false, to: dayKey(to) };
    }

    function followList() {
      const items = Array.from(follows.values()).sort((a, b) => b.seq - a.seq).map(f => {
        const s = f.kind === 'show' ? catalog.shows.find(x => 7000 + Number(x.id.slice(1)) === f.tmdb_id) : null;
        return {
          added_at: tsOf(new Date(nowMs - 3600000 + f.seq * 1000)),
          image_event: s && withImages ? s.id : null,
          kind: f.kind,
          name: f.name,
          poster_path: withImages ? posterRef(f.kind + f.tmdb_id) : null,
          tmdb_id: f.tmdb_id,
        };
      });
      return { enriched: true, items };
    }

    function titleList(limit, kind, id) {
      if (empty) return { results: [], seed: null };
      const results = catalog.recommendations.slice(0, limit).map((r, i) => ({
        genres: r.genres.slice(0, 3),
        kind: r.kind,
        overview: r.overview.slice(0, 240),
        poster_path: i === 5 || !withImages ? null : '/rec' + pad(i + 1) + '.jpg',
        title: r.title,
        tmdb_id: r.tmdb_id,
        year: r.year,
        followed: follows.has(followKey(r.kind, r.tmdb_id)),
      }));
      const seed = id ? { kind, title: kind === 'show' ? catalog.shows[0].name : catalog.movies[0].title, tmdb_id: id } : { kind: 'show', title: catalog.shows[1].name, tmdb_id: 7002 };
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
          metadata: baseMetadata({
            provider: 'tmdb',
            overview: m.title + ' için yapay özet: kıyı kasabasında kesişen hikâyeleri ve sessiz bir gizemi takip eder.',
            tagline: 'Her yolculuk geride bir iz bırakır.',
            release_year: m.year,
            genres: ['Drama', 'Gizem'],
            duration_s: m.dur,
          }),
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
        const showOverview = s.name + ' dizisi için yapay özet: küçük bir topluluğun sakladığı sırlar açığa çıkar.';
        return {
          event_id: eventId,
          media_type: isEpisode ? 'episode' : 'show',
          title: isEpisode ? epName : s.name,
          subtitle: isEpisode ? s.name + ' · S01E01' : '1 sezon · ' + s.episodes.length + ' bölüm',
          image_event: s.id,
          tmdb_id: tmdbId,
          metadata: baseMetadata({
            provider: 'tmdb',
            overview: isEpisode ? epName + ' bölümü için yapay özet: ilk ipucu ortaya çıktığında dengeler değişir.' : showOverview,
            show_overview: isEpisode ? showOverview : null,
            tagline: 'Sessizliğin ardındaki gerçek.',
            episode_name: isEpisode ? epName : null,
            season: isEpisode ? 1 : null,
            episode: isEpisode ? 1 : null,
            release_year: 2022 + (n % 3),
            genres: ['Drama', 'Gerilim'],
            duration_s: isEpisode ? 2700 : null,
            seasons_count: isEpisode ? null : 1,
            episodes_count: isEpisode ? null : s.episodes.length,
          }),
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
          metadata: baseMetadata({
            provider: 'igdb',
            overview: g.name + ' için yapay özet: keşif, atmosfer ve taktiksel bulmacaları bir araya getirir.',
            release_year: 2020 + (n % 5),
            developer: 'Örnek Stüdyo',
            genres: ['Macera', 'Bağımsız'],
            platform: 'PC',
          }),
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
          metadata: baseMetadata({
            provider: 'hardcover',
            overview: b.title + ' için yapay özet: zaman, hafıza ve yolculuk üzerine sakin bir roman.',
            release_year: 2016 + (n % 8),
            genres: ['Edebiyat'],
            author: b.author,
          }),
          history: {
            count: 1,
            total_seconds: null,
            first_at: '2025-10-14T16:00:00Z',
            last_at: '2025-10-14T16:00:00Z',
            recent: [{ at: '2025-10-14T16:00:00Z', duration_s: null, label: 'Bitirildi' }],
          },
          review_target: { kind: 'book', item_key: 'hc:' + (1000 + n), title: b.title },
          review: null,
        };
      }
      return null;
    }

    return { follow, unfollow, discoverContinue, discoverCalendar, followList, titleList, mediaEventDetail };
  }

  root.__kapiAppMockModules = root.__kapiAppMockModules || {};
  root.__kapiAppMockModules.discover = { baseMetadata, createDiscoverApi };
})(typeof window !== 'undefined' ? window : globalThis);
