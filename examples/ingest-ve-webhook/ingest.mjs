// Zero-dependency helper for `POST /v1/ingest/events` and `GET /v1/changes`.
// Uses only Node.js built-ins; accepts an optional `fetchImpl` for deterministic testing.

const EVENT_TYPE_PATTERN = /^[a-z][a-z0-9_-]{1,31}$/;
const EXTERNAL_ID_PATTERN = /^[\x21-\x7E]{1,128}$/;
const MAX_TITLE_CHARS = 500;
const MAX_SUBTITLE_CHARS = 500;
const MAX_DURATION_SECONDS = 86_400;
const MAX_CHANGES_LIMIT = 200;
const MAX_REQUEST_BYTES = 64 * 1024;
const MAX_RESPONSE_BYTES = 2 * 1024 * 1024;
const DEFAULT_TIMEOUT_MS = 15_000;

function isLoopbackHost(hostname) {
  const host = String(hostname ?? '').replace(/^\[|\]$/g, '').toLowerCase();
  return (
    host === '127.0.0.1' ||
    host === '::1' ||
    host === 'localhost' ||
    host.endsWith('.localhost')
  );
}

/**
 * Validates the kapi base URL: requires HTTPS, or HTTP strictly on loopback.
 * Rejects userinfo, query strings, and fragments.
 */
export function normalizeBaseUrl(rawBaseUrl) {
  if (typeof rawBaseUrl !== 'string' || !rawBaseUrl.trim()) {
    throw new TypeError('baseUrl must be a non-empty string');
  }
  const parsed = new URL(rawBaseUrl.trim());
  if (parsed.username || parsed.password || parsed.search || parsed.hash) {
    throw new TypeError('baseUrl must not include userinfo, query, or fragment');
  }
  if (parsed.protocol === 'http:') {
    if (!isLoopbackHost(parsed.hostname)) {
      throw new TypeError('http:// baseUrl is only permitted for loopback addresses');
    }
  } else if (parsed.protocol !== 'https:') {
    throw new TypeError('baseUrl must use https:// (or loopback http://)');
  }
  const path = parsed.pathname.replace(/\/+$/, '');
  return `${parsed.origin}${path}`;
}

function validateToken(token) {
  if (typeof token !== 'string' || !token || /[\s\x00-\x1f\x7f]/.test(token)) {
    throw new TypeError('token must be a non-empty credential without whitespace or control characters');
  }
  return token;
}

function validateStartedAt(value) {
  if (typeof value === 'number') {
    if (!Number.isSafeInteger(value) || value < 0) {
      throw new TypeError('startedAt epoch seconds must be a non-negative safe integer');
    }
    return value;
  }
  if (typeof value === 'string' && value.trim()) {
    const trimmed = value.trim();
    if (Number.isNaN(Date.parse(trimmed))) {
      throw new TypeError('startedAt must be a valid RFC 3339 timestamp string');
    }
    return trimmed;
  }
  throw new TypeError('startedAt must be an RFC 3339 string or Unix seconds integer');
}

function validateText(value, field, maxChars) {
  if (typeof value !== 'string') {
    throw new TypeError(`${field} must be a string`);
  }
  const trimmed = value.trim();
  if (!trimmed || [...trimmed].length > maxChars) {
    throw new RangeError(`${field} must be 1..=${maxChars} characters`);
  }
  return trimmed;
}

function isPlainObject(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

/**
 * Builds a validated payload for `POST /v1/ingest/events`.
 * Source identity is always derived from the `ingest:<name>` token on the server.
 */
export function buildIngestEventPayload({
  type,
  externalId,
  title,
  subtitle,
  startedAt,
  durationSeconds,
  data,
}) {
  if (typeof type !== 'string' || !EVENT_TYPE_PATTERN.test(type)) {
    throw new TypeError('type must match ^[a-z][a-z0-9_-]{1,31}$');
  }
  if (typeof externalId !== 'string' || !EXTERNAL_ID_PATTERN.test(externalId)) {
    throw new TypeError('externalId must be 1..=128 printable ASCII characters without whitespace');
  }
  const payload = {
    type,
    external_id: externalId,
    title: validateText(title, 'title', MAX_TITLE_CHARS),
    started_at: validateStartedAt(startedAt),
  };
  if (subtitle !== undefined && subtitle !== null) {
    payload.subtitle = validateText(subtitle, 'subtitle', MAX_SUBTITLE_CHARS);
  }
  if (durationSeconds !== undefined && durationSeconds !== null) {
    if (!Number.isSafeInteger(durationSeconds) || durationSeconds < 0 || durationSeconds > MAX_DURATION_SECONDS) {
      throw new RangeError(`durationSeconds must be an integer in 0..=${MAX_DURATION_SECONDS}`);
    }
    payload.duration_s = durationSeconds;
  }
  if (data !== undefined && data !== null) {
    if (!isPlainObject(data)) {
      throw new TypeError('data must be a plain JSON object');
    }
    payload.data = data;
  }
  return payload;
}

async function readResponseText(response) {
  const tooLarge = () => new RangeError(`Response body exceeds ${MAX_RESPONSE_BYTES} bytes`);
  if (Number(response.headers.get('content-length')) > MAX_RESPONSE_BYTES) {
    void response.body?.cancel().catch(() => {});
    throw tooLarge();
  }
  if (!response.body) return '';

  const reader = response.body.getReader();
  const chunks = [];
  let size = 0;
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      size += value.byteLength;
      if (size > MAX_RESPONSE_BYTES) {
        void reader.cancel().catch(() => {});
        throw tooLarge();
      }
      chunks.push(value);
    }
  } finally {
    reader.releaseLock();
  }
  return Buffer.concat(chunks, size).toString('utf8');
}

async function requestJson(fetchImpl, url, init, signal, timeoutMs, errorLabel) {
  const timeout = AbortSignal.timeout(timeoutMs);
  const requestSignal = signal ? AbortSignal.any([signal, timeout]) : timeout;
  const response = await fetchImpl(url, { ...init, redirect: 'error', signal: requestSignal });
  const text = await readResponseText(response);
  if (response.ok) return JSON.parse(text);

  let code;
  try {
    const body = JSON.parse(text);
    if (typeof body?.code === 'string') code = body.code;
  } catch {
    // A non-JSON error response still carries an HTTP status.
  }
  const error = new Error(code ? `${errorLabel} (${response.status} ${code})` : `${errorLabel} (${response.status})`);
  error.status = response.status;
  if (code) error.code = code;
  throw error;
}

/**
 * Sends a single event payload to `POST /v1/ingest/events` using an `ingest:<name>` token.
 */
export async function pushIngestEvent({
  baseUrl,
  token,
  event,
  fetchImpl = globalThis.fetch,
  signal,
  timeoutMs = DEFAULT_TIMEOUT_MS,
}) {
  const base = normalizeBaseUrl(baseUrl);
  const bearer = validateToken(token);
  if (typeof fetchImpl !== 'function') {
    throw new TypeError('fetchImpl must be a function');
  }
  if (!isPlainObject(event)) {
    throw new TypeError('event must be a payload object');
  }
  const payload = buildIngestEventPayload({
    type: event.type,
    externalId: event.external_id,
    title: event.title,
    subtitle: event.subtitle,
    startedAt: event.started_at,
    durationSeconds: event.duration_s,
    data: event.data,
  });
  const body = JSON.stringify(payload);
  if (Buffer.byteLength(body) > MAX_REQUEST_BYTES) {
    throw new RangeError(`Ingest JSON body exceeds ${MAX_REQUEST_BYTES} bytes`);
  }
  return requestJson(fetchImpl, `${base}/v1/ingest/events`, {
    method: 'POST',
    headers: {
      Authorization: `Bearer ${bearer}`,
      'Content-Type': 'application/json',
      Accept: 'application/json',
    },
    body,
  }, signal, timeoutMs, 'Ingest failed');
}

/**
 * Polls `GET /v1/changes?cursor=...&limit=...` using a `read` token.
 * On HTTP 409 `CURSOR_EXPIRED`, throws an error with `err.cursorExpired = true`.
 */
export async function pollChanges({
  baseUrl,
  token,
  cursor,
  limit = 50,
  fetchImpl = globalThis.fetch,
  signal,
  timeoutMs = DEFAULT_TIMEOUT_MS,
}) {
  const base = normalizeBaseUrl(baseUrl);
  const bearer = validateToken(token);
  if (typeof fetchImpl !== 'function') {
    throw new TypeError('fetchImpl must be a function');
  }
  if (!Number.isSafeInteger(limit) || limit < 1 || limit > MAX_CHANGES_LIMIT) {
    throw new RangeError(`limit must be an integer in 1..=${MAX_CHANGES_LIMIT}`);
  }
  const params = new URLSearchParams({ limit: String(limit) });
  if (cursor !== undefined && cursor !== null && cursor !== '') {
    if (typeof cursor !== 'string') {
      throw new TypeError('cursor must be a string');
    }
    params.set('cursor', cursor);
  }
  try {
    return await requestJson(fetchImpl, `${base}/v1/changes?${params.toString()}`, {
      method: 'GET',
      headers: {
        Authorization: `Bearer ${bearer}`,
        Accept: 'application/json',
      },
    }, signal, timeoutMs, 'Changes poll failed');
  } catch (error) {
    if (error?.status === 409 && error.code === 'CURSOR_EXPIRED') {
      error.cursorExpired = true;
    }
    throw error;
  }
}
