import test from 'node:test';
import assert from 'node:assert/strict';

// Dil, modül yüklenirken bir kez okunur; bu dosya kendi sürecinde İngilizceyle başlar.
const store = new Map([['kapi.lang', 'en']]);
globalThis.localStorage = { getItem: key => store.get(key) ?? null, setItem: (key, value) => store.set(key, String(value)) };

test('panel reads the shared language preference and renders English labels', async () => {
  const { lang, L, locale } = await import('../assets/i18n.js');
  assert.equal(lang, 'en');
  assert.equal(L('Kaydet', 'Save'), 'Save');
  assert.equal(locale(), 'en-US');
  const { stateLabel } = await import('../assets/format.js');
  assert.equal(stateLabel('ok'), 'Connected');
  const { eventTypes, ruleFields } = await import('../assets/views/view-policy.js');
  assert.equal(eventTypes.listen, 'Listening');
  assert.equal(ruleFields.domain, 'Website');
});

test('the legacy app key is honoured when the shared key is missing', async () => {
  store.delete('kapi.lang');
  store.set('kapi-app.lang', 'en');
  const { lang } = await import(`../assets/i18n.js?legacy=${Date.now()}`);
  assert.equal(lang, 'en');
});

test('locked 503 error uses English text when English is active', async () => {
  const { api } = await import('../assets/api.js');
  const prevFetch = globalThis.fetch;
  globalThis.fetch = async () => new Response(JSON.stringify({ code: 'LOCKED' }), { status: 503, headers: { 'Content-Type': 'application/json' } });
  try {
    await assert.rejects(api('/v1/status'), { message: 'kapi is locked' });
  } finally {
    globalThis.fetch = prevFetch;
  }
});
