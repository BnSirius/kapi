import { ApiError, isAbort } from './errors';
import type { ApiErrorBody, JobPending } from './types';
import { L } from '../lib/i18n';

export const LOGIN_PATH = '/app/giris';
export const CSRF_HEADER = 'X-Kapi-CSRF';
const CSRF_COOKIES = ['__Host-kapi_app_csrf', 'kapi_app_csrf'];
/**
 * Yönetim (parola) oturumunun CSRF çerezi (`POST /v1/panel/login` sonrası). Sunucu varlığında paneli uygulama oturumunun
 * önüne koyar ve CSRF'i onun çerezine karşı denetler; parola girildikten sonra yazmalar bu belirteci taşımalıdır.
 */
const PANEL_CSRF_COOKIES = ['__Host-kapi_csrf', 'kapi_csrf'];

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

// ---- K31 önbellek kipi: yanıtın nereden geldiği ----------------------------------------------

/** B bilgisayarda (VDS'ye eşli, okuma biçimi `cache`) izin listesindeki okumalara çekirdek bu başlıkları ekler. */
export const SOURCE_HEADER = 'X-Kapi-Source';
export const STALE_HEADER = 'X-Kapi-Stale';

/** `vds`: VDS şimdi yanıtladı; `cache`: VDS yanıt vermedi, kasadaki son kopya (eskimiş). */
export type ReadSource = 'vds' | 'cache';

/**
 * Bir okumanın kaynağı. `source` yoksa yanıt yerel veridir (B değil, tam kopya ya da izin listesi dışı). `staleAt`
 * yalnız `cache` iken dolu: VDS'nin o kopyayı verdiği an (RFC 3339 UTC), şimdi değil.
 */
export interface ReadMeta {
  source: ReadSource | null;
  staleAt: string | null;
}

export function readMetaOf(res: Pick<Response, 'headers'>): ReadMeta {
  const source = res.headers.get(SOURCE_HEADER);
  if (source === 'vds') return { source, staleAt: null };
  if (source === 'cache') return { source, staleAt: res.headers.get(STALE_HEADER) };
  return { source: null, staleAt: null };
}

/** Uygulamanın son okuması eskimiş kopyadan mı geldi? Genel "eskimiş veri" uyarısı için; ayrıntı `onMeta` ile. */
export interface ReadState {
  /** Son VDS-kaynaklı okuma kopyaysa onun zamanı; son okuma taze ya da yerelse `null`. */
  staleAt: string | null;
}

let readState: ReadState = { staleAt: null };
const readListeners = new Set<() => void>();

export const getReadState = (): ReadState => readState;

export function subscribeReadState(fn: () => void): () => void {
  readListeners.add(fn);
  return () => void readListeners.delete(fn);
}

function noteRead(meta: ReadMeta): void {
  if (!meta.source) return;
  const staleAt = meta.source === 'cache' ? meta.staleAt ?? '' : null;
  if (staleAt === readState.staleAt) return;
  readState = { staleAt };
  for (const fn of [...readListeners]) fn();
}

/** Yalnız testler: durumu sıfırlar. */
export function resetReadState(): void {
  readState = { staleAt: null };
}

export type Query = Record<string, string | number | boolean | null | undefined>;

export interface RequestOptions {
  /** `PUT`/`POST`: JSON gövde (yoksa gövdesiz gider). */
  body?: unknown;
  /**
   * 401'de `/app/giris`'e yönlendirme yerine hatayı fırlat (kurulum sihirbazı: yanlış parola da 401 verir ve
   * kurulum oturumu yokken giriş sayfasının anlamı yoktur).
   */
  keep401?: boolean;
  /** 429'da bekleyip yeniden deneme (varsayılan açık); parola sınırlayıcısında kullanıcıya süre gösterilir. */
  noRetry429?: boolean;
  signal?: AbortSignal;
  query?: Query;
  /** Sunucu 202 verip iş kuyruğa girdiğinde (her yeniden başlatmada) çağrılır: "hesaplanıyor" göstermek için. */
  onPending?: (jobId: string) => void;
  /** Son (200) yanıtın kaynağı: taze VDS, eskimiş kopya ya da yerel (K31). `GET` içindir. */
  onMeta?: (meta: ReadMeta) => void;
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

function firstCookie(names: string[]): string {
  for (const name of names) {
    const v = readCookie(name);
    if (v) return v;
  }
  return '';
}

/** Uygulama oturumunun CSRF belirteci. */
export function csrfToken(): string {
  return firstCookie(CSRF_COOKIES);
}

/**
 * Yazmada denenecek belirteçler, sırayla: önce yönetim oturumununki (varsa; parola girilmişse sunucu o oturumu seçer), sonra
 * uygulama oturumunki. Yönetim çerezi bayatsa (çekirdek yeniden başladı, oturum bellekte düştü) sunucu uygulama oturumuna
 * döner ve ilk belirteç 403 alır; bu yüzden ikincisi bir kez denenir. Başlık her istekte tektir.
 */
function csrfCandidates(): string[] {
  const out: string[] = [];
  for (const v of [firstCookie(PANEL_CSRF_COOKIES), csrfToken()]) if (!out.includes(v)) out.push(v);
  return out.filter((v) => v !== '').length ? out.filter((v) => v !== '') : [''];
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
  /** K31: yanıtın kaynağı (`source: null` = yerel). */
  meta?: ReadMeta;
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

type Method = 'GET' | 'PUT' | 'POST' | 'DELETE';

async function send<T>(method: Method, path: string, opts: RequestOptions, csrfTry = 0): Promise<RawResponse<T>> {
  const headers: Record<string, string> = { Accept: 'application/json' };
  const candidates = method === 'GET' ? [''] : csrfCandidates();
  if (method !== 'GET') headers[CSRF_HEADER] = candidates[csrfTry] ?? '';
  const hasBody = (method === 'PUT' || method === 'POST') && opts.body !== undefined;
  if (hasBody) headers['Content-Type'] = 'application/json';
  await acquire(opts.signal);
  let res: Response;
  try {
    res = await fetch(buildUrl(path, opts.query), {
      method,
      headers,
      credentials: 'same-origin',
      cache: 'no-store',
      redirect: 'error',
      signal: opts.signal,
      ...(hasBody ? { body: JSON.stringify(opts.body) } : {}),
    });
  } catch (e) {
    if (isAbort(e) || opts.signal?.aborted) throw isAbort(e) ? e : abortError();
    throw new ApiError(0, { detail: L('Sunucuya ulaşılamadı.', 'Could not reach the server.'), code: 'NETWORK' });
  } finally {
    release();
  }
  if (res.status === 401) {
    const err = await parseError(res);
    if (!opts.keep401) unauthorizedHandler();
    throw err;
  }
  if (res.status === 204) return { status: 204, data: undefined as T };
  if (!res.ok) {
    const err = await parseError(res);
    // CSRF reddi gövdesiz/kodsuz 403'tür; başka belirteç varsa onunla bir kez daha dene.
    if (err.status === 403 && !err.code && csrfTry + 1 < candidates.length) return send<T>(method, path, opts, csrfTry + 1);
    throw err;
  }
  try {
    const meta = readMetaOf(res);
    const data = (await res.json()) as T;
    if (method === 'GET' && res.status === 200) noteRead(meta);
    return { status: res.status, data, meta };
  } catch (e) {
    if (isAbort(e)) throw e;
    throw new ApiError(0, { detail: L('Yanıt çözülemedi.', 'Could not read the response.'), code: 'BAD_RESPONSE' });
  }
}

/** 429'da `Retry-After` kadar bekleyip sınırlı sayıda yeniden dener. */
export async function request<T>(method: Method, path: string, opts: RequestOptions = {}): Promise<RawResponse<T>> {
  for (let attempt = 0; ; attempt++) {
    try {
      return await send<T>(method, path, opts);
    } catch (e) {
      if (e instanceof ApiError && e.status === 429 && !opts.noRetry429 && attempt < timing.maxRetries429) {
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

/**
 * Yazma: `PUT`/`POST`/`DELETE` + JSON yanıt. Takip listesi (7.2) sunucuda yalnız parolasız yerel oturuma ve sahip
 * oturumuna açıktır (görünüme bağlı oturumda 403); `POST` ve kaynak yazımları yalnız kurulum sihirbazı (7.4b) içindir.
 */
export async function writeJson<T>(method: 'PUT' | 'POST' | 'DELETE', path: string, opts: RequestOptions = {}): Promise<T> {
  return (await request<T>(method, path, opts)).data;
}

/** Sunucuya "bu işi bırak" der; hata yutulur (iş zaten 120 sn'de düşer). */
function cancelJob(id: string): void {
  void send('DELETE', `/v1/summary/jobs/${encodeURIComponent(id)}`, {}).catch(() => undefined);
}

class JobStale extends Error {}

async function pollJob<T>(id: string, signal?: AbortSignal, onMeta?: (meta: ReadMeta) => void): Promise<T> {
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
      if (res.status === 200 && !isPending(res.data)) {
        if (res.meta) onMeta?.(res.meta);
        return res.data as T;
      }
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
    if (res.status !== 202 || !isPending(res.data)) {
      if (res.meta) opts.onMeta?.(res.meta);
      return res.data as T;
    }
    opts.onPending?.(res.data.job_id);
    try {
      return await pollJob<T>(res.data.job_id, opts.signal, opts.onMeta);
    } catch (e) {
      if (e instanceof JobStale && restart < timing.maxJobRestarts) continue;
      if (e instanceof JobStale) throw new ApiError(409, { code: 'JOB_STALE', detail: L('Veri hesaplanırken değişti.', 'The data changed while being computed.') });
      throw e;
    }
  }
}
