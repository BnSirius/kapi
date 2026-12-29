# kapi Ingest & Webhook Reference Example

Zero-dependency Node.js examples for:

1. Sending custom events to `POST /v1/ingest/events` with an isolated `ingest:<name>` token.
2. Polling incremental updates from `GET /v1/changes?cursor=...&limit=...` with a `read` token.
3. Signing and verifying HMAC-SHA256 webhook payloads (`x-kapi-signature-256` and `x-kapi-timestamp`).

All URLs, tokens, and secrets in this folder are strictly synthetic (`http://127.0.0.1:8765`, `kapi_example_token`).

## Files

- `ingest.mjs` — `normalizeBaseUrl`, `buildIngestEventPayload`, `pushIngestEvent`, `pollChanges`
- `verify-webhook.mjs` — `signWebhookPayload`, `verifyWebhookSignature`, header constants
- `example.test.mjs` — deterministic `node --test` suite using mock `fetch`

## Quick Usage (TR)

### 1. Özel kaynak token’ı ve olay gönderimi (`POST /v1/ingest/events`)

Panelde `/panel/#/tokenlar` sayfasından `ingest:<name>` kapsamını seçip özel kaynak adını gir (ör. `koreader` veya `my-script`). Ad `^[a-z][a-z0-9_-]{1,31}$` desenine uymalı ve yerleşik kaynak adlarından biri olmamalıdır. `ingest:<name>` token’ı diğer kapsamlarla birleştirilemez ve kasa okuma/yönetim uçlarında `403` döner.

```js
import { buildIngestEventPayload, pushIngestEvent } from './ingest.mjs';

const event = buildIngestEventPayload({
  type: 'read', // listen | watch | game | read | work | özel (^[a-z][a-z0-9_-]{1,31}$)
  externalId: 'koreader-1',
  title: 'Solaris',
  startedAt: '2026-12-29T10:00:00Z',
  durationSeconds: 1800,
  data: { progress: 0.42 },
});

const res = await pushIngestEvent({
  baseUrl: 'http://127.0.0.1:8765', // uzak adreslerde yalnız https://
  token: 'kapi_example_token',
  event,
});
```

### 2. Değişiklik akışı (`GET /v1/changes`)

`read` kapsamlı bir token ile imleç (`cursor`) tabanlı artımlı okuma yapılır. Görünüm politikası değişirse sunucu `409 CURSOR_EXPIRED` döner; `err.cursorExpired === true` olduğunda imleci sıfırlayıp baştan okuyun.

```js
import { pollChanges } from './ingest.mjs';

const page = await pollChanges({
  baseUrl: 'http://127.0.0.1:8765',
  token: 'kapi_example_token',
  cursor: undefined, // sonraki turda page.next_cursor
  limit: 50,         // 1..=200
});
```

### 3. Webhook imza doğrulama (HMAC-SHA256)

Sunucu ham gövdeyi `<timestamp>.<raw_body_bytes>` biçiminde 32 baytlık sırrın hex çözümüyle imzalar ve `x-kapi-signature-256: sha256=<hex>` ile `x-kapi-timestamp: <unix_seconds>` başlıklarını gönderir. İmzayı **JSON ayrıştırmadan önce** ham `Buffer` üzerinde doğrulayın.

```js
import { verifyWebhookSignature, SIGNATURE_HEADER, TIMESTAMP_HEADER } from './verify-webhook.mjs';

const result = verifyWebhookSignature({
  secretHex: '000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f',
  timestamp: req.headers[TIMESTAMP_HEADER],
  signature: req.headers[SIGNATURE_HEADER],
  body: rawBodyBuffer,
  maxSkewSeconds: 300,
});
if (!result.ok) {
  throw new Error(`Invalid webhook signature: ${result.reason}`);
}
```

## Quick Usage (EN)

1. Create an isolated `ingest:<name>` token in `/panel/#/tokenlar` (`^[a-z][a-z0-9_-]{1,31}$`, excluding the 15 reserved built-in source names). It cannot be combined with other scopes and returns `403` on vault read/admin endpoints.
2. Push single events to `POST /v1/ingest/events` (see also `/v1/ingest/batch` and `/v1/ingest/now`) using `buildIngestEventPayload` and `pushIngestEvent`. Only `https://` or loopback `http://` base URLs are accepted.
3. Poll `GET /v1/changes?cursor=...&limit=...` with a `read` token via `pollChanges`. Reset the cursor when `err.cursorExpired` is `true` (`409 CURSOR_EXPIRED`).
4. Verify webhook deliveries against the raw request body bytes with `verifyWebhookSignature` using constant-time `timingSafeEqual` and optional timestamp skew checking (`maxSkewSeconds`).

## Running Tests

```sh
/usr/bin/python3 -I -S scripts/agent-safe-run.py node --test examples/ingest-ve-webhook/example.test.mjs
```
