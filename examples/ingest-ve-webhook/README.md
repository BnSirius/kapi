# kapi Ingest & Webhook Reference Example

English | [Türkçe](#türkçe)

Zero-dependency Node.js examples for:

1. Sending custom events to `POST /v1/ingest/events` with an isolated `ingest:<name>` token.
2. Polling incremental updates from `GET /v1/changes?cursor=...&limit=...` with a `read` token.
3. Signing and verifying HMAC-SHA256 webhook payloads (`x-kapi-signature-256` and `x-kapi-timestamp`).

All URLs, tokens, and secrets in this folder are strictly synthetic (`http://127.0.0.1:8765`, `kapi_example_token`).

## Files

- `ingest.mjs` — `normalizeBaseUrl`, `buildIngestEventPayload`, `pushIngestEvent`, `pollChanges`
- `verify-webhook.mjs` — `signWebhookPayload`, `verifyWebhookSignature`, `verifyWebhookDelivery`, header constants
- `example.test.mjs` — deterministic `node --test` suite using mock `fetch`

## Usage (English)

### 1. Custom Source Token & Event Submission (`POST /v1/ingest/events`)

Create an isolated `ingest:<name>` token in `/panel/#/tokenlar` and choose a custom source name (for example `koreader` or `my-script`). The name must match `^[a-z][a-z0-9_-]{1,31}$` and cannot be one of the 15 reserved built-in source names. An `ingest:<name>` token cannot be combined with other scopes and returns `403` on vault read/admin endpoints. (See also `POST /v1/ingest/batch` and `POST /v1/ingest/now`.)

```js
import { buildIngestEventPayload, pushIngestEvent } from './ingest.mjs';

const event = buildIngestEventPayload({
  type: 'read', // listen | watch | game | read | work | custom (^[a-z][a-z0-9_-]{1,31}$)
  externalId: 'koreader-1',
  title: 'Solaris',
  startedAt: '2026-12-29T10:00:00Z',
  durationSeconds: 1800,
  data: { progress: 0.42 },
});

const res = await pushIngestEvent({
  baseUrl: 'http://127.0.0.1:8765', // remote addresses must use https://
  token: 'kapi_example_token',
  event,
});
```

### 2. Change Feed (`GET /v1/changes`)

Poll incremental updates using a `read`-scoped token and cursor pagination. If the bound view's policy changes, the server returns `409 CURSOR_EXPIRED`; when `err.cursorExpired === true`, reset the cursor and re-read from the beginning.

```js
import { pollChanges } from './ingest.mjs';

const page = await pollChanges({
  baseUrl: 'http://127.0.0.1:8765',
  token: 'kapi_example_token',
  cursor: undefined, // pass page.next_cursor on the next poll
  limit: 50,         // 1..=200
});
```

Both fetch helpers reject redirects and default to a 15-second timeout including response body reads (`timeoutMs` overrides the deadline; `signal` cancels the request). The client caps serialized ingest JSON payloads at 64 KiB and caps response reads at 2 MiB. The server also enforces a 16 KiB limit on the ingest `data` field. Any custom `fetchImpl` must support standard Fetch `Response` body streaming and `AbortSignal`.

### 3. Webhook Signature Verification (HMAC-SHA256)

The server signs `<timestamp>.<raw_body_bytes>` using the decoded 32-byte hex secret and sends `x-kapi-signature-256: sha256=<hex>` alongside `x-kapi-timestamp: <unix_seconds>`. Always verify the signature on the raw `Buffer` **before parsing JSON**, using constant-time comparison (`timingSafeEqual`).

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

In production, use `verifyWebhookDelivery({ ...signatureOptions, body: rawBodyBuffer, webhookId, claimDelivery })` to prevent duplicate processing. After checking the 300-second timestamp skew window and signature, it reads the signed `seq` from the body. `webhookId` must come from the receiver's own configuration (`X-Kapi-Delivery` is outside the HMAC).

`claimDelivery({ webhookId, seq, payload })` must atomically record `(webhookId, seq)` in a shared, durable store and return `true` only on the first insert (for example, a unique constraint in your database coupled with enqueuing `payload` in the same transaction). Duplicates return `duplicate_delivery`. Do not expire claims solely after the initial 300-second skew window, because the server may retry the same event with a fresh timestamp and signature.

## Running Tests

```sh
/usr/bin/python3 -I -S scripts/agent-safe-run.py node --test examples/ingest-ve-webhook/example.test.mjs
```

---

## Türkçe

Bağımlılıksız Node.js referans örnekleri:

1. Yalıtılmış `ingest:<name>` token'ı ile `POST /v1/ingest/events` ucuna özel olay gönderimi.
2. `read` token'ı ile `GET /v1/changes?cursor=...&limit=...` üzerinden artımlı değişiklik okuma.
3. HMAC-SHA256 webhook yüklerinin (`x-kapi-signature-256` ve `x-kapi-timestamp`) imzalanması ve doğrulanması.

Bu klasördeki tüm URL'ler, token'lar ve sırlar tamamen yapaydır (`http://127.0.0.1:8765`, `kapi_example_token`).

### 1. Özel kaynak token’ı ve olay gönderimi (`POST /v1/ingest/events`)

Panelde `/panel/#/tokenlar` sayfasından `ingest:<name>` kapsamını seçip özel kaynak adını girin (ör. `koreader` veya `my-script`). Ad `^[a-z][a-z0-9_-]{1,31}$` desenine uymalı ve 15 ayrılmış yerleşik kaynak adından biri olmamalıdır. `ingest:<name>` token’ı diğer kapsamlarla birleştirilemez ve kasa okuma/yönetim uçlarında `403` döner. (Ayrıca bkz. `POST /v1/ingest/batch` ve `POST /v1/ingest/now`.)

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

Her iki istek yönlendirmeleri reddeder ve yanıt gövdesi dahil varsayılan olarak 15 saniyede zaman aşımına uğrar. `timeoutMs` ile süreyi değiştirebilir, `signal` ile isteği iptal edebilirsiniz. İstemci ingest JSON gövdesini 64 KiB, okuduğu yanıt gövdesini 2 MiB ile sınırlar. Sunucu ayrıca ingest `data` alanına 16 KiB sınır uygular. Özel `fetchImpl` standart Fetch `Response` gövde akışını ve iptal sinyalini desteklemelidir.

### 3. Webhook imza doğrulama (HMAC-SHA256)

Sunucu ham gövdeyi `<timestamp>.<raw_body_bytes>` biçiminde 32 baytlık sırrın hex çözümüyle imzalar ve `x-kapi-signature-256: sha256=<hex>` ile `x-kapi-timestamp: <unix_seconds>` başlıklarını gönderir. İmzayı **JSON ayrıştırmadan önce** ham `Buffer` üzerinde sabit zamanlı karşılaştırmayla (`timingSafeEqual`) doğrulayın.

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

Üretimde tekrar işlemeyi önlemek için `verifyWebhookDelivery({ ...signatureOptions, body: rawBodyBuffer, webhookId, claimDelivery })` kullanın. Bu yardımcı 300 saniyelik zaman penceresini ve imzayı doğruladıktan sonra gövdedeki `seq` değerini okur. `webhookId` alıcının yapılandırmasından gelir; `X-Kapi-Delivery` başlığı HMAC kapsamı dışındadır.

`claimDelivery({ webhookId, seq, payload })` ortak, kalıcı depoda `(webhookId, seq)` çiftini atomik olarak kaydetmeli ve yalnız ilk kayıtta `true` dönmelidir. Örneğin veri tabanında bu çifte benzersizlik kısıtı koyup kayıtla birlikte `payload` işini aynı işlemde kuyruğa ekleyin. Tekrar teslimatlarda yardımcı `duplicate_delivery` döndürür. Sunucu aynı olayı yeni zaman damgasıyla tekrar imzalayabildiği için kaydı yalnız ilk imzanın 300 saniyelik penceresine göre silmeyin.

### Testleri Çalıştırma

```sh
/usr/bin/python3 -I -S scripts/agent-safe-run.py node --test examples/ingest-ve-webhook/example.test.mjs
```
