import assert from 'node:assert/strict';
import test from 'node:test';
import { hardcoverCard } from '../assets/views/hardcover.js';

const descendants = node => [node, ...node.children.flatMap(descendants)];
const byId = (node, id) => descendants(node).find(item => item.id === id);
const button = (node, label) => descendants(node).find(item => item.tag === 'button' && item.textContent === label);
const submit = node => descendants(node).find(item => item.tag === 'form').handlers.submit({ preventDefault() {} });
const deferred = () => { let resolve, reject; const promise = new Promise((yes, no) => { resolve = yes; reject = no; }); return { promise, resolve, reject }; };

function fixtureDOM(t) {
  class Element {
    constructor(tag) { this.tag = tag; this.children = []; this.attrs = {}; this.handlers = {}; this.value = ''; this.checked = false; this.isConnected = true; }
    setAttribute(name, value) { this.attrs[name] = value; if (['id', 'value', 'placeholder'].includes(name)) this[name] = value; }
    removeAttribute(name) { delete this.attrs[name]; }
    addEventListener(name, handler) { this.handlers[name] = handler; }
    append(...children) { for (const child of children) { child.parent = this; this.children.push(child); } }
    replaceChildren(...children) { this.children = []; this.append(...children); }
    get textContent() { return this.content ?? this.children.map(child => child.textContent).join(''); }
    set textContent(value) { this.replaceChildren(); this.content = value; }
    remove() { this.isConnected = false; if (this.parent) this.parent.children = this.parent.children.filter(child => child !== this); }
    showModal() { this.open = true; }
    close() { this.open = false; this.handlers.close?.(); }
  }
  for (const [name, value] of Object.entries({ Node: Element, document: { body: new Element('body'), createElement: tag => new Element(tag), createTextNode: value => Object.assign(new Element('#text'), { textContent: value }) } })) {
    const previous = Object.getOwnPropertyDescriptor(globalThis, name);
    Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
    t.after(() => { if (previous) Object.defineProperty(globalThis, name, previous); else delete globalThis[name]; });
  }
  return document.body;
}

async function fixture(t, options = {}) {
  const body = fixtureDOM(t), calls = [], notifications = [];
  const state = { settings: { enabled: false, poll_seconds: 60, token_set: true }, status: { state: 'off', reason: null }, refreshes: 0, hook: null, ...options };
  const controller = new AbortController();
  const ctx = {
    signal: controller.signal,
    notify: (...args) => notifications.push(args),
    refreshOverview: () => state.refreshes++,
    async api(path, request = {}) {
      const call = { path, method: request.method ?? 'GET', body: request.body ? { ...request.body } : undefined, ref: request.body };
      calls.push(call);
      const intercepted = state.hook?.(call);
      if (intercepted !== undefined) return await intercepted;
      if (call.method === 'POST') return { ok: true, reason: null };
      if (call.method === 'DELETE') return { deleted: 3 };
      if (call.method === 'PUT') {
        state.settings = { ...state.settings, enabled: call.body.enabled, poll_seconds: call.body.poll_seconds, token_set: Boolean(call.body.token) || state.settings.token_set };
        state.status = { state: call.body.enabled ? 'degraded' : 'off', reason: call.body.enabled ? 'hardcover_sync_pending' : null };
      }
      return structuredClone({ settings: state.settings, status: state.status });
    },
  };
  const view = await hardcoverCard(ctx);
  body.append(view.node);
  return { view, state, calls, notifications, controller, dialog: () => body.children.find(node => node.tag === 'dialog'), writes: () => calls.filter(call => call.method !== 'GET') };
}

test('Hardcover card preserves local design and explains scope without external images', async t => {
  const f = await fixture(t), node = f.view.node;
  assert.equal(byId(node, 'hc-enabled').checked, false);
  assert.equal(byId(node, 'hc-token').attrs.type, 'password');
  assert.equal(byId(node, 'hc-token').value, '');
  assert.equal(byId(node, 'hc-token').placeholder, 'Kayıtlı');
  assert.deepEqual([byId(node, 'hc-poll').attrs.min, byId(node, 'hc-poll').attrs.max], ['60', '3600']);
  assert.match(node.textContent, /tüm kütüphaneyi sınırlı turlarla/);
  assert.match(node.textContent, /Okuma süresi hesaplanmaz/);
  assert.equal(descendants(node).some(item => ['img', 'script', 'iframe'].includes(item.tag)), false);
});

test('saving omits blank token and token_set; new token is cleared and never echoed', async t => {
  const f = await fixture(t), node = f.view.node, token = byId(node, 'hc-token');
  byId(node, 'hc-enabled').checked = true;
  byId(node, 'hc-poll').value = '120';
  token.value = '  ';
  await submit(node);
  assert.deepEqual(f.writes()[0].body, { enabled: true, poll_seconds: 120 });
  assert.equal(token.value, '');
  assert.match(node.textContent, /Kütüphane aktarımı sürüyor/);
  token.value = 'fixture-private-token';
  await submit(node);
  assert.equal(f.writes()[1].body.token, 'fixture-private-token');
  assert.equal(f.writes()[1].ref.token, undefined);
  assert.equal(token.value, '');
  assert.doesNotMatch(node.textContent, /fixture-private-token/);
  assert.equal(f.state.refreshes, 2);
});

test('test uses candidate without PUT, then saved fallback; erases candidate after testing', async t => {
  const f = await fixture(t), node = f.view.node, token = byId(node, 'hc-token');
  token.value = 'Bearer fixture-candidate';
  await button(node, 'Bağlantıyı dene').handlers.click();
  assert.deepEqual(f.writes().map(({ method, body }) => ({ method, body })), [{ method: 'POST', body: { token: 'Bearer fixture-candidate' } }]);
  assert.equal(f.writes()[0].ref.token, undefined);
  assert.equal(token.value, '');
  assert.match(node.textContent, /bağlantısı çalışıyor/);
  await button(node, 'Bağlantıyı dene').handlers.click();
  assert.deepEqual(f.writes()[1].body, {});
  assert.equal(f.state.refreshes, 0);
});

const codes = ['auth_required', 'invalid_token', 'forbidden', 'graphql_error', 'http_error', 'rate_limited', 'invalid_response', 'unavailable', 'sync_pending', 'sync_limit'];
for (const code of codes) test(`fixed ${code} reason is localized`, async t => {
  const reason = `hardcover_${code}`;
  const f = await fixture(t, { status: { state: 'degraded', reason } });
  f.state.hook = call => call.method === 'POST' ? { ok: false, reason } : undefined;
  await button(f.view.node, 'Bağlantıyı dene').handlers.click();
  assert.doesNotMatch(f.view.node.textContent, /hardcover_|Kaynak durumu kontrol edilemedi|Bağlantı kontrol edilemedi/);
});

test('unknown status and API errors cannot echo remote text or secrets and allow retry', async t => {
  const sentinel = '<img src=x onerror=fixture-private-token>';
  const f = await fixture(t, { status: { state: 'degraded', reason: sentinel } });
  const node = f.view.node, token = byId(node, 'hc-token');
  f.state.hook = () => { throw new Error(sentinel); };
  token.value = 'fixture-private-token';
  await submit(node);
  assert.equal(token.value, '');
  assert.equal(button(node, 'Ayarları kaydet').disabled, false);
  assert.match(node.textContent, /İşlem tamamlanamadı. Yeniden dene/);
  assert.doesNotMatch(node.textContent, /fixture-private-token|<img/);
  f.state.hook = call => call.method === 'POST' ? { ok: false, reason: sentinel } : undefined;
  await button(node, 'Bağlantıyı dene').handlers.click();
  assert.match(node.textContent, /Bağlantı kontrol edilemedi/);
  assert.equal(descendants(node).find(item => item.attrs.role === 'alert').hidden, true);
  f.state.hook = null;
  await submit(node);
  assert.match(node.textContent, /Ayarlar kaydedildi/);
});

test('rate-limit failure is retryable without automatic requests', async t => {
  const f = await fixture(t), node = f.view.node;
  f.state.hook = () => { throw Object.assign(new Error('private'), { status: 429, retryAfter: 3 }); };
  await button(node, 'Bağlantıyı dene').handlers.click();
  assert.match(node.textContent, /bekleyip yeniden dene/);
  assert.doesNotMatch(node.textContent, /Bağlantı deneniyor|İşlem sürüyor/);
  assert.equal(button(node, 'Bağlantıyı dene').disabled, false);
  assert.equal(f.writes().length, 1);
  f.state.hook = null;
  await button(node, 'Bağlantıyı dene').handlers.click();
  assert.match(node.textContent, /bağlantısı çalışıyor/);
});

test('purge requires confirmation, cancel sends nothing, failure keeps retry open', async t => {
  const f = await fixture(t), node = f.view.node;
  await button(node, 'kapi’deki Hardcover verisini sil').handlers.click();
  assert.equal(f.writes().length, 0);
  assert.match(f.dialog().textContent, /Token ve Hardcover hesabındaki veriler korunur/);
  await button(f.dialog(), 'Vazgeç').handlers.click();
  assert.equal(f.dialog(), undefined);
  assert.equal(f.writes().length, 0);
  await button(node, 'kapi’deki Hardcover verisini sil').handlers.click();
  f.state.hook = () => { throw new Error('private'); };
  await button(f.dialog(), 'Veriyi sil').handlers.click();
  assert.match(f.dialog().textContent, /İşlem tamamlanamadı/);
  assert.equal(button(f.dialog(), 'Veriyi sil').disabled, false);
  f.state.hook = null;
  await button(f.dialog(), 'Veriyi sil').handlers.click();
  assert.equal(f.writes().at(-1).path, '/v1/sources/hardcover/data');
  assert.equal(f.writes().at(-1).method, 'DELETE');
  assert.equal(f.dialog(), undefined);
  assert.equal(f.state.refreshes, 1);
  assert.deepEqual(f.notifications, [['kapi’deki Hardcover verisi silindi.']]);
});

for (const operation of ['save', 'test', 'purge']) for (const outcome of ['resolve', 'reject']) test(`pending ${operation}/${outcome} ignores late response after dispose and blocks duplicate actions`, async t => {
  const f = await fixture(t), node = f.view.node, token = byId(node, 'hc-token');
  const response = deferred();
  f.state.hook = () => response.promise;
  token.value = 'fixture-inflight-secret';
  let pending;
  if (operation === 'save') pending = submit(node);
  else if (operation === 'test') pending = button(node, 'Bağlantıyı dene').handlers.click();
  else {
    await button(node, 'kapi’deki Hardcover verisini sil').handlers.click();
    pending = button(f.dialog(), 'Veriyi sil').handlers.click();
  }
  assert.equal(button(node, 'Ayarları kaydet').disabled, true);
  assert.equal(button(node, 'Bağlantıyı dene').disabled, true);
  assert.match(node.textContent, /İşlem sürüyor/);
  await submit(node);
  await button(node, 'Bağlantıyı dene').handlers.click();
  assert.equal(f.writes().length, 1);
  f.view.dispose();
  assert.equal(token.value, '');
  assert.equal(f.writes()[0].ref?.token, undefined);
  const before = node.textContent;
  if (outcome === 'resolve') response.resolve({ settings: { enabled: true, poll_seconds: 600, token_set: true }, status: { state: 'ok' }, ok: true, deleted: 3 });
  else response.reject(new Error('late secret'));
  await pending;
  assert.equal(node.textContent, before);
  assert.equal(token.value, '');
  assert.equal(f.dialog(), undefined);
  assert.equal(f.state.refreshes, 0);
  assert.deepEqual(f.notifications, []);
  await submit(node);
  assert.equal(f.writes().length, 1);
});

test('aborted initial load returns an inert card', async t => {
  fixtureDOM(t);
  const controller = new AbortController(), response = deferred(), calls = [];
  const pending = hardcoverCard({ signal: controller.signal, api: async (...args) => { calls.push(args); return response.promise; } });
  controller.abort();
  response.resolve({ settings: { enabled: false, poll_seconds: 60, token_set: false }, status: { state: 'off' } });
  const view = await pending;
  assert.equal(button(view.node, 'Ayarları kaydet').disabled, true);
  await submit(view.node);
  assert.equal(calls.length, 1);
  view.dispose();
});

test('initial load failure propagates so the route can offer retry', async t => {
  fixtureDOM(t);
  await assert.rejects(hardcoverCard({ api: async () => { throw new Error('Fixture load failure'); } }), /Fixture load failure/);
});

for (const reason of ['__proto__', 'toString']) test(`inherited ${reason} reason uses fixed fallback`, async t => {
  const f = await fixture(t, { status: { state: 'degraded', reason } });
  assert.match(f.view.node.textContent, /Kaynak durumu kontrol edilemedi/);
  f.state.hook = () => ({ ok: false, reason });
  await button(f.view.node, 'Bağlantıyı dene').handlers.click();
  assert.match(f.view.node.textContent, /Bağlantı kontrol edilemedi/);
});

test('route abort immediately clears an inflight token and ignores later success', async t => {
  const f = await fixture(t), response = deferred(), node = f.view.node;
  f.state.hook = () => response.promise;
  byId(node, 'hc-token').value = 'abort-secret';
  const pending = submit(node);
  f.controller.abort();
  assert.equal(byId(node, 'hc-token').value, '');
  assert.equal(f.writes()[0].ref.token, undefined);
  const before = node.textContent;
  response.resolve({ settings: { enabled: true, poll_seconds: 60, token_set: true }, status: { state: 'ok' } });
  await pending;
  assert.equal(node.textContent, before);
  assert.equal(f.state.refreshes, 0);
  f.view.dispose();
});
