import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { buildUrl, getJson, setUnauthorizedHandler, timing } from './client';
import { ApiError, describeError } from './errors';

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
    expect(describeError(err)).toMatch(/dönemi daralt/);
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
