import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { buildUrl, getJson, getReadState, readMetaOf, resetReadState, setUnauthorizedHandler, subscribeReadState, timing, writeJson } from './client';
import { ApiError, describeError, isVdsUnavailable } from './errors';
import { getVdsReadMode, setVdsReadMode } from './setup';

const json = (status: number, body: unknown, headers: Record<string, string> = {}) =>
  new Response(status === 204 ? null : JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json', ...headers } });

const saved = { ...timing };
let fetchMock: ReturnType<typeof vi.fn>;
let onUnauthorized: ReturnType<typeof vi.fn>;
let restoreHandler: () => void;

beforeEach(() => {
  Object.assign(timing, { pollInitialMs: 1, pollMaxMs: 2, retryDefaultMs: 1, pollTimeoutMs: 5000 });
  fetchMock = vi.fn();
  vi.stubGlobal('fetch', fetchMock);
  onUnauthorized = vi.fn();
  const prev = setUnauthorizedHandler(onUnauthorized as () => void);
  restoreHandler = () => void setUnauthorizedHandler(prev);
});

afterEach(() => {
  Object.assign(timing, saved);
  vi.unstubAllGlobals();
  restoreHandler();
  document.cookie = 'kapi_app_csrf=; max-age=0';
  document.cookie = 'kapi_csrf=; max-age=0';
});

describe('202 bildirimi', () => {
  it('onPending iş kimliğiyle çağrılır; sonuç 200 gövdesidir', async () => {
    fetchMock
      .mockResolvedValueOnce(json(202, { status: 'pending', job_id: 'j1' }))
      .mockResolvedValueOnce(json(202, { status: 'pending', job_id: 'j1' }))
      .mockResolvedValueOnce(json(200, { year: 2025 }));
    const onPending = vi.fn();
    await expect(getJson('/v1/wrapped/2025', { onPending })).resolves.toEqual({ year: 2025 });
    expect(onPending).toHaveBeenCalledTimes(1);
    expect(onPending).toHaveBeenCalledWith('j1');
  });
  it('200 hemen gelirse onPending çağrılmaz', async () => {
    fetchMock.mockResolvedValueOnce(json(200, { ok: true }));
    const onPending = vi.fn();
    await getJson('/v1/wrapped/2025', { onPending });
    expect(onPending).not.toHaveBeenCalled();
  });
});

describe('writeJson (takip listesi, 7.2)', () => {
  it('PUT: CSRF başlığı ve JSON gövde; gövdesiz PUT içerik türü göndermez', async () => {
    document.cookie = 'kapi_app_csrf=tok9';
    fetchMock.mockImplementation(() => Promise.resolve(json(200, { followed: true, kind: 'show', tmdb_id: 7 })));
    await expect(writeJson('PUT', '/v1/discover/follows/show/7', { body: { title: 'Dizi' } })).resolves.toEqual({ followed: true, kind: 'show', tmdb_id: 7 });
    const [url, init] = fetchMock.mock.calls[0] as [string, RequestInit];
    expect(url).toBe('/v1/discover/follows/show/7');
    expect(init.method).toBe('PUT');
    expect(init.body).toBe('{"title":"Dizi"}');
    expect(init.headers).toMatchObject({ 'X-Kapi-CSRF': 'tok9', 'Content-Type': 'application/json' });
    await writeJson('PUT', '/v1/discover/follows/show/7');
    const [, bare] = fetchMock.mock.calls[1] as [string, RequestInit];
    expect(bare.body).toBeUndefined();
    expect(bare.headers).not.toHaveProperty('Content-Type');
  });
  it('DELETE gövdesizdir; 403 ApiError olarak yükselir ve 401 gibi yönlendirmez', async () => {
    fetchMock.mockResolvedValueOnce(json(200, { followed: false, kind: 'movie', tmdb_id: 3 }));
    await writeJson('DELETE', '/v1/discover/follows/movie/3');
    const [, init] = fetchMock.mock.calls[0] as [string, RequestInit];
    expect(init.method).toBe('DELETE');
    expect(init.body).toBeUndefined();
    fetchMock.mockResolvedValueOnce(json(403, { code: 'FORBIDDEN', detail: 'x' }));
    await expect(writeJson('PUT', '/v1/discover/follows/movie/3')).rejects.toMatchObject({ status: 403 });
    expect(onUnauthorized).not.toHaveBeenCalled();
  });
});

describe('buildUrl', () => {
  it('boş değerleri atar', () => {
    expect(buildUrl('/v1/x', { a: 1, b: undefined, c: null, d: '', e: 'ş ö' })).toBe('/v1/x?a=1&e=%C5%9F+%C3%B6');
    expect(buildUrl('/v1/x')).toBe('/v1/x');
    expect(buildUrl('/v1/x', { a: undefined })).toBe('/v1/x');
  });
});

describe('getJson', () => {
  it('çerez kimliğiyle (same-origin) JSON okur', async () => {
    fetchMock.mockResolvedValueOnce(json(200, { ok: 1 }));
    await expect(getJson('/v1/now', { query: { period: '2026-11' } })).resolves.toEqual({ ok: 1 });
    const [url, init] = fetchMock.mock.calls[0] as [string, RequestInit];
    expect(url).toBe('/v1/now?period=2026-11');
    expect(init.credentials).toBe('same-origin');
    expect(init.redirect).toBe('error');
    expect(init.method).toBe('GET');
  });

  it('401 yanıtında giriş yönlendirmesini çağırır ve tipli hata atar', async () => {
    fetchMock.mockResolvedValueOnce(json(401, { code: 'UNAUTHORIZED', detail: 'yetkisiz erişim' }));
    const err = await getJson('/v1/now').catch((e: unknown) => e);
    expect(onUnauthorized).toHaveBeenCalledTimes(1);
    expect(err).toBeInstanceOf(ApiError);
    expect(err).toMatchObject({ status: 401, code: 'UNAUTHORIZED' });
  });

  it('hata gövdesini ({detail, code}) ayrıştırır', async () => {
    fetchMock.mockResolvedValueOnce(json(422, { code: 'VALIDATION', detail: 'Sorgu bütçesi aşıldı; tarih aralığını daralt.' }));
    const err = (await getJson('/v1/stats/summary').catch((e: unknown) => e)) as ApiError;
    expect(err.status).toBe(422);
    expect(err.code).toBe('VALIDATION');
    expect(err.message).toBe('Sorgu bütçesi aşıldı; tarih aralığını daralt.');
    expect(describeError(err)).toMatch(/özeti hazırlanamadı/);
    expect(onUnauthorized).not.toHaveBeenCalled();
  });

  it('JSON olmayan hata gövdesinde de ApiError üretir', async () => {
    fetchMock.mockResolvedValueOnce(new Response('<html>', { status: 502 }));
    const err = (await getJson('/v1/discover/continue').catch((e: unknown) => e)) as ApiError;
    expect(err).toMatchObject({ status: 502, code: '' });
  });

  it('ağ hatasını status 0 ile bildirir', async () => {
    fetchMock.mockRejectedValueOnce(new TypeError('Failed to fetch'));
    const err = (await getJson('/v1/now').catch((e: unknown) => e)) as ApiError;
    expect(err.isNetwork).toBe(true);
    expect(describeError(err)).toMatch(/ulaşılamadı/);
  });

  it('429 sonrası Retry-After kadar bekleyip yeniden dener', async () => {
    fetchMock
      .mockResolvedValueOnce(json(429, { code: 'RATE_LIMITED', detail: 'x' }, { 'Retry-After': '0' }))
      .mockResolvedValueOnce(json(200, { ok: 2 }));
    await expect(getJson('/v1/stats/top')).resolves.toEqual({ ok: 2 });
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  describe('202 iş modeli', () => {
    it('iş bitene kadar /v1/summary/jobs/{id} yoklar', async () => {
      fetchMock
        .mockResolvedValueOnce(json(202, { status: 'pending', job_id: 'job-1' }))
        .mockResolvedValueOnce(json(202, { status: 'pending', job_id: 'job-1' }))
        .mockResolvedValueOnce(json(202, { status: 'pending', job_id: 'job-1' }))
        .mockResolvedValueOnce(json(200, { done: true }));
      await expect(getJson('/v1/stats/summary', { query: { period: '2026' } })).resolves.toEqual({ done: true });
      const urls = fetchMock.mock.calls.map((c) => c[0] as string);
      expect(urls).toEqual(['/v1/stats/summary?period=2026', '/v1/summary/jobs/job-1', '/v1/summary/jobs/job-1', '/v1/summary/jobs/job-1']);
    });

    it('409 (iş eskidi) olunca isteği yeniden başlatır', async () => {
      fetchMock
        .mockResolvedValueOnce(json(202, { status: 'pending', job_id: 'a' }))
        .mockResolvedValueOnce(json(409, { code: 'CONFLICT', detail: 'eski' }))
        .mockResolvedValueOnce(json(202, { status: 'pending', job_id: 'b' }))
        .mockResolvedValueOnce(json(200, { done: 'b' }));
      await expect(getJson('/v1/stats/summary')).resolves.toEqual({ done: 'b' });
      expect(fetchMock).toHaveBeenCalledTimes(4);
    });

    it('yeniden başlatma sınırında 409 hatası verir', async () => {
      for (let i = 0; i < timing.maxJobRestarts + 1; i++) {
        fetchMock
          .mockResolvedValueOnce(json(202, { status: 'pending', job_id: `j${i}` }))
          .mockResolvedValueOnce(json(409, { code: 'CONFLICT', detail: 'eski' }));
      }
      const err = (await getJson('/v1/stats/summary').catch((e: unknown) => e)) as ApiError;
      expect(err.status).toBe(409);
    });

    it('üst sınırı aşarsa 408 verir ve işi iptal eder', async () => {
      timing.pollTimeoutMs = 0;
      fetchMock
        .mockResolvedValueOnce(json(202, { status: 'pending', job_id: 'slow' }))
        .mockResolvedValueOnce(json(202, { status: 'pending', job_id: 'slow' }))
        .mockResolvedValue(json(204, null));
      const err = (await getJson('/v1/stats/summary').catch((e: unknown) => e)) as ApiError;
      expect(err).toMatchObject({ status: 408, code: 'JOB_TIMEOUT' });
      await vi.waitFor(() => expect(fetchMock.mock.calls.some((c) => (c[1] as RequestInit).method === 'DELETE')).toBe(true));
    });

    it('AbortSignal ile iptalde bekleyen işi CSRF başlığıyla siler', async () => {
      document.cookie = 'kapi_app_csrf=tok123';
      const ctrl = new AbortController();
      fetchMock.mockImplementation((_url: string, init: RequestInit) => {
        if (init.method === 'DELETE') return Promise.resolve(json(204, null));
        return Promise.resolve(json(202, { status: 'pending', job_id: 'zzz' }));
      });
      timing.pollInitialMs = 20;
      const p = getJson('/v1/stats/summary', { signal: ctrl.signal });
      setTimeout(() => ctrl.abort(), 5);
      await expect(p).rejects.toMatchObject({ name: 'AbortError' });
      await vi.waitFor(() => {
        const del = fetchMock.mock.calls.find((c) => (c[1] as RequestInit).method === 'DELETE');
        expect(del?.[0]).toBe('/v1/summary/jobs/zzz');
        expect((del?.[1] as RequestInit).headers).toMatchObject({ 'X-Kapi-CSRF': 'tok123' });
      });
    });
  });
});

describe('K31 önbellek kipi: kaynak ve eskimiş işareti', () => {
  beforeEach(() => resetReadState());
  it('readMetaOf başlıkları okur; başlık yoksa yerel', () => {
    expect(readMetaOf(new Response('{}'))).toEqual({ source: null, staleAt: null });
    expect(readMetaOf(new Response('{}', { headers: { 'X-Kapi-Source': 'vds' } }))).toEqual({ source: 'vds', staleAt: null });
    expect(readMetaOf(new Response('{}', { headers: { 'X-Kapi-Source': 'cache', 'X-Kapi-Stale': '2026-11-15T12:30:00.000000Z' } }))).toEqual({
      source: 'cache',
      staleAt: '2026-11-15T12:30:00.000000Z',
    });
    expect(readMetaOf(new Response('{}', { headers: { 'X-Kapi-Source': 'baska' } })).source).toBeNull();
  });
  it('onMeta eskimiş kopyayı bildirir; genel durum eskimişi tutar, taze okuma temizler', async () => {
    const seen = vi.fn();
    const changed = vi.fn();
    const off = subscribeReadState(changed);
    fetchMock.mockResolvedValueOnce(json(200, { a: 1 }, { 'X-Kapi-Source': 'cache', 'X-Kapi-Stale': '2026-11-15T12:30:00.000000Z' }));
    await getJson('/v1/stats/summary', { onMeta: seen });
    expect(seen).toHaveBeenCalledWith({ source: 'cache', staleAt: '2026-11-15T12:30:00.000000Z' });
    expect(getReadState().staleAt).toBe('2026-11-15T12:30:00.000000Z');
    expect(changed).toHaveBeenCalledTimes(1);
    fetchMock.mockResolvedValueOnce(json(200, { a: 1 }, { 'X-Kapi-Source': 'vds' }));
    await getJson('/v1/stats/summary');
    expect(getReadState().staleAt).toBeNull();
    expect(changed).toHaveBeenCalledTimes(2);
    // yerel yanıt (başlıksız) durumu değiştirmez
    fetchMock.mockResolvedValueOnce(json(200, { a: 1 }));
    await getJson('/v1/now');
    expect(changed).toHaveBeenCalledTimes(2);
    off();
  });
  it('202 sonrası yoklamanın yanıtı kaynağı bildirir', async () => {
    const seen = vi.fn();
    fetchMock
      .mockResolvedValueOnce(json(202, { status: 'pending', job_id: 'j1' }, { 'X-Kapi-Source': 'vds' }))
      .mockResolvedValueOnce(json(200, { year: 2025 }, { 'X-Kapi-Source': 'cache', 'X-Kapi-Stale': '2026-11-15T12:30:00.000000Z' }));
    await getJson('/v1/wrapped/2025', { onMeta: seen });
    expect(seen).toHaveBeenCalledTimes(1);
    expect(seen.mock.calls[0]?.[0]).toMatchObject({ source: 'cache' });
  });
  it('VDS_UNAVAILABLE 503 ayrı tanınır ve anlaşılır anlatılır', async () => {
    fetchMock.mockResolvedValueOnce(json(503, { detail: 'x', code: 'VDS_UNAVAILABLE' }));
    const e = await getJson('/v1/stats/summary').catch((x: unknown) => x);
    expect(isVdsUnavailable(e)).toBe(true);
    expect(describeError(e)).toMatch(/VDS|kopya|copy/);
    expect(isVdsUnavailable(new ApiError(503, { detail: 'x', code: 'LOCKED' }))).toBe(false);
  });
});

describe('K31 okuma biçimi uçları', () => {
  it('GET okur, PUT gövdeyle yazar (CSRF başlığıyla)', async () => {
    document.cookie = 'kapi_app_csrf=tok9';
    fetchMock.mockResolvedValueOnce(json(200, { read_mode: 'cache' })).mockResolvedValueOnce(json(200, { read_mode: 'full' }));
    await expect(getVdsReadMode()).resolves.toEqual({ read_mode: 'cache' });
    await expect(setVdsReadMode('full')).resolves.toEqual({ read_mode: 'full' });
    const [url, init] = fetchMock.mock.calls[1] as [string, RequestInit];
    expect(url).toBe('/v1/vds/read-mode');
    expect(init.method).toBe('PUT');
    expect(init.body).toBe('{"read_mode":"full"}');
    expect((init.headers as Record<string, string>)['X-Kapi-CSRF']).toBe('tok9');
  });
});

describe('yönetim (parola) oturumu CSRF belirteci', () => {
  const csrfOf = (i: number) => ((fetchMock.mock.calls[i] as [string, RequestInit])[1].headers as Record<string, string>)['X-Kapi-CSRF'];
  it('parola girişinden sonra (kapi_csrf çerezi var) yazma onu taşır', async () => {
    document.cookie = 'kapi_app_csrf=app1';
    document.cookie = 'kapi_csrf=panel1';
    fetchMock.mockResolvedValueOnce(json(200, { read_mode: 'full' }));
    await setVdsReadMode('full');
    expect(csrfOf(0)).toBe('panel1');
  });
  it('yönetim çerezi bayatsa kodsuz 403 sonrası uygulama belirteciyle bir kez daha dener', async () => {
    document.cookie = 'kapi_app_csrf=app1';
    document.cookie = 'kapi_csrf=eski';
    fetchMock.mockResolvedValueOnce(json(403, { detail: 'yasak' })).mockResolvedValueOnce(json(200, { read_mode: 'full' }));
    await expect(setVdsReadMode('full')).resolves.toEqual({ read_mode: 'full' });
    expect([csrfOf(0), csrfOf(1)]).toEqual(['eski', 'app1']);
  });
  it('kodlu 403 (PASSWORD_REQUIRED) yeniden denenmez', async () => {
    document.cookie = 'kapi_app_csrf=app1';
    document.cookie = 'kapi_csrf=panel1';
    fetchMock.mockResolvedValueOnce(json(403, { detail: 'x', code: 'PASSWORD_REQUIRED' }));
    await expect(setVdsReadMode('full')).rejects.toBeInstanceOf(ApiError);
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });
});
