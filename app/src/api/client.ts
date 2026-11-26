import { ApiError, isAbort } from './errors';
import type { ApiErrorBody, JobPending } from './types';
import { L } from '../lib/i18n';

export const LOGIN_PATH = '/app/giris';
export const CSRF_HEADER = 'X-Kapi-CSRF';
const CSRF_COOKIES = ['__Host-kapi_app_csrf', 'kapi_app_csrf'];

/** Zamanlama ayarları; testler kısaltabilir. */
export const timing = {
  /** 202 sonrası ilk yoklama gecikmesi. Her yoklama işi ilerlettiğinden kısa tutulur. */
  pollInitialMs: 300,
  pollMaxMs: 1500,
  /** Sunucu işi 120 sn'de düşürür; istemci biraz üstünde bırakır. */
  pollTimeoutMs: 130_000,
  /** 429'da `Retry-After` yoksa beklenecek süre. */
  retryDefaultMs: 1000,
  maxRetries429: 3,
  /** 409 (iş eskidi) sonrası isteği yeniden başlatma sınırı. */
  maxJobRestarts: 2,
  /** Aynı anda uçuşta olabilecek istek sayısı (sunucu uygulamadan sırayla göndermesini ister). */
  concurrency: 3,
};

export type Query = Record<string, string | number | boolean | null | undefined>;

export interface RequestOptions {
  signal?: AbortSignal;
  query?: Query;
  /** Sunucu 202 verip iş kuyruğa girdiğinde (her yeniden başlatmada) çağrılır: "hesaplanıyor" göstermek için. */
  onPending?: (jobId: string) => void;
}

// ---- 401 yönlendirmesi -----------------------------------------------------------------------

let unauthorizedHandler: () => void = () => {
  window.location.assign(LOGIN_PATH);
};

/** 401 yanıtında çalışacak işlevi değiştirir (testler içindir). Önceki işlevi döndürür. */
export function setUnauthorizedHandler(fn: () => void): () => void {
  const prev = unauthorizedHandler;
  unauthorizedHandler = fn;
  return prev;
}

// ---- Yardımcılar -----------------------------------------------------------------------------

export function buildUrl(path: string, query?: Query): string {
  if (!query) return path;
  const params = new URLSearchParams();
  for (const [k, v] of Object.entries(query)) {
    if (v !== null && v !== undefined && v !== '') params.set(k, String(v));
  }
  const qs = params.toString();
  return qs ? `${path}?${qs}` : path;
}

function readCookie(name: string): string {
  for (const part of document.cookie.split(';')) {
    const [k, ...rest] = part.trim().split('=');
    if (k === name) return decodeURIComponent(rest.join('='));
  }
  return '';
}

export function csrfToken(): string {
  for (const name of CSRF_COOKIES) {
    const v = readCookie(name);
    if (v) return v;
  }
  return '';
}

function abortError(): DOMException {
  return new DOMException('İstek iptal edildi', 'AbortError');
}

function sleep(ms: number, signal?: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) return reject(abortError());
    const t = setTimeout(() => {
      signal?.removeEventListener('abort', onAbort);
      resolve();
    }, ms);
    const onAbort = () => {
      clearTimeout(t);
      reject(abortError());
    };
    signal?.addEventListener('abort', onAbort, { once: true });
  });
}

// ---- Eşzamanlılık sınırı ---------------------------------------------------------------------

let active = 0;
const waiting: Array<() => void> = [];

async function acquire(signal?: AbortSignal): Promise<void> {
  if (active < timing.concurrency) {
    active++;
    return;
  }
  await new Promise<void>((resolve, reject) => {
    const entry = () => {
      signal?.removeEventListener('abort', onAbort);
      active++;
      resolve();
    };
    const onAbort = () => {
      const i = waiting.indexOf(entry);
      if (i >= 0) waiting.splice(i, 1);
      reject(abortError());
    };
    waiting.push(entry);
    signal?.addEventListener('abort', onAbort, { once: true });
  });
}

function release(): void {
  active--;
  waiting.shift()?.();
}

// ---- Tek istek -------------------------------------------------------------------------------

export interface RawResponse<T> {
  status: number;
  data: T;
}

function retryAfterSeconds(res: Response): number | null {
  const v = res.headers.get('Retry-After');
  if (!v) return null;
  const n = Number(v);
  return Number.isFinite(n) && n >= 0 ? n : null;
}

async function parseError(res: Response): Promise<ApiError> {
  let body: Partial<ApiErrorBody> | null = null;
  try {
    const json: unknown = await res.json();
    if (json && typeof json === 'object') body = json as Partial<ApiErrorBody>;
  } catch {
    /* gövde yok ya da JSON değil */
  }
  return new ApiError(res.status, body, retryAfterSeconds(res));
}

async function send<T>(method: 'GET' | 'DELETE', path: string, opts: RequestOptions): Promise<RawResponse<T>> {
  const headers: Record<string, string> = { Accept: 'application/json' };
  if (method !== 'GET') headers[CSRF_HEADER] = csrfToken();
  await acquire(opts.signal);
  let res: Response;
  try {
    res = await fetch(buildUrl(path, opts.query), {
      method,
      headers,
      credentials: 'same-origin',
      cache: 'no-store',
      signal: opts.signal,
    });
  } catch (e) {
    if (isAbort(e) || opts.signal?.aborted) throw isAbort(e) ? e : abortError();
    throw new ApiError(0, { detail: L('Sunucuya ulaşılamadı.', 'Could not reach the server.'), code: 'NETWORK' });
  } finally {
    release();
  }
  if (res.status === 401) {
    const err = await parseError(res);
    unauthorizedHandler();
    throw err;
  }
  if (res.status === 204) return { status: 204, data: undefined as T };
  if (!res.ok) throw await parseError(res);
  try {
    return { status: res.status, data: (await res.json()) as T };
  } catch (e) {
    if (isAbort(e)) throw e;
    throw new ApiError(0, { detail: L('Yanıt çözülemedi.', 'Could not read the response.'), code: 'BAD_RESPONSE' });
  }
}

/** 429'da `Retry-After` kadar bekleyip sınırlı sayıda yeniden dener. */
export async function request<T>(method: 'GET' | 'DELETE', path: string, opts: RequestOptions = {}): Promise<RawResponse<T>> {
  for (let attempt = 0; ; attempt++) {
    try {
      return await send<T>(method, path, opts);
    } catch (e) {
      if (e instanceof ApiError && e.status === 429 && attempt < timing.maxRetries429) {
        await sleep((e.retryAfter ?? timing.retryDefaultMs / 1000) * 1000, opts.signal);
        continue;
      }
      throw e;
    }
  }
}

// ---- 200 / 202 iş modeli ---------------------------------------------------------------------

const isPending = (d: unknown): d is JobPending =>
  !!d && typeof d === 'object' && (d as JobPending).status === 'pending' && typeof (d as JobPending).job_id === 'string';

/** Sunucuya "bu işi bırak" der; hata yutulur (iş zaten 120 sn'de düşer). */
function cancelJob(id: string): void {
  void send('DELETE', `/v1/summary/jobs/${encodeURIComponent(id)}`, {}).catch(() => undefined);
}

class JobStale extends Error {}

async function pollJob<T>(id: string, signal?: AbortSignal): Promise<T> {
  const started = Date.now();
  let interval = timing.pollInitialMs;
  try {
    for (;;) {
      await sleep(interval, signal);
      let res: RawResponse<T | JobPending>;
      try {
        res = await request<T | JobPending>('GET', `/v1/summary/jobs/${encodeURIComponent(id)}`, { signal });
      } catch (e) {
        if (e instanceof ApiError && e.status === 409) throw new JobStale();
        throw e;
      }
      if (res.status === 200 && !isPending(res.data)) return res.data as T;
      if (Date.now() - started > timing.pollTimeoutMs) {
        cancelJob(id);
        throw new ApiError(408, { code: 'JOB_TIMEOUT', detail: L('Hesaplama çok uzun sürdü.', 'The calculation took too long.') });
      }
      interval = Math.min(Math.round(interval * 1.4), timing.pollMaxMs);
    }
  } catch (e) {
    if (isAbort(e)) cancelJob(id);
    throw e;
  }
}

/**
 * GET + JSON. Yanıt 202 ise iş bitene kadar `/v1/summary/jobs/{id}` yoklanır; iş eskirse (409)
 * istek birkaç kez yeniden başlatılır. İptal edilirse bekleyen iş sunucuda da iptal edilir.
 */
export async function getJson<T>(path: string, opts: RequestOptions = {}): Promise<T> {
  for (let restart = 0; ; restart++) {
    const res = await request<T | JobPending>('GET', path, opts);
    if (res.status !== 202 || !isPending(res.data)) return res.data as T;
    opts.onPending?.(res.data.job_id);
    try {
      return await pollJob<T>(res.data.job_id, opts.signal);
    } catch (e) {
      if (e instanceof JobStale && restart < timing.maxJobRestarts) continue;
      if (e instanceof JobStale) throw new ApiError(409, { code: 'JOB_STALE', detail: L('Veri hesaplanırken değişti.', 'The data changed while being computed.') });
      throw e;
    }
  }
}
