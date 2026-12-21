import { L } from './i18n.js';
let authHandler = () => {};
let setupHandler = () => {};

export class ApiError extends Error {
  constructor(message, status = 0, retryAfter = 0) {
    super(message);
    this.name = 'ApiError';
    this.status = status;
    this.retryAfter = retryAfter;
    this.code = '';
    this.reason = '';
  }
}

export function onAuthChange(handler) { authHandler = handler; }
/** Sunucu kurulum kipindeyken (`503 SETUP_REQUIRED`) başka bir uç çağrılırsa kurulum ekranına geçmek için. */
export function onSetupRequired(handler) { setupHandler = handler; }

function csrf() {
  const names = ['__Host-kapi_csrf=', 'kapi_csrf='];
  for (const name of names) {
    const cookie = document.cookie.split(';').map(part => part.trim()).find(part => part.startsWith(name));
    if (!cookie) continue;
    try { return decodeURIComponent(cookie.slice(name.length)); }
    catch { return ''; }
  }
  return '';
}

function retrySeconds(value) {
  if (!value) return 60;
  const number = Number(value);
  return Math.max(1, Math.ceil(Number.isFinite(number) ? number : (Date.parse(value) - Date.now()) / 1000) || 60);
}

export async function api(path, { method = 'GET', body, signal, login = false } = {}) {
  const headers = { Accept: 'application/json' };
  if (method !== 'GET') headers['X-Kapi-CSRF'] = csrf();
  if (body !== undefined) headers['Content-Type'] = 'application/json';
  let response;
  try {
    response = await fetch(path, {
      method, headers, credentials: 'same-origin', cache: 'no-store', redirect: 'error',
      signal, body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch (error) {
    if (error.name === 'AbortError') throw error;
    throw new ApiError(L('kapi’ye ulaşılamıyor. Bağlantıyı kontrol edip yeniden dene.', 'Can’t reach kapi. Check the connection and try again.'));
  }
  const payload = response.status === 204 ? null : await response.json().catch(() => null);
  if (signal?.aborted) throw new DOMException(L('İstek iptal edildi', 'Request cancelled'), 'AbortError');
  if (!response.ok) throw failureFor(response, payload, login);
  return payload;
}

/** K36: a one-click panel session meets a password-only action (`403 PASSWORD_REQUIRED`). */
export const passwordRequiredText = () => L(
  'Bu işlem parola ister. Tek tık girişi yeterli değil; parolanla giriş yap.',
  'This action needs your password. One-click sign-in isn’t enough; sign in with your password.');

/** The vault could not be opened for a reason other than a wrong password (409 / 503 of unlock and login). */
export function vaultOpenText(code) {
  if (code === 'VAULT_KEYFILE_OLD') return L('Bu kasa eski bir kapi sürümüyle oluşturulmuş; bu sürüm açamıyor. Parolan doğru olabilir.', 'This vault was created by an older kapi version and this version can’t open it. Your password may be correct.');
  if (code === 'VAULT_OPEN_FAILED') return L('Kasa açılamadı; sorun parolada değil. Sunucu kayıtlarına bak.', 'The vault couldn’t be opened; it’s not a password problem. Check the server logs.');
  return '';
}

/** `/public/usage` bağlamı (site kartı, kullanım): 422 `VALIDATION` aralık bütçesi, 400 `QUERY_INVALID` + `group=hour`
 * anonim 31 gün sınırı. Çağıran bağlamı bildirir; başka yerde genel metin kalır. Eşleşmezse boş string. */
export function publicUsageText(status, code, group) {
  if (status === 422 && code === 'VALIDATION') return L('İstenen aralık çok büyük, daha kısa bir aralık seç.', 'The requested range is too large; pick a shorter range.');
  if (status === 400 && code === 'QUERY_INVALID' && group === 'hour') return L('Saatlik döküm en çok 31 gün için.', 'The hourly breakdown is limited to 31 days.');
  return '';
}

function failureFor(response, payload, login) {
  if (response.status === 401 && !login) authHandler(false);
  const setup = response.status === 503 && payload?.code === 'SETUP_REQUIRED';
  if (setup) setupHandler();
  else if (response.status === 503 && payload?.code !== 'VAULT_OPEN_FAILED') authHandler(true);
  const messages = {
    401: login ? L('Parola yanlış', 'Wrong password') : L('Oturum sona erdi. Yeniden giriş yap.', 'Your session has ended. Sign in again.'),
    403: payload?.code === 'PASSWORD_REQUIRED' ? passwordRequiredText() : L('İşlem doğrulanamadı. Sayfayı yenileyip yeniden dene.', 'The action couldn’t be verified. Refresh the page and try again.'),
    429: L('Çok fazla deneme. Biraz bekleyip yeniden dene.', 'Too many attempts. Wait a moment and try again.'),
    503: setup ? L('kapi’nin ilk kurulumu bekleniyor.', 'kapi is waiting for its first-time setup.') : L('kapi kilitli', 'kapi is locked'),
  };
  const vaultText = vaultOpenText(payload?.code);
  const detail = typeof payload?.detail === 'string' ? payload.detail.slice(0, 300) : null;
  const failure = new ApiError(vaultText || messages[response.status] || detail || L('İşlem tamamlanamadı. Yeniden dene.', 'The action couldn’t be completed. Try again.'), response.status, response.status === 429 ? retrySeconds(response.headers.get('Retry-After')) : 0);
  // Fixed machine code of the sync/account routes (never request content).
  failure.code = typeof payload?.code === 'string' && /^[A-Z0-9_]{1,48}$/.test(payload.code) ? payload.code : '';
  // Fixed snake_case reason of a refused source setting (`PUT /v1/sources/{name}` 400); never content.
  failure.reason = typeof payload?.reason === 'string' && /^[a-z0-9_]{1,64}$/.test(payload.reason) ? payload.reason : '';
  return failure;
}

/** GET a binary/streamed body (data export). Errors map exactly like `api`; success returns the
 * raw `Response` so the caller can stream it. The session cookie authenticates; GET needs no CSRF. */
export async function download(path, { signal } = {}) {
  let response;
  try {
    response = await fetch(path, { method: 'GET', headers: { Accept: '*/*' }, credentials: 'same-origin', cache: 'no-store', redirect: 'error', signal });
  } catch (error) {
    if (error.name === 'AbortError') throw error;
    throw new ApiError(L('kapi’ye ulaşılamıyor. Bağlantıyı kontrol edip yeniden dene.', 'Can’t reach kapi. Check the connection and try again.'));
  }
  if (!response.ok) throw failureFor(response, await response.json().catch(() => null), false);
  return response;
}

export function query(path, values) {
  return `${path}?${new URLSearchParams(values)}`;
}

// A view may cancel an obsolete request, while navigation/logout must always
// cancel it too. A caller's signal never replaces the route's lifetime.
export function scopedApi(signal) {
  return (path, options = {}) => {
    const combined = options.signal ? AbortSignal.any([signal, options.signal]) : signal;
    if (combined.aborted) return Promise.reject(new DOMException(L('İstek iptal edildi', 'Request cancelled'), 'AbortError'));
    return api(path, { ...options, signal: combined });
  };
}
