// Deterministic unit tests for the zero-dependency ingest & webhook reference example.
// Run in isolation:
//   /usr/bin/python3 -I -S scripts/agent-safe-run.py node --test examples/ingest-ve-webhook/example.test.mjs
import assert from 'node:assert/strict';
import { createHmac } from 'node:crypto';
import test from 'node:test';
import {
  SIGNATURE_HEADER,
  TIMESTAMP_HEADER,
  signWebhookPayload,
  verifyWebhookDelivery,
  verifyWebhookSignature,
} from './verify-webhook.mjs';
import {
  buildIngestEventPayload,
  normalizeBaseUrl,
  pollChanges,
  pushIngestEvent,
} from './ingest.mjs';

const TEST_SECRET_HEX = '000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f';
const TEST_TIMESTAMP = 1_766_000_000;
const TEST_BODY = Buffer.from('{"type":"event.created","id":"e1"}', 'utf8');
const BASE_URL = 'http://127.0.0.1:8765';
const EXAMPLE_TOKEN = 'kapi_example_token';

function mockResponse(status, body) {
  return Response.json(body, { status });
}

test('signWebhookPayload matches crates/kapi-store/src/webhooks.rs:sign_payload format', () => {
  assert.equal(SIGNATURE_HEADER, 'x-kapi-signature-256');
  assert.equal(TIMESTAMP_HEADER, 'x-kapi-timestamp');

  const expectedHex = createHmac('sha256', Buffer.from(TEST_SECRET_HEX, 'hex'))
    .update(Buffer.concat([Buffer.from(`${TEST_TIMESTAMP}.`, 'utf8'), TEST_BODY]))
    .digest('hex');
  const expected = `sha256=${expectedHex}`;

  assert.equal(signWebhookPayload(TEST_SECRET_HEX, TEST_TIMESTAMP, TEST_BODY), expected);
  assert.equal(
    signWebhookPayload(TEST_SECRET_HEX, String(TEST_TIMESTAMP), TEST_BODY.toString('utf8')),
    expected
  );
  // Fixed golden vector for the synthetic key/timestamp/payload above.
  assert.equal(
    expected,
    'sha256=0f977077f006cdff6e5850cebf4969a6589dcd1de36fdcc333eb242359991ad8'
  );
});

test('verifyWebhookSignature accepts valid Buffer and UTF-8 string payloads within skew window', () => {
  const utf8Body = Buffer.from('{"type":"review.updated","title":"Güneşli Gün"}', 'utf8');
  const sig = signWebhookPayload(TEST_SECRET_HEX, TEST_TIMESTAMP, utf8Body);

  assert.deepEqual(
    verifyWebhookSignature({
      secretHex: TEST_SECRET_HEX,
      timestamp: String(TEST_TIMESTAMP),
      signature: sig,
      body: utf8Body,
      nowSeconds: TEST_TIMESTAMP + 120,
      maxSkewSeconds: 300,
    }),
    { ok: true, reason: null }
  );

  assert.deepEqual(
    verifyWebhookSignature({
      secretHex: TEST_SECRET_HEX,
      timestamp: TEST_TIMESTAMP,
      signature: sig,
      body: utf8Body.toString('utf8'),
      nowSeconds: TEST_TIMESTAMP - 300,
      maxSkewSeconds: 300,
    }),
    { ok: true, reason: null }
  );
});

test('verifyWebhookSignature rejects tampered body, bad secrets, malformed headers, and stale timestamps', () => {
  const validSig = signWebhookPayload(TEST_SECRET_HEX, TEST_TIMESTAMP, TEST_BODY);

  // Tampered body
  assert.deepEqual(
    verifyWebhookSignature({
      secretHex: TEST_SECRET_HEX,
      timestamp: TEST_TIMESTAMP,
      signature: validSig,
      body: Buffer.from('{"type":"event.created","id":"e2"}', 'utf8'),
      nowSeconds: TEST_TIMESTAMP,
    }),
    { ok: false, reason: 'signature_mismatch' }
  );

  // Wrong timestamp
  assert.deepEqual(
    verifyWebhookSignature({
      secretHex: TEST_SECRET_HEX,
      timestamp: TEST_TIMESTAMP + 1,
      signature: validSig,
      body: TEST_BODY,
      nowSeconds: TEST_TIMESTAMP,
    }),
    { ok: false, reason: 'signature_mismatch' }
  );

  // Invalid / wrong-length secret hex
  for (const badSecret of ['', 'abcd', 'z'.repeat(64), TEST_SECRET_HEX.slice(0, 62)]) {
    assert.deepEqual(
      verifyWebhookSignature({
        secretHex: badSecret,
        timestamp: TEST_TIMESTAMP,
        signature: validSig,
        body: TEST_BODY,
        nowSeconds: TEST_TIMESTAMP,
      }),
      { ok: false, reason: 'invalid_secret' }
    );
    assert.throws(() => signWebhookPayload(badSecret, TEST_TIMESTAMP, TEST_BODY), TypeError);
  }

  // Malformed signature format (missing prefix, uppercase hex, truncated)
  for (const badSig of ['', validSig.slice(7), validSig.toUpperCase(), validSig.slice(0, -2)]) {
    assert.deepEqual(
      verifyWebhookSignature({
        secretHex: TEST_SECRET_HEX,
        timestamp: TEST_TIMESTAMP,
        signature: badSig,
        body: TEST_BODY,
        nowSeconds: TEST_TIMESTAMP,
      }),
      { ok: false, reason: 'invalid_signature_format' }
    );
  }

  // Invalid timestamp
  assert.deepEqual(
    verifyWebhookSignature({
      secretHex: TEST_SECRET_HEX,
      timestamp: 'not-a-number',
      signature: validSig,
      body: TEST_BODY,
      nowSeconds: TEST_TIMESTAMP,
    }),
    { ok: false, reason: 'invalid_timestamp' }
  );

  // Out of skew window (past and future)
  assert.deepEqual(
    verifyWebhookSignature({
      secretHex: TEST_SECRET_HEX,
      timestamp: TEST_TIMESTAMP,
      signature: validSig,
      body: TEST_BODY,
      nowSeconds: TEST_TIMESTAMP + 301,
      maxSkewSeconds: 300,
    }),
    { ok: false, reason: 'timestamp_out_of_window' }
  );
  assert.deepEqual(
    verifyWebhookSignature({
      secretHex: TEST_SECRET_HEX,
      timestamp: TEST_TIMESTAMP,
      signature: validSig,
      body: TEST_BODY,
      nowSeconds: TEST_TIMESTAMP - 301,
      maxSkewSeconds: 300,
    }),
    { ok: false, reason: 'timestamp_out_of_window' }
  );

  // Skew check can be disabled explicitly with maxSkewSeconds: null
  assert.deepEqual(
    verifyWebhookSignature({
      secretHex: TEST_SECRET_HEX,
      timestamp: TEST_TIMESTAMP,
      signature: validSig,
      body: TEST_BODY,
      nowSeconds: TEST_TIMESTAMP + 99_999,
      maxSkewSeconds: null,
    }),
    { ok: true, reason: null }
  );
});

test('buildIngestEventPayload validates fields and emits exact snake_case API payload', () => {
  const payload = buildIngestEventPayload({
    type: 'study_session',
    externalId: 'session-42',
    title: '  Rust Ownership  ',
    subtitle: 'Chapter 4',
    startedAt: '2026-12-29T10:00:00Z',
    durationSeconds: 1500,
    data: { pages: 12 },
  });
  assert.deepEqual(payload, {
    type: 'study_session',
    external_id: 'session-42',
    title: 'Rust Ownership',
    subtitle: 'Chapter 4',
    started_at: '2026-12-29T10:00:00Z',
    duration_s: 1500,
    data: { pages: 12 },
  });

  // Minimal event with epoch seconds omits optional keys
  const minimal = buildIngestEventPayload({
    type: 'read',
    externalId: 'ch-1',
    title: 'Dune',
    startedAt: 1_766_000_000,
  });
  assert.deepEqual(minimal, {
    type: 'read',
    external_id: 'ch-1',
    title: 'Dune',
    started_at: 1_766_000_000,
  });

  assert.throws(
    () => buildIngestEventPayload({ type: 'BadType', externalId: 'x1', title: 'T', startedAt: 1 }),
    TypeError
  );
  assert.throws(
    () => buildIngestEventPayload({ type: 'read', externalId: 'has space', title: 'T', startedAt: 1 }),
    TypeError
  );
  assert.throws(
    () => buildIngestEventPayload({ type: 'read', externalId: 'x1', title: '   ', startedAt: 1 }),
    RangeError
  );
  assert.throws(
    () => buildIngestEventPayload({ type: 'read', externalId: 'x1', title: 'T', startedAt: 'bad-date' }),
    TypeError
  );
  assert.throws(
    () => buildIngestEventPayload({ type: 'read', externalId: 'x1', title: 'T', startedAt: 1, durationSeconds: 86_401 }),
    RangeError
  );
  assert.throws(
    () => buildIngestEventPayload({ type: 'read', externalId: 'x1', title: 'T', startedAt: 1, data: [] }),
    TypeError
  );
});

test('normalizeBaseUrl allows https and loopback http, rejects remote http and URL parts', () => {
  assert.equal(normalizeBaseUrl('http://127.0.0.1:8765/'), 'http://127.0.0.1:8765');
  assert.equal(normalizeBaseUrl('http://[::1]:8765/prefix/'), 'http://[::1]:8765/prefix');
  assert.equal(normalizeBaseUrl('https://kapi.example.test'), 'https://kapi.example.test');
  assert.throws(() => normalizeBaseUrl('http://kapi.example.test'), TypeError);
  assert.throws(() => normalizeBaseUrl('https://user:pass@kapi.example.test'), TypeError);
  assert.throws(() => normalizeBaseUrl('https://kapi.example.test?a=1'), TypeError);
  assert.throws(() => normalizeBaseUrl('https://kapi.example.test#frag'), TypeError);
});

test('pushIngestEvent posts validated JSON with Bearer auth and surfaces errors without leaking token', async () => {
  const calls = [];
  const fetchImpl = async (url, init) => {
    calls.push({ url, init });
    return mockResponse(200, { accepted: 1, deduplicated: 0, paused: 0, event_id: 'evt-1' });
  };
  const event = buildIngestEventPayload({
    type: 'read',
    externalId: 'koreader-1',
    title: 'Solaris',
    startedAt: '2026-12-29T10:00:00Z',
    durationSeconds: 1800,
  });

  const result = await pushIngestEvent({ baseUrl: BASE_URL, token: EXAMPLE_TOKEN, event, fetchImpl });
  assert.deepEqual(result, { accepted: 1, deduplicated: 0, paused: 0, event_id: 'evt-1' });
  assert.equal(calls.length, 1);
  assert.equal(calls[0].url, `${BASE_URL}/v1/ingest/events`);
  assert.equal(calls[0].init.method, 'POST');
  assert.equal(calls[0].init.redirect, 'error');
  assert.equal(calls[0].init.headers.Authorization, `Bearer ${EXAMPLE_TOKEN}`);
  assert.equal(calls[0].init.headers['Content-Type'], 'application/json');
  assert.deepEqual(JSON.parse(calls[0].init.body), event);

  // HTTP error does not include the token in the thrown error message
  await assert.rejects(
    () => pushIngestEvent({
      baseUrl: BASE_URL,
      token: EXAMPLE_TOKEN,
      event,
      fetchImpl: async () => mockResponse(403, { code: 'FORBIDDEN' }),
    }),
    err => err.status === 403 && err.code === 'FORBIDDEN' && !err.message.includes(EXAMPLE_TOKEN)
  );
});

test('pollChanges paginates via cursor and flags 409 CURSOR_EXPIRED', async () => {
  const seen = [];
  const fetchImpl = async (url, init) => {
    seen.push({ url, auth: init.headers.Authorization, method: init.method, redirect: init.redirect });
    if (seen.length === 1) {
      return mockResponse(200, {
        changes: [{ seq: 1, type: 'event.created', id: 'e1', created_at: 1_766_000_000 }],
        next_cursor: '0123456789abcdef:1',
        has_more: true,
      });
    }
    return mockResponse(409, { code: 'CURSOR_EXPIRED' });
  };

  const page = await pollChanges({ baseUrl: BASE_URL, token: EXAMPLE_TOKEN, limit: 25, fetchImpl });
  assert.equal(page.has_more, true);
  assert.equal(page.next_cursor, '0123456789abcdef:1');
  assert.equal(seen[0].url, `${BASE_URL}/v1/changes?limit=25`);
  assert.equal(seen[0].method, 'GET');
  assert.equal(seen[0].redirect, 'error');
  assert.equal(seen[0].auth, `Bearer ${EXAMPLE_TOKEN}`);

  await assert.rejects(
    () => pollChanges({
      baseUrl: BASE_URL,
      token: EXAMPLE_TOKEN,
      cursor: page.next_cursor,
      limit: 25,
      fetchImpl,
    }),
    err => err.status === 409 && err.code === 'CURSOR_EXPIRED' && err.cursorExpired === true
  );
  assert.equal(seen[1].url, `${BASE_URL}/v1/changes?limit=25&cursor=0123456789abcdef%3A1`);

  await assert.rejects(
    () => pollChanges({ baseUrl: BASE_URL, token: EXAMPLE_TOKEN, limit: 201, fetchImpl }),
    RangeError
  );
});

const fixtureEvent = { type: 'read', external_id: 'fixture-1', title: 'Fixture', started_at: 1 };
const requestOptions = { baseUrl: BASE_URL, token: EXAMPLE_TOKEN, event: fixtureEvent };

test('pushIngestEvent rejects oversized UTF-8 data before making a request', async () => {
  await assert.rejects(pushIngestEvent({
    ...requestOptions,
    event: { ...fixtureEvent, data: { text: 'ş'.repeat(33_000) } },
    fetchImpl: () => assert.fail('An oversized body reached fetch'),
  }), /Ingest JSON body exceeds 65536 bytes/);
});

for (const request of [pushIngestEvent, pollChanges]) {
  test(`${request.name} times out while reading the response and honors caller cancellation`, async () => {
    const fetchImpl = async (_url, { signal }) => new Response(new ReadableStream({
      start(controller) {
        signal.addEventListener('abort', () => controller.error(signal.reason), { once: true });
      },
    }));
    // AbortSignal.timeout uses an unreferenced timer.
    const keepAlive = setTimeout(() => {}, 1000);
    try {
      await assert.rejects(request({ ...requestOptions, timeoutMs: 5, fetchImpl }), { name: 'TimeoutError' });
    } finally {
      clearTimeout(keepAlive);
    }

    const controller = new AbortController();
    const pending = request({ ...requestOptions, signal: controller.signal, fetchImpl });
    controller.abort();
    await assert.rejects(pending, { name: 'AbortError' });
  });

  test(`${request.name} rejects both declared and streamed oversized responses`, async () => {
    const limit = 2 * 1024 * 1024;
    for (const response of [
      new Response('{}', { headers: { 'content-length': String(limit + 1) } }),
      new Response(new ReadableStream({
        start(controller) {
          controller.enqueue(new Uint8Array(limit));
          controller.enqueue(new Uint8Array(1));
          controller.close();
        },
      }), { status: 500, headers: { 'content-length': '1' } }),
    ]) {
      await assert.rejects(request({ ...requestOptions, fetchImpl: async () => response }), /Response body exceeds 2097152 bytes/);
    }
  });
}

test('verifyWebhookDelivery claims only verified sequences once per trusted webhook', async () => {
  const seen = new Set();
  const options = {
    webhookId: 'hook-one',
    async claimDelivery({ webhookId, seq }) {
      const key = JSON.stringify([webhookId, seq]);
      if (seen.has(key)) return false;
      seen.add(key);
      return true;
    },
    secretHex: TEST_SECRET_HEX,
    timestamp: TEST_TIMESTAMP,
    nowSeconds: TEST_TIMESTAMP + 300,
    body: Buffer.from('{"event":"event.created","seq":42}'),
  };
  options.signature = signWebhookPayload(TEST_SECRET_HEX, TEST_TIMESTAMP, options.body);
  assert.equal((await verifyWebhookDelivery({ ...options, body: '{"seq":99}' })).reason, 'signature_mismatch');
  assert.equal((await verifyWebhookDelivery({ ...options, nowSeconds: TEST_TIMESTAMP + 301 })).reason, 'timestamp_out_of_window');
  assert.equal(seen.size, 0);

  const results = await Promise.all([verifyWebhookDelivery(options), verifyWebhookDelivery(options)]);
  assert.deepEqual(results, [{ ok: true, reason: null }, { ok: false, reason: 'duplicate_delivery' }]);
  assert.equal((await verifyWebhookDelivery({ ...options, webhookId: 'hook-two' })).ok, true);

  const body = '{"seq":9007199254740992}';
  const signature = signWebhookPayload(TEST_SECRET_HEX, TEST_TIMESTAMP, body);
  assert.equal((await verifyWebhookDelivery({ ...options, body, signature })).reason, 'invalid_seq');
});
