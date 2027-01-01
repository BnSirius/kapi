// Zero-dependency HMAC-SHA256 webhook signature helper matching
// `crates/kapi-store/src/webhooks.rs:sign_payload`.
import { createHmac, timingSafeEqual } from 'node:crypto';

export const SIGNATURE_HEADER = 'x-kapi-signature-256';
export const TIMESTAMP_HEADER = 'x-kapi-timestamp';

const SECRET_HEX_PATTERN = /^[0-9a-f]{64}$/i;
const SIGNATURE_PATTERN = /^sha256=([0-9a-f]{64})$/;
const INTEGER_PATTERN = /^-?\d+$/;
const REPLAY_WINDOW_SECONDS = 300;

function validSecret(secretHex) {
  return typeof secretHex === 'string' && SECRET_HEX_PATTERN.test(secretHex);
}

function webhookMac(secretHex, ts, rawBody) {
  const key = Buffer.from(secretHex, 'hex');
  try {
    return createHmac('sha256', key).update(String(ts)).update('.').update(rawBody).digest();
  } finally {
    key.fill(0);
  }
}

function toBodyBuffer(body) {
  if (Buffer.isBuffer(body)) return body;
  if (body instanceof Uint8Array) return Buffer.from(body.buffer, body.byteOffset, body.byteLength);
  if (typeof body === 'string') return Buffer.from(body, 'utf8');
  return null;
}

function parseTimestamp(timestamp) {
  if (typeof timestamp === 'number') {
    return Number.isSafeInteger(timestamp) ? timestamp : null;
  }
  if (typeof timestamp === 'string' && INTEGER_PATTERN.test(timestamp.trim())) {
    const parsed = Number(timestamp.trim());
    return Number.isSafeInteger(parsed) ? parsed : null;
  }
  return null;
}

/**
 * Signs a raw webhook body using HMAC-SHA256: `sha256=<hex>`.
 * Message format: `<timestamp>.<raw_body_bytes>`.
 */
export function signWebhookPayload(secretHex, timestamp, body) {
  if (!validSecret(secretHex)) {
    throw new TypeError('secretHex must be a 64-character hexadecimal string (32 bytes)');
  }
  const ts = parseTimestamp(timestamp);
  if (ts === null) {
    throw new TypeError('timestamp must be a safe integer (Unix seconds)');
  }
  const bodyBuf = toBodyBuffer(body);
  if (!bodyBuf) {
    throw new TypeError('body must be a Buffer, Uint8Array, or UTF-8 string');
  }
  return `sha256=${webhookMac(secretHex, ts, bodyBuf).toString('hex')}`;
}

/**
 * Verifies an incoming webhook request signature in constant time.
 * Pass the raw request body bytes before JSON parsing.
 *
 * Returns `{ ok: true, reason: null }` when valid, or `{ ok: false, reason }` otherwise.
 */
export function verifyWebhookSignature({
  secretHex,
  timestamp,
  signature,
  body,
  nowSeconds = Math.floor(Date.now() / 1000),
  maxSkewSeconds = REPLAY_WINDOW_SECONDS,
}) {
  if (!validSecret(secretHex)) return { ok: false, reason: 'invalid_secret' };

  const ts = parseTimestamp(timestamp);
  if (ts === null) return { ok: false, reason: 'invalid_timestamp' };

  if (maxSkewSeconds !== null && maxSkewSeconds !== undefined) {
    if (typeof maxSkewSeconds !== 'number' || !Number.isFinite(maxSkewSeconds) || maxSkewSeconds < 0) {
      return { ok: false, reason: 'invalid_max_skew' };
    }
    if (typeof nowSeconds !== 'number' || !Number.isFinite(nowSeconds)) {
      return { ok: false, reason: 'invalid_now' };
    }
    if (Math.abs(nowSeconds - ts) > maxSkewSeconds) {
      return { ok: false, reason: 'timestamp_out_of_window' };
    }
  }

  if (typeof signature !== 'string') {
    return { ok: false, reason: 'invalid_signature_format' };
  }
  const match = SIGNATURE_PATTERN.exec(signature);
  if (!match) return { ok: false, reason: 'invalid_signature_format' };

  const bodyBuf = toBodyBuffer(body);
  if (!bodyBuf) return { ok: false, reason: 'invalid_body' };

  const expectedBuf = webhookMac(secretHex, ts, bodyBuf);
  const actualBuf = Buffer.from(match[1], 'hex');
  if (expectedBuf.length !== actualBuf.length) {
    return { ok: false, reason: 'signature_mismatch' };
  }
  return timingSafeEqual(expectedBuf, actualBuf)
    ? { ok: true, reason: null }
    : { ok: false, reason: 'signature_mismatch' };
}

/**
 * Verifies a delivery within 300 seconds and claims its signed sequence.
 * webhookId comes from trusted receiver configuration. X-Kapi-Delivery is
 * unsigned. claimDelivery must atomically claim (webhookId, seq) and return
 * true only for the first claim. Use shared durable storage across receivers.
 */
export async function verifyWebhookDelivery({ webhookId, claimDelivery, body, ...signatureOptions }) {
  if (typeof webhookId !== 'string' || !webhookId.trim() || typeof claimDelivery !== 'function') {
    throw new TypeError('A trusted webhookId and a claimDelivery function are required');
  }
  const rawBody = toBodyBuffer(body);
  const result = verifyWebhookSignature({
    ...signatureOptions,
    body: rawBody,
    maxSkewSeconds: REPLAY_WINDOW_SECONDS,
  });
  if (!result.ok) return result;

  let payload;
  try {
    payload = JSON.parse(rawBody.toString('utf8'));
  } catch {
    return { ok: false, reason: 'invalid_body' };
  }
  const seq = payload?.seq;
  if (!Number.isSafeInteger(seq) || seq < 1) {
    return { ok: false, reason: 'invalid_seq' };
  }
  return (await claimDelivery({ webhookId, seq, payload })) === true
    ? result
    : { ok: false, reason: 'duplicate_delivery' };
}
