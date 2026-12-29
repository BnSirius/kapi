// Harness mock'unun (scripts/app-harness/mock.js) yanıtlarını spec/openapi/kapi.json şemalarına karşı denetler.
import { describe, expect, it } from 'vitest';
import catalogJson from '../../scripts/app-harness/catalog.json';
import mockSource from '../../scripts/app-harness/mock.js?raw';
import specSource from '../../spec/openapi/kapi.json?raw';

type Json = null | boolean | number | string | Json[] | { [k: string]: Json };
type Schema = { [k: string]: any };

const spec = JSON.parse(specSource) as Schema;
const catalog = catalogJson as unknown as Json;

interface MockResult { status: number; body: Json; headers: Record<string, string> }
interface Mock { request(url: string, init?: { method?: string; body?: string }): Promise<MockResult> }
const create = (options: Record<string, string> = {}): Mock => {
  const scope: Record<string, unknown> = { __KAPI_MOCK_CATALOG: catalog };
  // Betiği sahte `window` ile çalıştır: fetch sarmalamaz, yalnız createMock'u dışa verir.
  new Function('window', mockSource)(scope);
  return (scope.__kapiAppMock as { createMock(o: object, s: object): Mock }).createMock(options, scope);
};

// ---- minimal JSON şema denetleyicisi (kapi.json'un kullandığı alt küme) -------------------------
function resolve(ref: string): Schema {
  let node: Schema = spec;
  for (const part of ref.replace(/^#\//, '').split('/')) node = node[part];
  return node;
}
function typeOf(v: Json): string {
  if (v === null) return 'null';
  if (Array.isArray(v)) return 'array';
  if (Number.isInteger(v)) return 'integer';
  return typeof v;
}
function validate(schema: Schema, v: Json, path: string, errors: string[]): void {
  if (schema.$ref) return validate(resolve(schema.$ref), v, path, errors);
  if (schema.anyOf || schema.oneOf) {
    const alts = (schema.anyOf ?? schema.oneOf) as Schema[];
    const ok = alts.some((a) => { const e: string[] = []; validate(a, v, path, e); return e.length === 0; });
    if (!ok) errors.push(`${path}: hiçbir alternatife uymuyor`);
    return;
  }
  if ('const' in schema && v !== schema.const) errors.push(`${path}: const ${schema.const}`);
  if (schema.enum && !schema.enum.includes(v)) errors.push(`${path}: enum dışı ${JSON.stringify(v)}`);
  if (schema.type) {
    const types = Array.isArray(schema.type) ? schema.type : [schema.type];
    const t = typeOf(v);
    if (!types.includes(t) && !(t === 'integer' && types.includes('number'))) {
      errors.push(`${path}: tür ${t}, beklenen ${types.join('|')}`);
      return;
    }
  }
  if (typeof v === 'string') {
    if (schema.pattern && !new RegExp(schema.pattern).test(v)) errors.push(`${path}: desen ${schema.pattern} (${v})`);
    if (schema.minLength !== undefined && v.length < schema.minLength) errors.push(`${path}: çok kısa`);
    if (schema.maxLength !== undefined && v.length > schema.maxLength) errors.push(`${path}: çok uzun`);
  }
  if (typeof v === 'number') {
    if (schema.minimum !== undefined && v < schema.minimum) errors.push(`${path}: < min`);
    if (schema.maximum !== undefined && v > schema.maximum) errors.push(`${path}: > max`);
  }
  if (Array.isArray(v)) {
    if (schema.maxItems !== undefined && v.length > schema.maxItems) errors.push(`${path}: çok öğe`);
    if (schema.items) v.forEach((x, i) => validate(schema.items, x, `${path}[${i}]`, errors));
  } else if (v && typeof v === 'object') {
    const obj = v as { [k: string]: Json };
    for (const r of schema.required ?? []) if (!(r in obj)) errors.push(`${path}: zorunlu alan yok: ${r}`);
    const props = schema.properties ?? {};
    for (const [k, x] of Object.entries(obj)) {
      if (k in props) validate(props[k], x, `${path}.${k}`, errors);
      else if (schema.additionalProperties === false) errors.push(`${path}: bilinmeyen alan ${k}`);
      else if (schema.additionalProperties && typeof schema.additionalProperties === 'object') validate(schema.additionalProperties, x, `${path}.${k}`, errors);
    }
  }
}

const specKey = (path: string) => {
  if (path.startsWith('/v1/stats/detail/')) return '/v1/stats/detail/{section}';
  if (path.startsWith('/v1/wrapped/')) return '/v1/wrapped/{year}';
  if (/^\/v1\/media\/(?!events\/|config$|tmdb\/|igdb\/)[^/]+\/children$/.test(path)) return '/v1/media/{id}/children';
  if (/^\/v1\/media\/(?!events\/|config$|tmdb\/|igdb\/)[^/]+\/history$/.test(path)) return '/v1/media/{id}/history';
  if (/^\/v1\/media\/(?!events\/|config$|tmdb\/|igdb\/)[^/]+$/.test(path)) return '/v1/media/{id}';
  return path;
};
function responseSchema(path: string, status: number): Schema {
  const key = specKey(path);
  return spec.paths[key].get.responses[String(status)].content['application/json'].schema;
}
function errorSchema(path: string, status: number): Schema {
  const key = specKey(path);
  const r = spec.paths[key]?.get.responses[String(status)];
  return r?.$ref ? resolve(r.$ref).content['application/json'].schema : spec.components.schemas.Error;
}

async function check(mock: Mock, url: string, expectStatus = 200): Promise<Json> {
  const res = await mock.request(url);
  const path = url.split('?')[0]!;
  expect(res.status, url).toBe(expectStatus);
  const errors: string[] = [];
  validate(expectStatus === 200 ? responseSchema(path, 200) : errorSchema(path, expectStatus), res.body, '$', errors);
  expect(errors, `${url}\n${errors.join('\n')}`).toEqual([]);
  return res.body;
}

const KINDS = ['tracks', 'artists', 'albums', 'movies', 'shows', 'episodes', 'books', 'games', 'achievements', 'apps', 'domains', 'devices', 'tasks', 'projects'];
const SECTIONS = ['music', 'watch', 'games', 'books', 'usage', 'work'];
const PERIODS = ['2025', '2025-11', '2025-W47', '2025-11-19'];

function urls(): string[] {
  const out = ['/v1/now', '/v1/app/session', '/v1/summary?year=2025&month=11', '/v1/summary?year=2025&limit=3'];
  for (const p of PERIODS) out.push(`/v1/stats/summary?period=${p}`, `/v1/stats/summary?period=${p}&compare=false&limit=3`);
  for (const s of SECTIONS) for (const p of PERIODS) out.push(`/v1/stats/detail/${s}?period=${p}`);
  out.push('/v1/stats/series?period=2025-11-19', '/v1/stats/series?period=2025&bucket=day', 
    '/v1/stats/series?start=2025-10-27&end=2025-11-24&bucket=week', '/v1/stats/series?start=2025-01-01&end=2025-12-01&bucket=month',
    '/v1/stats/series?start=2025-11-01&end=2025-11-09&bucket=hour');
  for (const k of KINDS) out.push(`/v1/stats/top?kind=${k}&period=2025-11`, `/v1/stats/top?kind=${k}&period=all&limit=100`, `/v1/stats/top?kind=${k}&start=2025-11-01&end=2025-11-08`);
  out.push('/v1/discover/continue', '/v1/discover/continue?limit=3', '/v1/discover/calendar', '/v1/discover/calendar?days=90',
    '/v1/discover/recommendations', '/v1/discover/recommendations?kind=show&tmdb_id=7002&limit=5', '/v1/discover/similar?kind=movie&tmdb_id=9001', '/v1/discover/follows');
  out.push('/v1/wrapped/2023', '/v1/wrapped/2024', '/v1/wrapped/2025', `/v1/wrapped/${new Date().getFullYear()}`, '/v1/wrapped/2025?tz=Europe/Istanbul');
  return out;
}

describe.each(['dolu', 'bos', 'kismi', 'yavas'])('mock şemaya uyar (%s)', (senaryo) => {
  const mock = create({ senaryo, gecikme: '0', gorsel: senaryo === 'yavas' ? '0' : '1' });
  it.each(urls())('%s', async (url) => {
    await check(mock, url);
  });
});

describe('mock içerik tutarlılığı', () => {
  const mock = create();
  it('toplamlar, seri ve sıralamalar aynı modelden gelir', async () => {
    const s = (await check(mock, '/v1/stats/summary?period=2025-11&limit=20')) as Schema;
    expect(s.totals.listen.count).toBeGreaterThan(0);
    const seriesListen = s.series.reduce((a: number, r: Schema) => a + r.counts.listen, 0);
    expect(seriesListen).toBe(s.totals.listen.count);
    const trackSum = s.rankings.tracks.reduce((a: number, r: Schema) => a + r.count, 0);
    expect(trackSum).toBe(s.totals.listen.count);
    expect(s.series).toHaveLength(30);
    expect(s.period).toMatchObject({ kind: 'month', key: '2025-11', bucket: 'day', timezone: 'UTC', start: '2025-11-01T00:00:00Z', end: '2025-12-01T00:00:00Z' });
    expect(s.comparison.period.key).toBe('2025-10');
    const sorted = [...s.rankings.tracks].sort((a: Schema, b: Schema) => b.count - a.count);
    expect(s.rankings.tracks.map((r: Schema) => r.count)).toEqual(sorted.map((r: Schema) => r.count));
  });
  it('compare=false karşılaştırmayı null yapar', async () => {
    const s = (await check(mock, '/v1/stats/summary?period=2025-11&compare=false')) as Schema;
    expect(s.comparison).toBeNull();
  });
  it('saatlik gün serisi 24 kova ve gün toplamını korur', async () => {
    const s = (await check(mock, '/v1/stats/summary?period=2025-11-19')) as Schema;
    expect(s.series).toHaveLength(24);
    expect(s.series[13].key).toBe('2025-11-19T13');
    const total = s.series.reduce((a: number, r: Schema) => a + r.seconds.app, 0);
    expect(total).toBe(s.usage.app);
  });
  it('yıl özeti ay kovaları, hafta 53 olan yıl desteklenir', async () => {
    const y = (await check(mock, '/v1/stats/summary?period=2025')) as Schema;
    expect(y.series).toHaveLength(12);
    expect(y.series[0].key).toBe('2025-01');
    await check(mock, '/v1/stats/summary?period=2026-W53');
  });
  it('top toplamı ve devices', async () => {
    const t = (await check(mock, '/v1/stats/top?kind=artists&period=2025-11')) as Schema;
    expect(t.total).toEqual({ unit: 'count', value: expect.any(Number) });
    expect(t.items.length).toBeGreaterThan(0);
    const d = (await check(mock, '/v1/stats/top?kind=devices&period=2025-11')) as Schema;
    expect(d.total.unit).toBe('seconds');
    expect(d.items[0].id).toMatch(/^d0/);
  });
  it('görsel olay kimliği image_event olarak varsayılan gelir; gorsel=0 çıkarır; id yalnız tasks/projects/devices', async () => {
    const withImg = (await check(mock, '/v1/stats/top?kind=tracks&period=2025-11')) as Schema;
    expect(withImg.items[0].image_event).toMatch(/^m\d\d$/);
    expect(withImg.items[0]).not.toHaveProperty('id');
    const plain = (await check(create({ gorsel: '0' }), '/v1/stats/top?kind=tracks&period=2025-11')) as Schema;
    expect(plain.items[0]).not.toHaveProperty('image_event');
    const tasks = (await check(mock, '/v1/stats/top?kind=tasks&period=2025-11')) as Schema;
    expect(tasks.items[0]).not.toHaveProperty('image_event');
    expect(tasks.items[0].id).toBeTruthy();
    const old = (await check(mock, '/v1/summary?year=2025&month=11')) as Schema;
    expect(JSON.stringify(old)).not.toContain('image_event');
  });
  it('şimdi: dolu senaryoda dört yuva, bosta hepsi null', async () => {
    const n = (await check(mock, '/v1/now')) as Schema;
    expect(n.listening && n.watching && n.app && n.game).toBeTruthy();
    const e = (await check(create({ senaryo: 'bos' }), '/v1/now')) as Schema;
    expect([e.listening, e.watching, e.app, e.game]).toEqual([null, null, null, null]);
  });
  it('bos senaryo gerçekten boştur', async () => {
    const s = (await check(create({ senaryo: 'bos' }), '/v1/stats/summary?period=2025-11')) as Schema;
    expect(s.totals.listen.count).toBe(0);
    expect(s.rankings.tracks).toEqual([]);
    expect(s.series.every((r: Schema) => r.counts.listen === 0)).toBe(true);
  });
  it('bilinmeyen parametre ve geçersiz değerler 400 QUERY_INVALID', async () => {
    for (const u of ['/v1/stats/summary?period=2025-13', '/v1/stats/summary?period=2025-11&view=x', '/v1/stats/summary', '/v1/stats/top?kind=x&period=2025',
      '/v1/stats/series?start=2025-01-01&end=2026-12-31&bucket=day', '/v1/stats/series?start=2025-11-02&end=2025-11-30&bucket=week', '/v1/discover/similar']) {
      const r = await mock.request(u);
      expect(r.status, u).toBe(400);
      expect((r.body as Schema).code).toBe('QUERY_INVALID');
    }
    expect((await mock.request('/v1/stats/detail/yok?period=2025')).status).toBe(404);
  });
});

describe('güncelleme durumu (7.5c)', () => {
  const body = async (mock: Mock, url: string, init?: { method?: string }, status = 200): Promise<Json> => {
    const res = await mock.request(url, init);
    expect(res.status, url).toBe(status);
    return res.body;
  };
  it.each(['yok', 'var', 'guvenlik', 'hata', 'kapali'])('GET /v1/update şemaya uyar (%s)', async (mode) => {
    const errors: string[] = [];
    validate(responseSchema('/v1/update', 200), await body(create({ gecikme: '0', guncelleme: mode }), '/v1/update'), '$', errors);
    expect(errors).toEqual([]);
  });
  it('POST /v1/update/check aynı gövdeyi döner; ikinci çağrı 429 + Retry-After; kapalıyken 409', async () => {
    const mock = create({ gecikme: '0', guncelleme: 'var' });
    const first = (await body(mock, '/v1/update/check', { method: 'POST' })) as Schema;
    const errors: string[] = [];
    validate(spec.paths['/v1/update/check'].post.responses['200'].content['application/json'].schema, first, '$', errors);
    expect(errors).toEqual([]);
    expect(first).toMatchObject({ update_available: true, latest: '0.2.0', security: false });
    const limited = await mock.request('/v1/update/check', { method: 'POST' });
    expect(limited.status).toBe(429);
    expect(Number(limited.headers['Retry-After'])).toBeGreaterThan(0);
    const off = await mock.request('/v1/update/check', { method: 'POST' });
    expect(off.status).toBe(429);
    const disabled = await create({ gecikme: '0', guncelleme: 'kapali' }).request('/v1/update/check', { method: 'POST' });
    expect(disabled.status).toBe(409);
    expect((disabled.body as Schema).code).toBe('UPDATE_DISABLED');
  });
  it('güvenlik sürümü security: true taşır', async () => {
    expect(((await body(create({ gecikme: '0', guncelleme: 'guvenlik' }), '/v1/update')) as Schema).security).toBe(true);
  });
});

describe('takip listesi (7.2)', () => {
  const write = async (mock: Mock, method: 'PUT' | 'DELETE', url: string, status = 200): Promise<Json> => {
    const res = await mock.request(url, { method });
    expect(res.status, `${method} ${url}`).toBe(status);
    if (status === 200) {
      const errors: string[] = [];
      validate(resolve('#/components/schemas/FollowState'), res.body, '$', errors);
      expect(errors, errors.join('\n')).toEqual([]);
    }
    return res.body;
  };
  it('PUT/DELETE şemaya uyar; takvim, öneri ve liste aynı durumu görür', async () => {
    const mock = create();
    // film başlangıçta takipte: takvimde film satırı ve listede bir kayıt
    const cal0 = (await check(mock, '/v1/discover/calendar')) as Schema;
    expect(cal0.items.some((i: Schema) => i.kind === 'movie' && i.movie.followed === true)).toBe(true);
    expect(cal0.items.some((i: Schema) => i.kind === 'episode')).toBe(true);
    const list0 = (await check(mock, '/v1/discover/follows')) as Schema;
    expect(list0.items.map((i: Schema) => [i.kind, i.tmdb_id])).toEqual([['movie', 9001]]);
    // yeni dizi: öneride followed true, listede en yeni önde
    expect(await write(mock, 'PUT', '/v1/discover/follows/show/9002')).toEqual({ followed: true, kind: 'show', tmdb_id: 9002 });
    const recs = (await check(mock, '/v1/discover/recommendations')) as Schema;
    expect(recs.results.find((r: Schema) => r.tmdb_id === 9002).followed).toBe(true);
    const list1 = (await check(mock, '/v1/discover/follows')) as Schema;
    expect(list1.items.map((i: Schema) => i.tmdb_id)).toEqual([9002, 9001]);
    expect(list1.items[0].name).toBe('Demirci Kızı');
    // geçmişten gelen dizi bırakılınca takvimden düşer; yeniden takip edince döner
    const showId = (cal0.items.find((i: Schema) => i.kind === 'episode') as Schema).show.tmdb_id as number;
    await write(mock, 'DELETE', `/v1/discover/follows/show/${showId}`);
    const cal1 = (await check(mock, '/v1/discover/calendar')) as Schema;
    expect(cal1.items.some((i: Schema) => i.kind === 'episode' && i.show.tmdb_id === showId)).toBe(false);
    await write(mock, 'PUT', `/v1/discover/follows/show/${showId}`);
    const cal2 = (await check(mock, '/v1/discover/calendar')) as Schema;
    expect(cal2.items.find((i: Schema) => i.kind === 'episode' && i.show.tmdb_id === showId).show.followed).toBe(true);
    // film bırakılınca takvimden ve listeden gider
    await write(mock, 'DELETE', '/v1/discover/follows/movie/9001');
    const cal3 = (await check(mock, '/v1/discover/calendar')) as Schema;
    expect(cal3.items.some((i: Schema) => i.kind === 'movie')).toBe(false);
  });
  it('geçersiz tür/kimlik 404, sorgu 400; yerel oturum yazabilir; bos senaryoda liste boş', async () => {
    const mock = create();
    for (const u of ['/v1/discover/follows/anime/1', '/v1/discover/follows/show/0', '/v1/discover/follows/show/abc', '/v1/discover/follows/show/99999999999']) await write(mock, 'PUT', u, 404);
    await write(mock, 'PUT', '/v1/discover/follows/show/1?x=1', 400);
    await write(create({ senaryo: 'yerel' }), 'PUT', '/v1/discover/follows/show/9002');
    expect(await check(create({ senaryo: 'bos' }), '/v1/discover/follows')).toEqual({ enriched: true, items: [] });
  });
  it('gorsel=0: poster_path null (afiş istenmez)', async () => {
    const mock = create({ gorsel: '0' });
    const cal = (await check(mock, '/v1/discover/calendar')) as Schema;
    expect(cal.items.every((i: Schema) => (i.kind === 'movie' ? i.movie : i.show).poster_path === null)).toBe(true);
    const list = (await check(mock, '/v1/discover/follows')) as Schema;
    expect(list.items.every((i: Schema) => i.poster_path === null && i.image_event === null)).toBe(true);
  });
});

describe('Wrapped (/v1/wrapped/{year})', () => {
  const thisYear = new Date().getFullYear();
  it.each(['tam', 'kisitli'])('görünüm %s şemaya uyar', async (wrapped) => {
    const mock = create({ wrapped });
    for (const y of [2023, 2024, 2025, thisYear]) await check(mock, `/v1/wrapped/${y}`);
  });
  it('geçmiş yıl tam, içinde bulunulan yıl kısmi (through tam dakika), 2024 öncesi boş', async () => {
    const mock = create();
    const past = (await check(mock, '/v1/wrapped/2025')) as Schema;
    expect([past.partial, past.through]).toEqual([false, null]);
    expect(past.period).toMatchObject({ kind: 'year', key: '2025', bucket: 'day', start: '2025-01-01T00:00:00Z', end: '2026-01-01T00:00:00Z' });
    expect(past.music.total.count).toBeGreaterThan(0);
    expect(past.music.total.duration_s).toBeNull();
    expect(past.music.top_tracks.every((r: Schema) => r.seconds === null)).toBe(true);
    expect(past.music.top_tracks.length).toBeLessThanOrEqual(5);
    expect(past.usage.top_apps.every((r: Schema) => !('image_event' in r))).toBe(true);
    expect(past.games.total.estimated_count).toBeGreaterThan(0);
    const now = (await check(mock, `/v1/wrapped/${thisYear}`)) as Schema;
    expect(now.partial).toBe(true);
    expect(now.through).toMatch(/:00Z$/);
    const old = (await check(mock, '/v1/wrapped/2023')) as Schema;
    expect(old.music.total.count).toBe(0);
    expect([old.music.busiest_day, old.music.longest_streak]).toEqual([null, null]);
  });
  it('kısıtlı görünüm: müzik ve kullanım null, başarım null', async () => {
    const w = (await check(create({ wrapped: 'kisitli' }), '/v1/wrapped/2025')) as Schema;
    expect([w.music, w.usage, w.games.achievements]).toEqual([null, null, null]);
    expect(w.watch).not.toBeNull();
  });
  it('geçersiz yıl 400 BAD_REQUEST, bilinmeyen parametre 400 QUERY_INVALID, hata senaryosu 422', async () => {
    const mock = create();
    for (const u of [`/v1/wrapped/${thisYear + 1}`, '/v1/wrapped/1969', '/v1/wrapped/26', '/v1/wrapped/abcd']) {
      const body = (await check(mock, u, 400)) as Schema;
      expect(body.code, u).toBe('BAD_REQUEST');
    }
    expect(((await check(mock, '/v1/wrapped/2025?period=2025', 400)) as Schema).code).toBe('QUERY_INVALID');
    await check(create({ senaryo: 'hata' }), '/v1/wrapped/2025', 422);
  });
  it('202: iş kuyruğu, yoklamada sonuç', async () => {
    const mock = create({ senaryo: '202' });
    const first = await mock.request('/v1/wrapped/2025');
    expect(first.status).toBe(202);
    const id = (first.body as { job_id: string }).job_id;
    let last = first;
    for (let i = 0; i < 5 && last.status === 202; i++) last = await mock.request(`/v1/summary/jobs/${id}`);
    expect(last.status).toBe(200);
    const errors: string[] = [];
    validate(responseSchema('/v1/wrapped/2025', 200), last.body, '$', errors);
    expect(errors).toEqual([]);
  });
});

describe('oturum ve salt okuma', () => {
  it('sahip oturumu read_only:false, yerel oturum local + read_only:true, oturumsuzda read_only yok', async () => {
    expect(await check(create(), '/v1/app/session')).toEqual({ authenticated: true, kind: 'owner', locked: false, read_only: false });
    expect(await check(create({ senaryo: 'yerel' }), '/v1/app/session')).toEqual({ authenticated: true, kind: 'local', locked: false, read_only: true });
    expect(await check(create({ senaryo: 'oturumsuz' }), '/v1/app/session')).toEqual({ authenticated: false, kind: null, locked: false });
  });
  it('yerel oturumda yönetim uçları 403 PASSWORD_REQUIRED (Error şeması); okuma uçları açık', async () => {
    const mock = create({ senaryo: 'yerel' });
    for (const u of ['/v1/sources', '/v1/tokens', '/v1/settings', '/v1/export/json', '/v1/sync/status', '/v1/account/password']) {
      const r = await mock.request(u);
      expect(r.status, u).toBe(403);
      const errors: string[] = [];
      validate(spec.components.schemas.Error, r.body, '$', errors);
      expect(errors).toEqual([]);
      expect((r.body as Schema).code).toBe('PASSWORD_REQUIRED');
    }
    await check(mock, '/v1/now');
    await check(mock, '/v1/wrapped/2025');
  });
});

describe('hata ve 202 senaryoları', () => {
  it('hata: stats 422, keşif 409/502; gövde Error şemasına uyar', async () => {
    const mock = create({ senaryo: 'hata' });
    await check(mock, '/v1/stats/summary?period=2025-11', 422);
    await check(mock, '/v1/discover/calendar', 409);
    await check(mock, '/v1/discover/continue', 502);
    await check(mock, '/v1/now');
  });
  it('202: önce iş kimliği, birkaç yoklamadan sonra asıl sonuç', async () => {
    const mock = create({ senaryo: '202' });
    const first = await mock.request('/v1/stats/summary?period=2025-11');
    expect(first.status).toBe(202);
    const pending: string[] = [];
    validate(spec.components.schemas.JobPending, first.body, '$', pending);
    expect(pending).toEqual([]);
    const id = (first.body as { job_id: string }).job_id;
    const polls: number[] = [];
    let last: MockResult = first;
    for (let i = 0; i < 5 && last.status === 202; i++) {
      last = await mock.request(`/v1/summary/jobs/${id}`);
      polls.push(last.status);
    }
    expect(polls).toEqual([202, 202, 200]);
    const errors: string[] = [];
    validate(responseSchema('/v1/stats/summary', 200), last.body, '$', errors);
    expect(errors).toEqual([]);
    expect((await mock.request(`/v1/summary/jobs/${id}`)).status).toBe(404);
    expect((await mock.request('/v1/summary/jobs/yok', { method: 'DELETE' })).status).toBe(404);
  });
  it('202: iptal (DELETE) 204 döner', async () => {
    const mock = create({ senaryo: '202' });
    const id = ((await mock.request('/v1/stats/top?kind=tracks&period=2025')).body as { job_id: string }).job_id;
    expect((await mock.request(`/v1/summary/jobs/${id}`, { method: 'DELETE' })).status).toBe(204);
  });
  it('oturumsuz: /v1/* 401, oturum authenticated:false', async () => {
    const mock = create({ senaryo: 'oturumsuz' });
    expect((await mock.request('/v1/now')).status).toBe(401);
    expect(((await mock.request('/v1/app/session')).body as Schema).authenticated).toBe(false);
  });
});

// ---- kurulum sihirbazı (7.4b) mock'u: her yanıt spec/openapi/kapi.json şemasına uyar ----------------------------------------
const lower = (m: string) => m.toLowerCase();
async function call(mock: Mock, method: string, url: string, body?: unknown, expectStatus = 200): Promise<Json> {
  const res = await mock.request(url, { method, body: body === undefined ? undefined : JSON.stringify(body) });
  expect(res.status, `${method} ${url}: ${JSON.stringify(res.body)}`).toBe(expectStatus);
  const path = url.split('?')[0]!.replace(/^\/v1\/sources\/(?!trakt\/auth)[^/]+(\/test)?$/, (_m, t: string | undefined) => `/v1/sources/{name}${t ?? ''}`);
  const op = spec.paths[path]?.[lower(method)];
  expect(op, `${method} ${path} spec'te yok`).toBeTruthy();
  const response = op.responses[String(expectStatus)];
  const schema = expectStatus < 300 ? response?.content?.['application/json']?.schema : spec.components.schemas.Error;
  if (expectStatus === 204) return res.body;
  expect(schema, `${method} ${path} ${expectStatus} şeması`).toBeTruthy();
  const errors: string[] = [];
  validate(schema, res.body, '$', errors);
  expect(errors, `${method} ${url}\n${errors.join('\n')}`).toEqual([]);
  return res.body;
}
const k = (options: Record<string, string> = {}) => create({ senaryo: 'kurulum', gecikme: '0', ...options });

describe('kurulum senaryosu', () => {
  it('oturum kind:"setup"; aşama devam ekranında locked:true; oturum=yok authenticated:false', async () => {
    expect(await call(k(), 'GET', '/v1/app/session')).toEqual({ authenticated: true, kind: 'setup', locked: false, read_only: false });
    expect(((await call(k({ asama: 'resume' }), 'GET', '/v1/app/session')) as Schema).locked).toBe(true);
    expect(((await call(k({ oturum: 'yok' }), 'GET', '/v1/app/session')) as Schema).authenticated).toBe(false);
  });

  it('sıfırdan tam akış: her yanıt şemaya uyar, sunucu kuralları (kısa parola, FIELD_UNKNOWN, aşama) işler', async () => {
    const m = k();
    expect(await call(m, 'GET', '/v1/setup')).toEqual({ code_active: false, mode: 'app', setup_required: true, stage: 'fresh' });
    await call(m, 'GET', '/v1/setup/environment');
    // aşama fresh: kasa uçları 409 SETUP_STAGE, diğer uçlar 503 SETUP_REQUIRED
    await call(m, 'POST', '/v1/setup/device-key', undefined, 409);
    await call(m, 'GET', '/v1/sources', undefined, 503);
    await call(m, 'POST', '/v1/setup', { password: 'kisa' }, 400);
    await call(m, 'POST', '/v1/setup', { password: 'yeterince-uzun-parola', code: 'x' }, 400);
    await call(m, 'POST', '/v1/setup', { password: 'yeterince-uzun-parola', timezone: 'Mars!!' }, 400);
    const made = (await call(m, 'POST', '/v1/setup', { password: 'yeterince-uzun-parola', device_name: 'Masaüstü', timezone: 'Europe/Istanbul' })) as Schema;
    expect(typeof made.recovery_key).toBe('string');
    await call(m, 'POST', '/v1/setup', { password: 'yeterince-uzun-parola' }, 404);
    expect(await call(m, 'GET', '/v1/setup/wizard')).toEqual({ step: 'recovery', recovery_ack: false, skipped: [] });
    await call(m, 'PUT', '/v1/setup/wizard', { recovery_ack: false }, 400);
    await call(m, 'PUT', '/v1/setup/wizard', { step: 'yok' }, 400);
    await call(m, 'PUT', '/v1/setup/wizard', { recovery_ack: true, step: 'device_key' });
    expect(await call(m, 'POST', '/v1/setup/device-key')).toEqual({ enrolled: true });
    // dar küme: kaynak, medya, ayar, cihaz; dışı 403 PASSWORD_REQUIRED
    await call(m, 'GET', '/v1/sources');
    await call(m, 'GET', '/v1/now', undefined, 403);
    await call(m, 'GET', '/v1/sources/lastfm');
    await call(m, 'GET', '/v1/media/config');
    await call(m, 'GET', '/v1/settings');
    await call(m, 'GET', '/v1/device');
    await call(m, 'PUT', '/v1/device', { name: 'Dizüstü' });
    await call(m, 'PUT', '/v1/settings', { timezone: 'Europe/Istanbul' });
    const done = await call(m, 'POST', '/v1/setup/finish', {});
    expect(done).toEqual({ finished: true, device_key: true });
  });

  it('anahtar zinciri: yok 409, zaman 504, ikinci denemede çalışır; bitirmek için onay ister', async () => {
    const none = k({ asama: 'wizard', adim: 'device_key', anahtar: 'yok' });
    expect(((await call(none, 'GET', '/v1/setup/environment')) as Schema).keyring).toEqual({ available: false });
    expect(((await call(none, 'POST', '/v1/setup/device-key', undefined, 409)) as Schema).code).toBe('SETUP_KEYRING_UNAVAILABLE');
    expect(((await call(none, 'POST', '/v1/setup/finish', {}, 409)) as Schema).code).toBe('SETUP_NEEDS_DEVICE_KEY_ACK');
    await call(none, 'POST', '/v1/setup/finish', { ack_no_device_key: true });
    expect(((await call(k({ asama: 'wizard', anahtar: 'zaman' }), 'POST', '/v1/setup/device-key', undefined, 504)) as Schema).code).toBe('SETUP_KEYRING_TIMEOUT');
    const second = k({ asama: 'wizard', anahtar: 'ikinci' });
    await call(second, 'POST', '/v1/setup/device-key', undefined, 409);
    await call(second, 'POST', '/v1/setup/device-key');
  });

  it('devam: resume parolayı ister (yanlis 401), onaysız anahtar yenilenir; onaylıysa null; wizard aşamasında anahtar yenileme', async () => {
    const fresh = k({ asama: 'resume' });
    await call(fresh, 'POST', '/v1/setup/resume', { password: 'yanlis' }, 401);
    expect(((await call(fresh, 'POST', '/v1/setup/resume', { password: 'dogru-parola-12' })) as Schema).recovery_key).toEqual(expect.any(String));
    await call(fresh, 'POST', '/v1/setup/resume', { password: 'dogru-parola-12' }, 409);
    const acked = k({ asama: 'resume', adim: 'sources' });
    expect(await call(acked, 'POST', '/v1/setup/resume', { password: 'dogru-parola-12' })).toEqual({ recovery_key: null });
    expect(await call(acked, 'GET', '/v1/setup/wizard')).toEqual({ step: 'sources', recovery_ack: true, skipped: [] });
    const open = k({ asama: 'wizard' });
    await call(open, 'POST', '/v1/account/recovery-key', { password: 'yanlis' }, 400);
    expect(((await call(open, 'POST', '/v1/account/recovery-key', { password: 'dogru-parola-12' })) as Schema).recovery_key).toEqual(expect.any(String));
  });

  it('kaynaklar: liste, kaydet, test sonuçları (altı biçim), müzik tek seçim, geçmiş kuralları, Trakt cihaz akışı, TMDB', async () => {
    const m = k({ asama: 'wizard', adim: 'sources' });
    const list = (await call(m, 'GET', '/v1/sources')) as Schema[];
    expect(list.map((x) => x.name)).toEqual(['lastfm', 'listenbrainz', 'maloja', 'koito', 'trakt', 'steam', 'hardcover', 'activitywatch', 'superproductivity']);
    // test sonuçları her kaynak türü için şemaya uyar
    await call(m, 'POST', '/v1/sources/lastfm/test', { username: 'ornek', api_key: 'a'.repeat(32) });
    const bad = (await call(m, 'POST', '/v1/sources/lastfm/test', { username: 'hatali', api_key: 'a'.repeat(32) })) as Schema;
    expect(bad).toMatchObject({ ok: false, reason: 'lastfm_user_not_found' });
    for (const n of ['listenbrainz', 'maloja', 'koito', 'steam', 'hardcover', 'activitywatch', 'superproductivity', 'trakt']) await call(m, 'POST', `/v1/sources/${n}/test`);
    await call(m, 'POST', '/v1/sources/lastfm/test', { evil: 1 }, 400);
    // müzik tek seçim
    await call(m, 'PUT', '/v1/sources/lastfm', { enabled: true, username: 'ornek', api_key: 'a'.repeat(32), backfill_on_first_enable: 'days', backfill_days: 365 });
    expect(((await call(m, 'GET', '/v1/sources/lastfm')) as Schema).settings).toMatchObject({ enabled: true, api_key_set: true, username: 'ornek' });
    await call(m, 'PUT', '/v1/sources/listenbrainz', { enabled: true, username: 'x' }, 400);
    await call(m, 'PUT', '/v1/sources/listenbrainz', { enabled: true, username: 'x', replace_music_source: true });
    expect(((await call(m, 'GET', '/v1/sources')) as Schema[]).filter((x) => x.enabled).map((x) => x.name)).toEqual(['listenbrainz']);
    // geçmiş kuralları
    await call(m, 'PUT', '/v1/sources/activitywatch', { enabled: true, backfill_on_first_enable: 'all' });
    await call(m, 'PUT', '/v1/sources/activitywatch', { enabled: true, backfill_on_first_enable: 'days', backfill_days: 91 }, 400);
    await call(m, 'PUT', '/v1/sources/trakt', { enabled: true, client_id: 'c', backfill_on_first_enable: 'previous_source' }, 400);
    await call(m, 'PUT', '/v1/sources/trakt', { enabled: true, client_id: 'c', backfill_on_first_enable: 'all' });
    await call(m, 'PUT', '/v1/sources/yok', { enabled: true }, 404);
    // Trakt cihaz akışı: pending → connected
    expect(await call(m, 'POST', '/v1/sources/trakt/auth')).toMatchObject({ user_code: expect.any(String), verification_url: 'https://trakt.tv/activate' });
    const states: string[] = [];
    for (let i = 0; i < 3; i++) states.push(((await call(m, 'GET', '/v1/sources/trakt/auth')) as Schema).state);
    expect(states).toEqual(['pending', 'connected', 'connected']);
    const denied = k({ asama: 'wizard', trakt: 'reddedildi' });
    await call(denied, 'POST', '/v1/sources/trakt/auth');
    await call(denied, 'GET', '/v1/sources/trakt/auth');
    expect(await call(denied, 'GET', '/v1/sources/trakt/auth')).toEqual({ reason: 'trakt_auth_denied', state: 'expired' });
    // TMDB
    expect(((await call(m, 'POST', '/v1/media/tmdb/test')) as Schema).ok).toBe(false);
    await call(m, 'PUT', '/v1/media/config', { tmdb_enabled: true, tmdb_token: 'tk', music_enabled: false, user_agent: '' });
    expect(((await call(m, 'POST', '/v1/media/tmdb/test')) as Schema).ok).toBe(true);
    expect(((await call(m, 'GET', '/v1/media/config')) as Schema)).toMatchObject({ tmdb_enabled: true, tmdb_token_set: true });
  });

  it('ortam=bos: AW/SP kurulu görünmez ve denetim başarısız; ortam=tam: pencere + AFK izleyicisi var', async () => {
    const empty = k({ asama: 'wizard', ortam: 'bos' });
    expect(await call(empty, 'GET', '/v1/setup/environment')).toMatchObject({ activitywatch: { installed_hint: false }, superproductivity: { installed_hint: false } });
    expect(await call(empty, 'POST', '/v1/sources/activitywatch/test')).toMatchObject({ ok: false, reason: 'aw_unreachable' });
    const full = k({ asama: 'wizard' });
    expect(await call(full, 'POST', '/v1/sources/activitywatch/test')).toMatchObject({ ok: true, watchers: { window: true, afk: true } });
    expect(await call(full, 'POST', '/v1/sources/superproductivity/test')).toMatchObject({ ok: false, reason: 'superproductivity_auth_required' });
    expect(await call(full, 'POST', '/v1/sources/superproductivity/test', { token: 't' })).toMatchObject({ ok: true });
  });

  it('kasa=hata: kurulum 500 SETUP_FAILED, kasa oluşmaz', async () => {
    const m = k({ kasa: 'hata' });
    expect(((await call(m, 'POST', '/v1/setup', { password: 'yeterince-uzun-parola' }, 500)) as Schema).code).toBe('SETUP_FAILED');
    expect(((await call(m, 'GET', '/v1/setup')) as Schema).stage).toBe('fresh');
  });
});

describe('VDS sayfası uçları (K34)', () => {
  const schemaOk = (name: string, body: Json) => {
    const errors: string[] = [];
    validate(spec.components.schemas[name], body, '$', errors);
    expect(errors, errors.join('\n')).toEqual([]);
  };
  const call = async (mock: Mock, method: string, url: string, body?: unknown) => mock.request(url, { method, body: body === undefined ? undefined : JSON.stringify(body) });

  it.each(['local', 'pairing', 'vds'])('GET /v1/vds şemaya uyar (%s)', async (vds) => {
    await check(create({ vds, kopya: 'var' }), '/v1/vds');
    await check(create({ vds, kopya: 'var' }), '/v1/vds/read-mode');
  });

  it('katılım akışı, adres, okuma biçimi ve kopya silme şemaya uyar; tekrar silme sıfır döner', async () => {
    const mock = create();
    const j = await call(mock, 'POST', '/v1/sync/join', { invite: 'x', fingerprint: 'abcd' });
    expect(j.status).toBe(200);
    schemaOk('SyncJoinStarted', j.body);
    expect((await call(mock, 'POST', '/v1/sync/join-confirm', { offer: 'x' })).status).toBe(200);
    schemaOk('SyncJoined', (await call(mock, 'POST', '/v1/sync/join-finish', { complete: 'x' })).body);
    const t = await call(mock, 'PUT', '/v1/sync/push-target', { url: 'https://vds.example.test' });
    schemaOk('SyncPushTarget', t.body);
    expect(((await mock.request('/v1/vds')).body as Schema).mode).toBe('vds');
    schemaOk('VdsReadMode', (await call(mock, 'PUT', '/v1/vds/read-mode', { read_mode: 'full' })).body);
    expect((await call(mock, 'DELETE', '/v1/vds/copy')).status).toBe(409);
    await call(mock, 'PUT', '/v1/vds/read-mode', { read_mode: 'cache' });
    const kopya = create({ vds: 'vds', kopya: 'var' });
    const d = await call(kopya, 'DELETE', '/v1/vds/copy');
    schemaOk('VdsCopyRemoved', d.body);
    expect(((await call(kopya, 'DELETE', '/v1/vds/copy')).body as Schema).events_removed).toBe(0);
  });

  it('parola gereken kipte yazmalar 403 PASSWORD_REQUIRED; panel girişinden sonra açılır', async () => {
    const mock = create({ senaryo: 'yerel', vds: 'vds' });
    const r = await call(mock, 'PUT', '/v1/vds/read-mode', { read_mode: 'full' });
    expect(r.status).toBe(403);
    expect((r.body as Schema).code).toBe('PASSWORD_REQUIRED');
    expect((await call(mock, 'POST', '/v1/panel/login', { password: 'yanlis' })).status).toBe(401);
    expect((await call(mock, 'POST', '/v1/panel/login', { password: 'dogru' })).status).toBe(204);
    expect((await call(mock, 'PUT', '/v1/vds/read-mode', { read_mode: 'full' })).status).toBe(200);
  });
});

describe('birleşik medya kataloğu ve yerel arama (/v1/search, /v1/media/{id}*)', () => {
  it('dolu senaryoda 4 uç spec/openapi/kapi.json şemalarına uyar', async () => {
    const mock = create({ senaryo: 'dolu', gecikme: '0' });
    const searchAll = (await check(mock, '/v1/search?q=k')) as Schema;
    expect(searchAll.items.length).toBeGreaterThan(0);
    await check(mock, '/v1/search?q=k&kind=movie&limit=5');
    await check(mock, '/v1/search?q=mavi&kind=artist');

    const movie = (await check(mock, '/v1/media/cat-movie-w01')) as Schema;
    expect(movie.kind).toBe('movie');
    expect(movie.identifiers[0].scheme).toBe('tmdb');

    const show = (await check(mock, '/v1/media/cat-show-s01')) as Schema;
    expect(show.children_summary.season_count).toBe(2);
    expect(show.review).not.toBeNull();

    const seasons = (await check(mock, '/v1/media/cat-show-s01/children')) as Schema;
    expect(seasons.season).toBeNull();
    expect(seasons.items).toHaveLength(2);

    const eps1 = (await check(mock, '/v1/media/cat-show-s01/children?season=1')) as Schema;
    expect(eps1.season).toBe(1);
    expect(eps1.items.length).toBeGreaterThan(0);

    const eps2 = (await check(mock, '/v1/media/cat-show-s01/children?season=2')) as Schema;
    expect(eps2.season).toBe(2);
    expect(eps2.items.length).toBeGreaterThan(0);

    const artistKids = (await check(mock, '/v1/media/cat-artist-01/children')) as Schema;
    expect(artistKids.items.length).toBeGreaterThan(0);

    const h1 = (await check(mock, '/v1/media/cat-movie-w01/history?limit=2')) as Schema;
    expect(h1.items).toHaveLength(2);
    expect(h1.next_cursor).toBeTruthy();

    const h2 = (await check(mock, `/v1/media/cat-movie-w01/history?limit=2&cursor=${encodeURIComponent(h1.next_cursor)}`)) as Schema;
    expect(h2.items.length).toBeGreaterThan(0);
    expect(h2.items[0].id).not.toBe(h1.items[0].id);
  });

  it('bos senaryo boş sonuç ve 404 döner; geçersiz sorgular 400 QUERY_INVALID', async () => {
    const empty = create({ senaryo: 'bos', gecikme: '0' });
    expect(await check(empty, '/v1/search?q=test')).toEqual({ query: 'test', items: [], reviews: [] });
    expect((await empty.request('/v1/media/cat-movie-w01')).status).toBe(404);

    const mock = create({ senaryo: 'dolu', gecikme: '0' });
    for (const u of [
      '/v1/search',
      '/v1/search?q=',
      '/v1/search?q=test&unknown=1',
      '/v1/search?q=test&kind=invalid',
      '/v1/search?q=test&limit=99',
      '/v1/media/cat-show-s01?foo=bar',
      '/v1/media/cat-show-s01/children?season=0',
      '/v1/media/cat-show-s01/children?extra=1',
      '/v1/media/cat-movie-w01/history?limit=500',
      '/v1/media/cat-movie-w01/history?cursor=bad-cursor',
    ]) {
      const r = await mock.request(u);
      expect(r.status, u).toBe(400);
      expect((r.body as Schema).code, u).toBe('QUERY_INVALID');
    }
    expect((await mock.request('/v1/media/yok-boyle-bir-oge')).status).toBe(404);
    expect((await mock.request('/v1/media/yok-boyle-bir-oge/children')).status).toBe(404);
    expect((await mock.request('/v1/media/yok-boyle-bir-oge/history')).status).toBe(404);
  });
});
