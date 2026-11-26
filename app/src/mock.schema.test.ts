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
interface Mock { request(url: string, init?: { method?: string }): Promise<MockResult> }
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

const specKey = (path: string) => (path.startsWith('/v1/stats/detail/') ? '/v1/stats/detail/{section}' : path.startsWith('/v1/wrapped/') ? '/v1/wrapped/{year}' : path);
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
    '/v1/discover/recommendations', '/v1/discover/recommendations?kind=show&tmdb_id=7002&limit=5', '/v1/discover/similar?kind=movie&tmdb_id=9001');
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
