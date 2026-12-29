import assert from 'node:assert/strict';
import test from 'node:test';
import { api, ApiError, onAuthChange, query } from '../assets/api.js';
import { duration, ago, date, todayRange, pauseText } from '../assets/format.js';
import { connectStream } from '../assets/sse.js';
import { sourceEntries } from '../assets/views/ui.js';

function setGlobal(t, name, value) {
  const descriptor = Object.getOwnPropertyDescriptor(globalThis, name);
  Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
  t.after(() => {
    if (descriptor) Object.defineProperty(globalThis, name, descriptor);
    else delete globalThis[name];
  });
}

const descendants = node => [node, ...node.children.flatMap(descendants)];
const findButton = (node, label) => descendants(node).find(item => item.tag === 'button' && item.textContent === label);

function fixtureDOM(t) {
  class Element {
    constructor(tag) { this.tag = tag; this.children = []; this.attrs = {}; this.handlers = {}; this.value = ''; this.checked = false; this.isConnected = true; }
    setAttribute(name, value) { this.attrs[name] = value; if (['id', 'value', 'placeholder'].includes(name)) this[name] = value; }
    removeAttribute(name) { delete this.attrs[name]; }
    addEventListener(name, handler) { this.handlers[name] = handler; }
    append(...children) { for (const child of children) { child.parent = this; this.children.push(child); } }
    replaceChildren(...children) { this.children.forEach(child => { child.parent = null; }); this.children = []; this.append(...children); }
    get textContent() { return this.content ?? this.children.map(child => child.textContent).join(''); }
    set textContent(value) { this.replaceChildren(); this.content = value; }
    remove() { this.isConnected = false; if (this.parent) this.parent.children = this.parent.children.filter(child => child !== this); this.parent = null; }
    focus() { doc.activeElement = this; }
    scrollIntoView() { this.scrolled = true; }
    setCustomValidity(message) { this.validationMessage = message; }
    reportValidity() { this.reported = true; return !this.validationMessage; }
    select() { this.selectionStart = 0; this.selectionEnd = this.value.length; }
    showModal() { this.open = true; this.previousFocus = doc.activeElement; (descendants(this).find(node => node.autofocus) ?? this).focus(); }
    close() { this.open = false; this.previousFocus?.focus(); this.handlers.close?.(); }
  }
  const body = new Element('body');
  setGlobal(t, 'Node', Element);
  const doc = {
    body, activeElement: body, createElement: tag => new Element(tag),
    createTextNode: value => Object.assign(new Element('#text'), { textContent: value }),
  };
  setGlobal(t, 'document', doc);
  return body;
}

function fixtureTimers(t) {
  let now = 0;
  let next = 0;
  const timers = new Map();
  t.mock.method(Date, 'now', () => now);
  t.mock.method(globalThis, 'setTimeout', (fn, delay) => {
    const id = ++next;
    timers.set(id, { fn, delay, at: now + delay });
    return id;
  });
  t.mock.method(globalThis, 'clearTimeout', id => timers.delete(id));
  return {
    timers,
    async advance(ms) {
      const until = now + ms;
      while (true) {
        const [id, timer] = [...timers].sort((a, b) => a[1].at - b[1].at)[0] ?? [];
        if (!timer || timer.at > until) break;
        now = timer.at;
        timers.delete(id);
        await timer.fn();
      }
      now = until;
    },
  };
}

test('API sends cookie session, fresh CSRF and JSON for every write method', async t => {
  setGlobal(t, 'document', { cookie: 'other=1; kapi_csrf=first%2Bvalue' });
  const calls = [];
  t.mock.method(globalThis, 'fetch', async (path, options) => {
    calls.push({ path, ...options });
    return new Response(null, { status: 204 });
  });
  for (const method of ['POST', 'PUT', 'DELETE']) {
    assert.equal(await api('/v1/rules', { method, body: { field: 'app', value: '<img>' } }), null);
    const call = calls.at(-1);
    assert.equal(call.headers['X-Kapi-CSRF'], 'first+value');
    assert.equal(call.headers['Content-Type'], 'application/json');
    assert.equal(call.credentials, 'same-origin');
    assert.equal(call.cache, 'no-store');
    assert.equal(call.redirect, 'error');
    assert.deepEqual(JSON.parse(call.body), { field: 'app', value: '<img>' });
  }
  document.cookie = 'kapi_csrf=rotated';
  await api('/v1/resume', { method: 'POST' });
  assert.equal(calls.at(-1).headers['X-Kapi-CSRF'], 'rotated');
  document.cookie = 'kapi_csrf=%badencoding';
  await api('/v1/panel/logout', { method: 'POST' });
  assert.equal(calls.at(-1).headers['X-Kapi-CSRF'], '');
  document.cookie = 'other=1; __Host-kapi_csrf=host%2Bvalue';
  await api('/v1/resume', { method: 'POST' });
  assert.equal(calls.at(-1).headers['X-Kapi-CSRF'], 'host+value');
});

test('auth errors route to login or lock, and login failure stays in the form', async t => {
  setGlobal(t, 'document', { cookie: '' });
  let status = 401;
  const changes = [];
  onAuthChange(value => changes.push(value));
  t.mock.method(globalThis, 'fetch', async () => Response.json({ detail: 'generic' }, { status }));
  await assert.rejects(api('/v1/status'), error => error instanceof ApiError && error.status === 401);
  assert.deepEqual(changes, [false]);
  await assert.rejects(api('/v1/panel/login', { method: 'POST', login: true, body: { password: 'fixture' } }), { message: 'Parola yanlış' });
  assert.deepEqual(changes, [false]);
  status = 503;
  await assert.rejects(api('/v1/status'), { message: 'kapi kilitli' });
  assert.deepEqual(changes, [false, true]);
});

test('Retry-After seconds and HTTP dates produce a countdown', async t => {
  let retry = '12';
  t.mock.method(globalThis, 'fetch', async () => Response.json({}, { status: 429, headers: { 'Retry-After': retry } }));
  await assert.rejects(api('/v1/panel/session'), error => error.retryAfter === 12);
  retry = new Date(Date.now() + 20000).toUTCString();
  await assert.rejects(api('/v1/panel/session'), error => error.retryAfter >= 19 && error.retryAfter <= 20);
});

test('network failure is generic and stale aborted responses cannot log out a new session', async t => {
  const changes = [];
  onAuthChange(value => changes.push(value));
  t.mock.method(globalThis, 'fetch', async () => { throw new Error('private fixture data'); });
  await assert.rejects(api('/v1/status'), error => error.status === 0 && !error.message.includes('private'));
  const controller = new AbortController();
  globalThis.fetch = async () => {
    controller.abort();
    return Response.json({}, { status: 401 });
  };
  await assert.rejects(api('/v1/status', { signal: controller.signal }), { name: 'AbortError' });
  assert.deepEqual(changes, []);
});

test('Turkish formatting and source normalization handle missing values', () => {
  assert.equal(duration(5040), '1 sa 24 dk');
  assert.equal(duration(-1), '0 dk');
  assert.equal(duration(NaN), '0 dk');
  assert.equal(duration(25), '<1 dk');
  assert.equal(ago(null), 'henüz yok');
  assert.equal(date('invalid'), 'Henüz yok');
  assert.match(pauseText({ kapi: { paused: true, paused_until: null } }), /Süresiz/);
  const range = todayRange();
  assert.equal(new Date(range.start).getHours(), 0);
  assert.equal(new Date(range.end).getHours(), 0);
  assert.ok(new Date(range.start) < new Date(range.end));
  assert.deepEqual(sourceEntries({ sources: { activitywatch: { enabled: true } } }), [{ name: 'activitywatch', enabled: true }]);
  assert.deepEqual(sourceEntries([{ name: 'activitywatch', enabled: false }, null]), [{ name: 'activitywatch', enabled: false }]);
  assert.deepEqual(sourceEntries(null), []);
  assert.match(query('/v1/usage', { name: 'a&b' }), /a%26b/);
});

test('SSE parses events, backs off, refreshes on reconnect and closes on lock', t => {
  const instances = [];
  class MockSource {
    constructor(path, options) {
      assert.equal(path, '/v1/stream');
      assert.equal(options.withCredentials, true);
      this.handlers = new Map();
      instances.push(this);
    }
    addEventListener(name, handler) { this.handlers.set(name, handler); }
    close() { this.closed = true; }
  }
  setGlobal(t, 'EventSource', MockSource);
  let nextTimer = 1;
  const timers = new Map();
  t.mock.method(globalThis, 'setTimeout', (fn, delay) => {
    const id = nextTimer++;
    timers.set(id, { fn, delay });
    return id;
  });
  t.mock.method(globalThis, 'clearTimeout', id => timers.delete(id));
  const events = [];
  const connections = [];
  let reconnected = 0;
  let locked = false;
  const stop = connectStream({
    onEvent: (...args) => events.push(args), onConnection: value => connections.push(value),
    onReconnect: () => reconnected++, onLocked: () => { locked = true; },
  });
  instances[0].onopen();
  instances[0].handlers.get('now')({ data: '{"app":{"name":"<b>fixture</b>"}}' });
  instances[0].handlers.get('event')({ data: 'invalid' });
  assert.deepEqual(events, [['now', { app: { name: '<b>fixture</b>' } }]]);
  instances[0].handlers.get('productivity')({ data: '{}' });
  assert.deepEqual(events.at(-1), ['productivity', {}]);
  instances[0].onerror();
  assert.equal(instances[0].closed, true);
  assert.equal(timers.size, 1);
  const [id, timer] = [...timers][0];
  assert.ok(timer.delay >= 1000 && timer.delay < 1400);
  timers.delete(id);
  timer.fn();
  instances[1].onopen();
  assert.ok(reconnected > 0);
  instances[1].handlers.get('locked')();
  assert.equal(locked, true);
  assert.equal(instances[1].closed, true);
  stop();
  assert.equal(timers.size, 0);
  assert.deepEqual(connections, ['connecting', 'live', 'offline', 'connecting', 'live']);
});

test('Last.fm card keeps keys write-only, consumes backfill and localizes reasons', async t => {
  const { lastfmCard } = await import('../assets/views/lastfm.js');
  class Element {
    constructor(tag) { this.tag = tag; this.children = []; this.attrs = {}; this.handlers = {}; this.value = ''; this.checked = false; this.isConnected = true; }
    setAttribute(name, value) { this.attrs[name] = value; if (['id', 'value', 'placeholder'].includes(name)) this[name] = value; }
    addEventListener(name, handler) { this.handlers[name] = handler; }
    append(...children) { this.children.push(...children); }
    remove() { this.isConnected = false; }
    showModal() { this.open = true; }
    close() { this.open = false; this.handlers.close?.(); }
  }
  const body = new Element('body');
  setGlobal(t, 'Node', Element);
  setGlobal(t, 'document', {
    body, createElement: tag => new Element(tag),
    createTextNode: value => Object.assign(new Element('#text'), { textContent: value }),
  });
  const calls = [];
  let refreshes = 0;
  let settings = { enabled: false, username: 'fixture-user', api_key_set: true, poll_seconds: 30, backfill_on_first_enable: 'none', backfill_days: 0 };
  let fail = false;
  const ctx = {
    refreshOverview() { refreshes++; }, notify() {},
    async api(path, options) {
      calls.push({ path, method: options?.method, body: options?.body ? { ...options.body } : undefined });
      if (options?.method === 'PUT') {
        if (fail) throw new Error('Bağlantı kurulamadı.');
        const { api_key, ...rest } = options.body;
        settings = { ...settings, ...rest, backfill_on_first_enable: 'none', backfill_days: 0 };
      }
      if (options?.method === 'DELETE') return { deleted: 3 };
      return { settings, status: { state: 'degraded', reason: 'lastfm_rate_limited' } };
    },
  };
  const view = await lastfmCard(ctx);
  const all = node => [node, ...node.children.flatMap(all)];
  const nodes = all(view.node);
  const byId = id => nodes.find(node => node.id === id);
  const key = byId('lf-key');
  assert.equal(key.attrs.type, 'password');
  assert.equal(key.value, '');
  assert.equal(key.placeholder, 'kayıtlı');
  assert.ok(nodes.some(node => node.textContent?.includes('istek sınırına')));
  byId('lf-enabled').checked = true;
  assert.equal(byId('lf-backfill'), undefined);
  const form = nodes.find(node => node.tag === 'form');
  form.handlers.submit({ preventDefault() {} });
  await new Promise(resolve => setImmediate(resolve));
  const first = calls.find(call => call.method === 'PUT');
  assert.equal(first.body.api_key, undefined);
  assert.equal(first.body.api_key_set, undefined);
  assert.equal(first.body.enabled, true);
  assert.equal(first.body.backfill_on_first_enable, undefined);
  assert.equal(first.body.backfill_days, undefined);
  assert.equal(refreshes, 1);
  key.value = 'a'.repeat(32);
  form.handlers.submit({ preventDefault() {} });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(calls.at(-1).body.api_key, 'a'.repeat(32));
  assert.equal(key.value, '');
  fail = true;
  key.value = 'b'.repeat(32);
  form.handlers.submit({ preventDefault() {} });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(key.value, '');
  key.value = 'c'.repeat(32);
  view.dispose();
  assert.equal(key.value, '');
});

for (const withSecret of [false, true]) test(`sources page keeps optional Trakt secret write-only (${withSecret}) and disposes auth polling`, async t => {
  const { sourcesView } = await import('../assets/views/sources.js');
  const body = fixtureDOM(t);
  const timers = new Map();
  let nextTimer = 0;
  t.mock.method(globalThis, 'setTimeout', (fn, delay) => {
    const id = ++nextTimer;
    timers.set(id, { fn, delay });
    return id;
  });
  t.mock.method(globalThis, 'clearTimeout', id => timers.delete(id));
  const calls = [];
  let completeTest;
  let authResult = { state: 'pending' };
  const settings = {
    activitywatch: { enabled: false, poll_seconds: 5, browser_apps: [] },
    lastfm: { enabled: false, username: 'fixture-user', api_key_set: true, poll_seconds: 30 },
    listenbrainz: { enabled: false, username: 'fixture-user', user_agent: 'kapi/0.0.1 (maintainer@example.org)', poll_seconds: 30, backfill_on_first_enable: 'none', backfill_days: 0 },
    trakt: { enabled: false, client_id_set: true, client_secret_set: withSecret, poll_seconds: 60 },
    steam: { enabled: false, api_key_set: true, steamid64_set: true, poll_seconds: 300 },
    hardcover: { enabled: false, token_set: true, poll_seconds: 60 },
  };
  const ctx = {
    refreshOverview() {}, notify() {},
    async api(path, options) {
      calls.push({ path, ...options });
      if (path.endsWith('/test')) return new Promise(resolve => { completeTest = resolve; });
      if (path === '/v1/sources') return { sources: Object.keys(settings).map(name => ({ name })) };
      if (path === '/v1/media/config') return { tmdb_enabled: false, music_enabled: false, user_agent: '', tmdb_token_set: false };
      if (path === '/v1/sources/trakt/auth') return options?.method === 'POST'
        ? { user_code: 'ABCD1234', verification_url: 'https://auth.trakt.tv/activate', expires_in: 120 }
        : authResult;
      const name = path.split('/').at(-1);
      assert.ok(name in settings, path);
      return { settings: settings[name], status: { state: 'off' } };
    },
  };
  const view = await sourcesView(ctx);
  const all = node => [node, ...node.children.flatMap(all)];
  const nodes = all(view.node);
  const text = node => node.textContent ?? node.children.map(text).join('');
  const byId = id => nodes.find(node => node.id === id);
  const titles = nodes.filter(node => node.className === 'source-card-name').map(text);
  for (const name of ['ActivityWatch', 'Last.fm', 'ListenBrainz', 'Trakt', 'Steam', 'Hardcover', 'TMDB', 'MusicBrainz ve albüm kapakları', 'IGDB']) assert.ok(titles.includes(name));
  assert.equal(nodes.filter(node => node.tag === 'form').length, 9);
  assert.equal(nodes.filter(node => node.className === 'soon').length, 0);
  assert.ok(!titles.includes('Diğer kaynaklar'));
  // Sources are grouped by category (no collapsed "more" box); every group has a heading and a list.
  const groups = nodes.filter(node => node.className === 'source-group');
  assert.deepEqual(groups.map(group => text(all(group).find(node => node.className === 'source-group-title'))), ['Müzik', 'Dizi ve film', 'Oyun', 'Kitap', 'Kullanım ve çalışma', 'Zenginleştirme']);
  assert.ok(!nodes.some(node => node.tag === 'details' && node.className === 'more' && text(node).startsWith('Daha fazla kaynak')));
  const inGroup = title => groups.findIndex(group => all(group).some(node => node.className === 'source-card-name' && text(node) === title));
  assert.deepEqual(['Last.fm', 'ListenBrainz', 'Trakt', 'Steam', 'Hardcover', 'ActivityWatch', 'TMDB', 'MusicBrainz ve albüm kapakları', 'IGDB'].map(inGroup), [0, 0, 1, 2, 3, 4, 5, 5, 5]);
  for (const id of ['lf-key', 'trakt-id', 'trakt-secret', 'steam-key', 'hc-token']) {
    assert.equal(byId(id).attrs.type, 'password');
    assert.equal(byId(id).value, '');
  }
  // SteamID64 is a plain 17-digit number: shown as text (numeric keyboard), the API key stays a password.
  assert.equal(byId('steam-id').attrs.type, 'text');
  assert.equal(byId('steam-id').attrs.inputmode, 'numeric');
  assert.equal(byId('steam-id').value, '');
  assert.equal(byId('trakt-id').placeholder, 'Kayıtlı');
  assert.equal(byId('trakt-secret').placeholder, withSecret ? 'Kayıtlı' : 'Client Secret');
  assert.ok(nodes.some(node => node.tag === 'label' && text(node) === 'Client Secret (isteğe bağlı)'));
  assert.ok(!byId('trakt-secret').required && !byId('trakt-secret').attrs.required);
  const testButtons = nodes.filter(node => node.tag === 'button' && text(node) === 'Bağlantıyı dene');
  assert.equal(testButtons.length, 6);
  const cases = [
    { name: 'activitywatch', title: 'ActivityWatch', values: { 'aw-base': 'loopback-candidate' }, body: { base_url: 'loopback-candidate' }, response: { ok: true, watchers: { window: true, afk: true, web: false } }, message: 'ActivityWatch çalışıyor · pencere ✓ AFK ✓ web ✗' },
    { name: 'lastfm', title: 'Last.fm', values: { 'lf-user': 'candidate-user', 'lf-key': 'b'.repeat(32) }, body: { username: 'candidate-user', api_key: 'b'.repeat(32) }, response: { ok: true, has_history: false, reason: 'lastfm_no_scrobbles' }, message: 'Bağlantı var ama scrobble geçmişi görünmüyor' },
    { name: 'trakt', title: 'Trakt', values: { 'trakt-id': 'candidate-id' }, body: { client_id: 'candidate-id' }, response: { ok: true, connected_ok: false, secret_checked: false }, message: 'Client ID geçerli. Yeni uygulamalarda Client Secret gerekmez.' },
    { name: 'trakt', title: 'Trakt', values: { 'trakt-id': 'candidate-id', 'trakt-secret': 'candidate-secret' }, body: { client_id: 'candidate-id', client_secret: 'candidate-secret' }, response: { ok: true, connected_ok: false }, message: 'Client ID geçerli. Yeni uygulamalarda Client Secret gerekmez.' },
  ];
  for (const scenario of cases) {
    const section = nodes.filter(node => node.tag === 'section' && all(node).some(child => child.className === 'source-card-name' && text(child) === scenario.title)).at(-1); // en içteki bölüm = kartın kendisi (grup değil)
    const children = all(section);
    const testButton = children.find(node => node.tag === 'button' && text(node) === 'Bağlantıyı dene');
    for (const [id, value] of Object.entries(scenario.values)) byId(id).value = value;
    const count = calls.length;
    const pending = testButton.handlers.click();
    assert.equal(testButton.disabled, true);
    await testButton.handlers.click();
    assert.equal(calls.length, count + 1);
    assert.deepEqual(calls.at(-1), { path: `/v1/sources/${scenario.name}/test`, method: 'POST', body: scenario.body });
    const result = children.find(node => node.textContent === 'Bağlantı deneniyor…');
    assert.equal(result.attrs.role, 'status');
    completeTest(scenario.response);
    await pending;
    assert.equal(testButton.disabled, false);
    assert.ok(result.textContent.includes(scenario.message));
    for (const [id, value] of Object.entries(scenario.values)) assert.equal(byId(id).value, value);
    for (const id of Object.keys(scenario.values)) byId(id).value = '';
    const fallback = testButton.handlers.click();
    assert.deepEqual(calls.at(-1).body, {});
    completeTest({ ok: false, reason: 'private-remote-error' });
    await fallback;
    assert.equal(result.textContent, 'Bağlantı kontrol edilemedi.');
    assert.equal(testButton.disabled, false);
  }
  assert.ok(!calls.some(call => call.method === 'PUT'));
  assert.equal(byId('trakt-backfill'), undefined);
  const form = nodes.find(node => node.tag === 'form' && all(node).includes(byId('trakt-id')));
  form.handlers.submit({ preventDefault() {} });
  await new Promise(resolve => setImmediate(resolve));
  const saved = calls.find(call => call.path === '/v1/sources/trakt' && call.method === 'PUT');
  assert.deepEqual(saved.body, { enabled: false, poll_seconds: 60 });
  assert.equal(timers.size, 1);
  byId('trakt-id').value = 'candidate-id';
  const connect = nodes.find(node => node.tag === 'button' && text(node) === 'Trakt’a bağlan');
  await connect.handlers.click();
  const put = calls.filter(call => call.path === '/v1/sources/trakt' && call.method === 'PUT').at(-1);
  assert.deepEqual(put.body, { enabled: false, poll_seconds: 60, client_id: 'candidate-id' });
  const link = all(body).find(node => node.tag === 'a' && text(node) === 'Trakt onay sayfasını aç');
  assert.equal(link.href ?? link.attrs.href, 'https://auth.trakt.tv/activate');
  authResult = { state: 'none', reason: 'trakt_auth_denied' };
  const [timerId, timer] = [...timers.entries()].find(([, timer]) => timer.delay === 2000);
  timers.delete(timerId);
  await timer.fn();
  assert.ok(all(view.node).some(node => node.textContent?.includes('Bu kod uygulamanın sahibi olmayan bir Trakt hesabıyla onaylandı ya da reddedildi; kodu uygulamayı oluşturduğun hesapla gir.')));
  assert.equal(timers.size, 0);
  authResult = { state: 'pending' };
  await connect.handlers.click();
  assert.equal(timers.size, 2);
  byId('steam-key').value = 'a'.repeat(32);
  byId('steam-id').value = '76561198000000001';
  byId('hc-token').value = 'fixture-private-hardcover-token';
  byId('media-token').value = 'fixture-private-media-token';
  view.dispose();
  assert.equal(timers.size, 0);
  assert.equal(byId('steam-key').value, '');
  assert.equal(byId('steam-id').value, '');
  assert.equal(byId('hc-token').value, '');
  assert.equal(byId('media-token').value, '');
});

async function steamFixture(t, overrides = {}) {
  const { steamCard } = await import('../assets/views/steam.js');
  const body = fixtureDOM(t);
  const calls = [];
  const notifications = [];
  let refreshes = 0;
  const state = {
    settings: { enabled: false, poll_seconds: 300, api_key_set: false, steamid64_set: false },
    status: { state: 'off' },
    test: { ok: true, game_count: 1, now_playing: true },
    ...overrides,
  };
  const ctx = {
    notify(...args) { notifications.push(args); },
    refreshOverview() { refreshes++; },
    async api(path, options) {
      calls.push({ path, method: options?.method, body: options?.body ? { ...options.body } : undefined, original: options?.body });
      if (options?.method && state.pending) return state.pending;
      if (options?.method && state.error) throw state.error;
      if (options?.method === 'PUT') {
        const { api_key, steamid64, ...values } = options.body;
        state.settings = { ...state.settings, ...values, api_key_set: Boolean(api_key) || state.settings.api_key_set, steamid64_set: Boolean(steamid64) || state.settings.steamid64_set };
        state.status = { state: values.enabled ? 'ok' : 'off' };
      }
      if (path.endsWith('/test')) return state.test;
      if (options?.method === 'DELETE') return { deleted: 2 };
      return { settings: { ...state.settings }, status: state.status };
    },
  };
  const view = await steamCard(ctx);
  t.after(() => view.dispose());
  return {
    view, state, calls, notifications, body,
    byId: id => descendants(view.node).find(node => node.id === id),
    button: label => findButton(view.node, label),
    form: descendants(view.node).find(node => node.tag === 'form'),
    refreshes: () => refreshes,
    dialog: () => descendants(body).find(node => node.tag === 'dialog' && node.open),
  };
}

test('ListenBrainz saves only its public-read settings and tests candidates without saving', async t => {
  const { listenbrainzCard } = await import('../assets/views/listenbrainz.js');
  fixtureDOM(t);
  const calls = [];
  let settings = { enabled: false, username: 'fixture-user', user_agent: 'kapi/0.0.1 (maintainer@example.org)', poll_seconds: 30, backfill_on_first_enable: 'none', backfill_days: 0 };
  const view = await listenbrainzCard({ notify() {}, refreshOverview() {}, api: async (path, options = {}) => {
    calls.push({ path, ...options });
    if (path.endsWith('/test')) return { ok: true, has_history: false };
    if (options.method === 'PUT') settings = { ...settings, ...options.body, backfill_on_first_enable: 'none', backfill_days: 0 };
    return { settings, status: { state: 'off' } };
  } });
  const nodes = descendants(view.node), field = id => nodes.find(item => item.id === id);
  assert.equal(nodes.some(item => item.attrs.type === 'password'), false);
  field('lb-user').value = 'candidate-user';
  await findButton(view.node, 'Bağlantıyı dene').handlers.click();
  assert.deepEqual(calls.at(-1).body, { username: 'candidate-user', user_agent: settings.user_agent });
  assert.equal(calls.some(item => item.method === 'PUT'), false);
  assert.match(view.node.textContent, /henüz dinleme kaydı yok/);
  assert.equal(field('lb-backfill'), undefined);
  field('lb-enabled').checked = true;
  await nodes.find(item => item.tag === 'form').handlers.submit({ preventDefault() {} });
  assert.deepEqual(calls.at(-1).body, { username: 'candidate-user', user_agent: settings.user_agent, enabled: true, poll_seconds: 30 });
  view.dispose();
});

for (const mode of ['save', 'test']) test(`ListenBrainz ignores a late ${mode} reply after disposal`, async t => {
  const { listenbrainzCard } = await import('../assets/views/listenbrainz.js');
  fixtureDOM(t);
  let complete;
  const settings = { enabled: false, username: 'fixture-user', user_agent: 'kapi/0.0.1 (maintainer@example.org)', poll_seconds: 30, backfill_on_first_enable: 'none', backfill_days: 0 };
  const view = await listenbrainzCard({ api: async (path, options) => options ? new Promise(resolve => { complete = resolve; }) : { settings, status: { state: 'off' } }, refreshOverview() { throw new Error('Late refresh'); } });
  const pending = mode === 'test' ? findButton(view.node, 'Bağlantıyı dene').handlers.click() : descendants(view.node).find(item => item.tag === 'form').handlers.submit({ preventDefault() {} });
  view.dispose(); const before = view.node.textContent;
  complete({ settings: { ...settings, enabled: true }, status: { state: 'ok' }, ok: true, has_history: true });
  await pending;
  assert.equal(view.node.textContent, before);
});

test('Steam initial settings read fails with a fixed message before Trakt polling starts', async t => {
  const { sourcesView } = await import('../assets/views/sources.js');
  fixtureDOM(t);
  const calls = [];
  await assert.rejects(sourcesView({
    async api(path) {
      calls.push(path);
      if (path === '/v1/sources') return ['activitywatch', 'lastfm', 'steam', 'trakt'].map(name => ({ name }));
      if (path === '/v1/sources/steam') throw new Error('private-initial-error');
      return { settings: { enabled: false }, status: { state: 'off' } };
    },
  }), { message: 'Steam işlemi tamamlanamadı. Bağlantını kontrol edip yeniden dene.' });
  assert.ok(!calls.some(path => path.startsWith('/v1/sources/trakt')));
});

test('Steam saves enabled and poll, preserves omitted secrets and wipes submitted values', async t => {
  const f = await steamFixture(t);
  const key = f.byId('steam-key'), id = f.byId('steam-id');
  assert.equal(key.attrs.type, 'password');
  assert.equal(id.attrs.type, 'text');
  assert.equal(id.attrs.inputmode, 'numeric');
  for (const input of [key, id]) {
    assert.equal(input.value, '');
    assert.ok(!input.required);
  }
  assert.equal(f.byId('steam-poll').attrs.min, '60');
  assert.equal(f.byId('steam-poll').attrs.max, '3600');
  assert.ok(f.view.node.textContent.includes('İlk kütüphane geçmişi süre kaydına çevrilmez'));
  assert.ok(f.view.node.textContent.includes('ilk gördüğü andır'));
  assert.ok(f.view.node.textContent.includes('tahminî'));
  const save = async () => { f.form.handlers.submit({ preventDefault() {} }); await new Promise(resolve => setImmediate(resolve)); };
  await save();
  assert.deepEqual(f.calls.at(-1).body, { enabled: false, poll_seconds: 300 });
  key.value = 'a'.repeat(32); id.value = '76561198000000001';
  f.byId('steam-enabled').checked = true;
  f.byId('steam-poll').value = '600';
  await save();
  assert.deepEqual(f.calls.at(-1).body, { enabled: true, poll_seconds: 600, api_key: 'a'.repeat(32), steamid64: '76561198000000001' });
  assert.deepEqual(f.calls.at(-1).original, { enabled: true, poll_seconds: 600 });
  assert.equal(key.value, ''); assert.equal(id.value, '');
  assert.equal(key.placeholder, 'Kayıtlı'); assert.equal(id.placeholder, 'Kayıtlı');
  assert.equal(descendants(f.view.node).find(node => node.className === 'badge').textContent, 'Bağlı');
  assert.ok(f.view.node.textContent.includes('Ayarlar kaydedildi.'));
  await save();
  assert.deepEqual(f.calls.at(-1).body, { enabled: true, poll_seconds: 600 });
  assert.equal(f.refreshes(), 3);
});

test('Steam tests unsaved candidates and saved fallback without PUT, then wipes both secret fields', async t => {
  const f = await steamFixture(t, { settings: { enabled: false, poll_seconds: 300, api_key_set: true, steamid64_set: true } });
  for (const candidate of [{}, { api_key: 'b'.repeat(32) }, { steamid64: '76561198000000002' }, { api_key: 'c'.repeat(32), steamid64: '76561198000000003' }]) {
    f.byId('steam-key').value = candidate.api_key ?? '';
    f.byId('steam-id').value = candidate.steamid64 ?? '';
    await f.button('Bağlantıyı dene').handlers.click();
    assert.deepEqual(f.calls.at(-1).body, candidate);
    assert.deepEqual(f.calls.at(-1).original, {});
    assert.equal(f.calls.at(-1).method, 'POST');
    assert.equal(f.byId('steam-key').value, ''); assert.equal(f.byId('steam-id').value, '');
    assert.ok(f.view.node.textContent.includes('1 oyun · Şimdi oyun oynanıyor. Ayarlar kaydedilmedi.'));
  }
  f.state.test = { ok: true, game_count: 0, now_playing: false };
  await f.button('Bağlantıyı dene').handlers.click();
  assert.ok(f.view.node.textContent.includes('0 oyun · Şimdi oynanan oyun yok'));
  assert.ok(!f.calls.some(call => call.method === 'PUT'));
  assert.equal(f.refreshes(), 0);
});

for (const operation of ['save', 'test']) for (const status of [0, 400, 403, 429]) test(`Steam ${operation} failure ${status} is fixed and wipes secrets`, async t => {
  const f = await steamFixture(t);
  f.state.error = Object.assign(new Error('private-error-with-key-and-id'), { status });
  f.byId('steam-key').value = 'd'.repeat(32); f.byId('steam-id').value = '76561198000000001';
  if (operation === 'save') {
    f.form.handlers.submit({ preventDefault() {} });
    await new Promise(resolve => setImmediate(resolve));
  } else await f.button('Bağlantıyı dene').handlers.click();
  assert.equal(f.byId('steam-key').value, ''); assert.equal(f.byId('steam-id').value, '');
  assert.ok(!('api_key' in f.calls.at(-1).original) && !('steamid64' in f.calls.at(-1).original));
  assert.ok(!f.view.node.textContent.includes('private-error'));
  const message = { 0: 'Steam işlemi tamamlanamadı.', 400: 'Steam ayarları geçersiz.', 403: 'İşlem doğrulanamadı.', 429: 'Çok fazla deneme.' }[status];
  assert.ok(f.view.node.textContent.includes(message));
  assert.equal(f.button(operation === 'save' ? 'Ayarları kaydet' : 'Bağlantıyı dene').disabled, false);
  assert.equal(f.refreshes(), 0);
});

test('Steam status and connection reasons use fixed helpful messages', async t => {
  const f = await steamFixture(t, { status: { state: 'degraded', reason: 'steam_achievement_import_pending' } });
  assert.ok(f.view.node.textContent.includes('Başarım geçmişi aktarılıyor.'));
  const messages = {
    steam_credentials_missing: 'API anahtarı ve SteamID64 gir',
    steam_profile_private: 'Steam profili gizli',
    steam_profile_missing: 'Steam profili bulunamadı',
    steam_library_unavailable: 'Oyun kütüphanesi okunamıyor',
    steam_access_denied: 'Steam erişimi reddetti',
    steam_rate_limited: 'Steam istek sınırına ulaşıldı',
    steam_invalid_response: 'Steam yanıtı işlenemedi',
    'private-remote-reason': 'Steam bağlantısı kontrol edilemedi',
  };
  for (const [reason, message] of Object.entries(messages)) {
    f.state.test = { ok: false, reason };
    await f.button('Bağlantıyı dene').handlers.click();
    assert.ok(f.view.node.textContent.includes(message));
    assert.ok(!f.view.node.textContent.includes('private-remote-reason'));
  }
});

test('Steam purge requires confirmation, retains credentials and reports fixed failures', async t => {
  const f = await steamFixture(t);
  f.button('kapi’deki Steam verisini sil').handlers.click();
  assert.ok(f.dialog().textContent.includes('API anahtarı, SteamID64 ve Steam hesabındaki veriler korunur'));
  assert.ok(!f.calls.some(call => call.method === 'DELETE'));
  await findButton(f.dialog(), 'Vazgeç').handlers.click();
  assert.ok(!f.dialog());
  f.button('kapi’deki Steam verisini sil').handlers.click();
  f.state.error = new Error('private-purge-error');
  await findButton(f.dialog(), 'Veriyi sil').handlers.click();
  assert.ok(f.dialog().textContent.includes('Steam işlemi tamamlanamadı'));
  assert.ok(!f.dialog().textContent.includes('private-purge-error'));
  delete f.state.error;
  await findButton(f.dialog(), 'Veriyi sil').handlers.click();
  assert.ok(!f.dialog());
  assert.equal(f.notifications[0][0], '2 kayıt silindi.');
  assert.equal(f.refreshes(), 1);
  assert.deepEqual(f.calls.at(-1).body, undefined);
});

for (const operation of ['save', 'test', 'purge']) test(`Steam ignores pending ${operation} after dispose and erases plaintext`, async t => {
  const f = await steamFixture(t);
  let resolve;
  f.state.pending = new Promise(done => { resolve = done; });
  f.byId('steam-key').value = 'e'.repeat(32); f.byId('steam-id').value = '76561198000000001';
  let pending;
  if (operation === 'save') f.form.handlers.submit({ preventDefault() {} });
  else if (operation === 'test') {
    pending = f.button('Bağlantıyı dene').handlers.click();
    await f.button('Bağlantıyı dene').handlers.click();
    assert.equal(f.calls.filter(call => call.method === 'POST').length, 1);
  } else {
    f.button('kapi’deki Steam verisini sil').handlers.click();
    pending = findButton(f.dialog(), 'Veriyi sil').handlers.click();
  }
  f.view.dispose();
  assert.equal(f.byId('steam-key').value, ''); assert.equal(f.byId('steam-id').value, '');
  assert.ok(!f.dialog());
  if (f.calls.at(-1).original) assert.ok(!('api_key' in f.calls.at(-1).original) && !('steamid64' in f.calls.at(-1).original));
  const before = f.view.node.textContent;
  resolve({ settings: { enabled: true, poll_seconds: 900, api_key_set: true, steamid64_set: true }, status: { state: 'ok' }, ok: true, game_count: 10, deleted: 2 });
  await pending;
  await new Promise(done => setImmediate(done));
  assert.equal(f.view.node.textContent, before);
  assert.equal(f.refreshes(), 0);
  assert.deepEqual(f.notifications, []);
});

async function traktFixture(t, overrides = {}) {
  const { traktCard } = await import('../assets/views/trakt.js');
  const body = fixtureDOM(t);
  const clock = fixtureTimers(t);
  const calls = [];
  const notifications = [];
  const state = {
    auth: { state: 'none' }, status: { state: 'degraded', reason: 'trakt_auth_required' },
    challenge: { user_code: 'ABCD1234', verification_url: 'https://auth.trakt.tv/activate', expires_in: 120 },
    ...overrides,
  };
  const ctx = {
    refreshOverview() {}, notify: (...args) => notifications.push(args),
    async api(path, options) {
      calls.push({ path, ...options });
      if (path.endsWith('/auth')) {
        if (options?.method === 'POST') { state.auth = { state: 'pending' }; return { ...state.challenge }; }
        if (options?.method === 'DELETE') { state.auth = { state: 'none' }; state.status = { state: 'degraded', reason: 'trakt_auth_required' }; }
        if (state.authResponse) return state.authResponse();
        return { ...state.auth };
      }
      if (!options?.method && state.sourceResponse) return state.sourceResponse();
      return { settings: { enabled: true, client_id_set: true, client_secret_set: false, poll_seconds: 60 }, status: { ...state.status } };
    },
  };
  const view = await traktCard(ctx);
  body.append(view.node);
  t.after(() => view.dispose());
  const connect = findButton(view.node, 'Trakt’a bağlan');
  return {
    ...clock, view, body, state, calls, notifications,
    connect: () => connect.handlers.click(),
    dialog: () => body.children.find(node => node.tag === 'dialog'),
    badge: () => descendants(view.node).find(node => node.className === 'badge').textContent,
    sourceReads: () => calls.filter(call => call.path === '/v1/sources/trakt' && !call.method).length,
  };
}

test('Trakt opens an accessible code dialog with countdown, select-all and clipboard copy', async t => {
  const fixture = await traktFixture(t);
  const writes = [];
  setGlobal(t, 'navigator', { clipboard: { writeText: async code => writes.push(code) } });
  await fixture.connect();
  const dialog = fixture.dialog();
  assert.equal(dialog.open, true);
  assert.equal(dialog.attrs['aria-labelledby'], 'trakt-auth-title');
  assert.equal(dialog.attrs['aria-describedby'], 'trakt-auth-description');
  assert.equal(descendants(dialog).find(node => node.id === 'trakt-auth-title').textContent, "Trakt'a bağlan");
  const code = descendants(dialog).find(node => node.className === 'trakt-auth-code');
  assert.equal(code.value, 'ABCD1234');
  assert.equal(code.readOnly, true);
  code.handlers.click();
  assert.equal(code.selectionStart, 0);
  assert.equal(code.selectionEnd, 8);
  const copy = findButton(dialog, 'Kodu kopyala');
  assert.equal(document.activeElement, copy);
  await copy.handlers.click();
  assert.deepEqual(writes, ['ABCD1234']);
  assert.ok(descendants(dialog).some(node => node.textContent === 'Kopyalandı' && node.attrs['aria-live'] === 'polite'));
  const link = descendants(dialog).find(node => node.tag === 'a');
  assert.equal(link.attrs.href, 'https://auth.trakt.tv/activate');
  assert.equal(link.attrs.target, '_blank');
  assert.equal(link.attrs.rel, 'noopener noreferrer');
  assert.match(dialog.textContent, /Trakt uygulamasını oluşturan hesapla gir/);
  assert.doesNotMatch(dialog.textContent, /Development/);
  assert.match(dialog.textContent, /Kalan süre: 2 dk 0 sn/);
  await fixture.advance(1000);
  assert.match(dialog.textContent, /Kalan süre: 1 dk 59 sn/);
});

for (const clipboard of ['absent', 'rejected']) test(`Trakt falls back to selected-text copy when clipboard is ${clipboard}`, async t => {
  const fixture = await traktFixture(t);
  setGlobal(t, 'navigator', clipboard === 'absent' ? {} : { clipboard: { writeText: async () => { throw new Error('fixture'); } } });
  await fixture.connect();
  const dialog = fixture.dialog();
  const code = descendants(dialog).find(node => node.className === 'trakt-auth-code');
  const commands = [];
  document.execCommand = command => {
    commands.push(command);
    assert.equal(document.activeElement, code);
    assert.equal(code.value.slice(code.selectionStart, code.selectionEnd), 'ABCD1234');
    return true;
  };
  await findButton(dialog, 'Kodu kopyala').handlers.click();
  assert.deepEqual(commands, ['copy']);
  assert.match(dialog.textContent, /Kopyalandı/);
  document.execCommand = () => false;
  await findButton(dialog, 'Kodu kopyala').handlers.click();
  assert.match(dialog.textContent, /Kod kopyalanamadı.*elle kopyalayabilirsin/);
});

test('Trakt completion refreshes stale status, closes after success and stops polling at ok', async t => {
  const fixture = await traktFixture(t);
  await fixture.connect();
  const dialog = fixture.dialog();
  const code = descendants(dialog).find(node => node.className === 'trakt-auth-code');
  fixture.state.auth = { state: 'connected' };
  const before = fixture.sourceReads();
  await fixture.advance(2000);
  assert.equal(fixture.sourceReads(), before + 1);
  assert.ok(descendants(dialog).some(node => node.textContent === 'Bağlandı'));
  assert.match(fixture.view.node.textContent, /Bağlandı\. İlk veri çekimi birkaç saniye içinde başlar/);
  assert.equal(findButton(dialog, 'Kodu kopyala').hidden, true);
  await fixture.advance(1500);
  assert.equal(fixture.dialog(), undefined);
  assert.equal(code.value, '');
  assert.equal(code.attrs.value, undefined);
  assert.equal(dialog.children.length, 0);
  assert.deepEqual(fixture.notifications, [['Trakt bağlandı.']]);
  fixture.state.status = { state: 'ok' };
  await fixture.advance(3500);
  assert.equal(fixture.badge(), 'Bağlı');
  assert.doesNotMatch(fixture.view.node.textContent, /İlk veri çekimi/);
  assert.equal(fixture.timers.size, 0);
  await findButton(fixture.view.node, 'Bağlantıyı kes').handlers.click();
  assert.equal(fixture.badge(), 'Kısmen çalışıyor');
  assert.match(fixture.view.node.textContent, /Trakt hesabını bağla/);
  assert.doesNotMatch(fixture.view.node.textContent, /İlk veri çekimi/);
});

test('Trakt denied and expired codes keep a localized explanation and close action', async t => {
  const fixture = await traktFixture(t);
  for (const auth of [{ state: 'none', reason: 'trakt_auth_denied' }, { state: 'expired', reason: 'trakt_auth_required' }]) {
    await fixture.connect();
    fixture.state.auth = auth;
    await fixture.advance(2000);
    const dialog = fixture.dialog();
    assert.equal(dialog.open, true);
    assert.match(dialog.textContent, auth.state === 'expired' ? /Kodun süresi doldu/ : /Bu kod uygulamanın sahibi olmayan.*uygulamayı oluşturduğun hesapla gir/);
    assert.equal(findButton(dialog, 'Kodu kopyala').hidden, true);
    assert.equal(findButton(dialog, 'Kapat').hidden, undefined);
    assert.equal(fixture.timers.size, 0);
  }
});

test('Trakt local expiry ends the countdown while server auth polling continues', async t => {
  const fixture = await traktFixture(t, { challenge: { user_code: 'SHORT', verification_url: 'https://trakt.tv/activate', expires_in: 2 } });
  await fixture.connect();
  assert.equal(descendants(fixture.dialog()).find(node => node.tag === 'a').attrs.href, 'https://trakt.tv/activate');
  await fixture.advance(2000);
  assert.match(fixture.dialog().textContent, /Kalan süre: 0 sn/);
  assert.match(fixture.dialog().textContent, /Kodun süresi doldu/);
  assert.equal(findButton(fixture.dialog(), 'Kodu kopyala').hidden, true);
  assert.deepEqual([...fixture.timers.values()].map(timer => timer.delay), [2000]);
});

for (const closeVia of ['button', 'escape']) test(`Trakt stays closed after user dismissal via ${closeVia} while polling continues`, async t => {
  const fixture = await traktFixture(t);
  await fixture.connect();
  const dialog = fixture.dialog();
  const code = descendants(dialog).find(node => node.className === 'trakt-auth-code');
  if (closeVia === 'button') findButton(dialog, 'Kapat').handlers.click();
  else dialog.close(); // The native dialog's default Escape/cancel action.
  assert.equal(code.value, '');
  assert.equal(fixture.dialog(), undefined);
  await fixture.advance(6000);
  assert.equal(fixture.dialog(), undefined);
  assert.deepEqual([...fixture.timers.values()].map(timer => timer.delay), [2000]);
  fixture.state.auth = { state: 'connected' };
  fixture.state.status = { state: 'ok' };
  await fixture.advance(3500);
  assert.equal(fixture.dialog(), undefined);
  assert.equal(fixture.badge(), 'Bağlı');
  assert.deepEqual(fixture.notifications, [['Trakt bağlandı.']]);
});

test('Trakt rejects foreign or modified verification links', async t => {
  const fixture = await traktFixture(t);
  for (const url of ['https://example.org/activate', 'javascript:alert(1)', '//auth.trakt.tv/activate', 'http://auth.trakt.tv/activate', 'https://auth.trakt.tv/activate?next=evil', 'https://trakt.tv/activate#extra', 'https://auth.trakt.tv.evil/activate', 'https://user@auth.trakt.tv/activate']) {
    fixture.state.challenge.verification_url = url;
    await fixture.connect();
    assert.equal(descendants(fixture.dialog()).some(node => node.tag === 'a'), false, url);
  }
});

test('Trakt status refresh is bounded to sixty seconds even if the first sync stays degraded', async t => {
  const fixture = await traktFixture(t);
  await fixture.connect();
  fixture.state.auth = { state: 'connected' };
  await fixture.advance(2000);
  const before = fixture.sourceReads();
  await fixture.advance(60000);
  assert.equal(fixture.sourceReads(), before + 12);
  assert.equal(fixture.timers.size, 0);
  await fixture.advance(60000);
  assert.equal(fixture.sourceReads(), before + 12);
});

test('Trakt keeps refreshing the first sync after saving settings on a connected account', async t => {
  const fixture = await traktFixture(t);
  await fixture.connect();
  fixture.state.auth = { state: 'connected' };
  await fixture.advance(3500);
  descendants(fixture.view.node).find(node => node.tag === 'form').handlers.submit({ preventDefault() {} });
  await new Promise(resolve => setImmediate(resolve));
  fixture.state.status = { state: 'ok' };
  await fixture.advance(5000);
  assert.equal(fixture.badge(), 'Bağlı');
  assert.equal(fixture.timers.size, 0);
});

test('Trakt retries a failed status read without losing the connected dialog state', async t => {
  const fixture = await traktFixture(t);
  await fixture.connect();
  fixture.state.auth = { state: 'connected' };
  fixture.state.sourceResponse = () => { throw new Error('fixture-only status failure'); };
  await fixture.advance(3500);
  assert.equal(fixture.dialog(), undefined);
  assert.deepEqual(fixture.notifications, [['Trakt bağlandı.']]);
  assert.equal(fixture.timers.size, 1);
  fixture.state.sourceResponse = null;
  fixture.state.status = { state: 'ok' };
  await fixture.advance(3500);
  assert.equal(fixture.badge(), 'Bağlı');
  assert.equal(fixture.timers.size, 0);
});

test('Trakt removes code and avoids countdown timers if native dialogs are unsupported', async t => {
  const fixture = await traktFixture(t);
  const createElement = document.createElement;
  let code;
  document.createElement = tag => {
    const node = createElement(tag);
    if (tag === 'dialog') node.showModal = undefined;
    if (tag === 'input') code = node;
    return node;
  };
  await fixture.connect();
  assert.equal(fixture.dialog(), undefined);
  assert.equal(code.value, '');
  assert.deepEqual(fixture.notifications, [['Bu işlem için güncel bir tarayıcı gerekiyor.', true]]);
  assert.deepEqual([...fixture.timers.values()].map(timer => timer.delay), [2000]);
});

for (const phase of ['pending', 'success', 'status']) test(`Trakt dispose cleans dialog and timers during ${phase}`, async t => {
  const fixture = await traktFixture(t);
  await fixture.connect();
  const dialog = fixture.dialog();
  const code = descendants(dialog).find(node => node.className === 'trakt-auth-code');
  if (phase !== 'pending') {
    fixture.state.auth = { state: 'connected' };
    await fixture.advance(2000);
    if (phase === 'status') await fixture.advance(1500);
  }
  fixture.view.dispose();
  assert.equal(fixture.timers.size, 0);
  assert.equal(fixture.dialog(), undefined);
  assert.equal(code.value, '');
  assert.equal(dialog.children.length, 0);
  const before = fixture.calls.length;
  await fixture.advance(120000);
  assert.equal(fixture.calls.length, before);
  assert.deepEqual(fixture.notifications, phase === 'status' ? [['Trakt bağlandı.']] : []);
});

for (const resource of ['auth', 'source']) test(`Trakt ignores an in-flight ${resource} response after dispose`, async t => {
  const fixture = await traktFixture(t);
  await fixture.connect();
  let finish;
  const response = new Promise(resolve => { finish = resolve; });
  if (resource === 'auth') fixture.state.authResponse = () => response;
  else {
    fixture.state.auth = { state: 'connected' };
    fixture.state.sourceResponse = () => response;
  }
  const pending = fixture.advance(2000);
  await new Promise(resolve => setImmediate(resolve));
  fixture.view.dispose();
  finish(resource === 'auth' ? { state: 'connected' } : { status: { state: 'ok' } });
  await pending;
  assert.equal(fixture.timers.size, 0);
  assert.equal(fixture.dialog(), undefined);
  assert.deepEqual(fixture.notifications, []);
});

const byId = (node, id) => descendants(node).find(item => item.id === id);
const formFor = (node, id) => descendants(node).find(item => item.tag === 'form' && byId(item, id));
const sendForm = (node, id) => formFor(node, id).handlers.submit({ preventDefault() {} });
const deferred = () => { let resolve, reject; const promise = new Promise((yes, no) => { resolve = yes; reject = no; }); return { promise, resolve, reject }; };
const disabled = node => Boolean(node.disabled || (node.parent && disabled(node.parent)));
const alerts = node => descendants(node).filter(item => item.attrs.role === 'alert' && !item.hidden);

async function policyFixture(t, page = 'appearances', options = {}) {
  let view;
  t.after(() => view?.dispose());
  const body = fixtureDOM(t);
  const listeners = new Map();
  setGlobal(t, 'window', {
    addEventListener: (name, handler) => listeners.set(name, handler),
    removeEventListener: (name, handler) => { if (listeners.get(name) === handler) listeners.delete(name); },
  });
  const base = { event_types: [], now_slots: ['listening', 'watching', 'app', 'game'], usage_kinds: [], enabled: true, builtin: false, rules: [] };
  const state = {
    views: [
      { ...base, id: 'custom', name: '<img onerror=fixture> Müzik', event_types: ['listen'] },
      { ...base, id: 'owner', name: 'Sahibim', builtin: true, event_types: ['listen', 'watch', 'read', 'game', 'achievement', 'rating'], usage_kinds: ['app', 'domain'] },
      { ...base, id: 'public', name: 'Yayın', builtin: true, enabled: false, event_types: ['listen', 'watch', 'read', 'rating'], now_slots: ['listening', 'watching'] },
      { ...base, id: 'disabled', name: 'Kapalı özel', enabled: false },
    ],
    tokens: [{ id: 'token-id', name: '<script>fixture</script>', scopes: ['read'], view: 'custom', created_at: null }, { id: 'old-token', name: 'Eski', scopes: ['read'], view: 'missing' }],
    hook: null, ...options,
  };
  const calls = [], notifications = [];
  const controller = options.controller ?? new AbortController();
  const ctx = {
    signal: controller.signal, notify: (...args) => notifications.push(args),
    async api(path, options = {}) {
      const call = { path, ...structuredClone(options) };
      calls.push(call);
      if (state.hook) {
        const result = state.hook(call);
        if (result !== undefined) return result;
      }
      const method = options.method ?? 'GET';
      if (path === '/v1/tokens') {
        if (method === 'POST') {
          assert.ok(state.views.some(view => view.id === options.body.view && view.enabled));
          state.tokens.push({ ...options.body, id: 'created-token-id' });
          return state.secret = { token: 'fixture-plaintext', id: 'created-token-id', name: options.body.name, view: options.body.view };
        }
        return structuredClone(state.tokens);
      }
      if (path.startsWith('/v1/tokens/') && method === 'DELETE') {
        state.tokens.find(token => token.id === path.split('/').at(-1)).revoked_at = '2026-11-15T00:00:00Z';
        return null;
      }
      if (path === '/v1/views') {
        if (method === 'GET') return structuredClone(state.views);
        assert.equal(method, 'POST');
        const created = { ...base, ...options.body, id: 'new-view' };
        state.views.push(created);
        return structuredClone(created);
      }
      const [, id, rules] = /^\/v1\/views\/([^/]+)(\/rules)?$/.exec(path) ?? [];
      assert.ok(id, path);
      const view = state.views.find(view => view.id === decodeURIComponent(id));
      assert.ok(view, path);
      if (rules) {
        const rule = { field: options.body.field, value: options.body.value.trim().toLowerCase() };
        if (method === 'POST' && !view.rules.some(item => item.field === rule.field && item.value === rule.value)) view.rules.push(rule);
        else if (method === 'DELETE') view.rules = view.rules.filter(item => item.field !== rule.field || item.value !== rule.value);
        return method === 'POST' ? structuredClone(rule) : null;
      }
      if (method === 'PUT') Object.assign(view, options.body);
      else if (method === 'DELETE') { state.views = state.views.filter(item => item !== view); return null; }
      return structuredClone(view);
    },
  };
  const { appearancesView } = await import('../assets/views/appearances.js');
  const { tokensView } = await import('../assets/views/tokens.js');
  view = await (page === 'appearances' ? appearancesView : tokensView)(ctx);
  body.append(view.node);
  return {
    view, body, state, calls, notifications, controller, listeners,
    select(id) { descendants(view.node).find(item => item.attrs['aria-label'] === `${state.views.find(view => view.id === id).name} görünümünü düzenle`).handlers.click(); },
    dialog: () => body.children.find(item => item.tag === 'dialog'),
    writes: () => calls.filter(call => call.method && call.method !== 'GET'),
  };
}

test('views preserve builtin protections, labels, literal text and explicit public publishing', async t => {
  const f = await policyFixture(t);
  const node = f.view.node;
  assert.equal(byId(node, 'view-name').value, 'Yayın'); // IDs, not names or ordering.
  assert.equal(byId(node, 'view-enabled').checked, false);
  assert.equal(byId(node, 'view-event_types-achievement').checked, false);
  assert.equal(byId(node, 'view-event_types-achievement').disabled, true);
  assert.equal(disabled(findButton(node, 'Görünümü sil')), true);
  assert.match(node.textContent, /\/public\/now.*\/public\/timeline.*\/public\/usage/);
  assert.match(node.textContent, /CORS.*SSE|SSE.*CORS/);
  for (const input of descendants(node).filter(item => ['input', 'select'].includes(item.tag))) {
    assert.ok(input.id);
    assert.ok(descendants(node).some(item => item.tag === 'label' && item.attrs.for === input.id));
  }
  f.select('owner');
  assert.equal(byId(node, 'view-name').value, 'Sahibim');
  for (const label of ['Görünümü kaydet', 'Görünümü sil', 'Gizleme kuralı ekle']) assert.equal(disabled(findButton(node, label)), true);
  await sendForm(node, 'view-name');
  byId(node, 'view-rule-value').value = 'fixture';
  await sendForm(node, 'view-rule-value');
  await findButton(node, 'Görünümü sil').handlers.click();
  assert.equal(f.writes().length, 0);
  f.select('custom');
  assert.equal(byId(node, 'view-name').value, '<img onerror=fixture> Müzik');
  assert.equal(descendants(node).some(item => ['img', 'script'].includes(item.tag)), false);
  assert.equal(document.activeElement, byId(node, 'view-name'));
  assert.match(node.textContent, /Hiç saklama.*kaydedilmesini engeller/);
});

test('views create and edit explicit allowlists and enabled state with validation and success', async t => {
  const f = await policyFixture(t);
  const node = f.view.node;
  await findButton(node, 'Yeni görünüm').handlers.click();
  assert.equal(byId(node, 'view-event_types-listen').checked, false);
  for (const slot of ['listening', 'watching', 'app', 'game']) assert.equal(byId(node, `view-now_slots-${slot}`).checked, true);
  byId(node, 'view-name').value = '   ';
  await sendForm(node, 'view-name');
  assert.equal(f.writes().length, 0);
  assert.match(byId(node, 'view-name').validationMessage, /ad yaz/);
  byId(node, 'view-name').handlers.input();
  assert.equal(byId(node, 'view-name').validationMessage, '');
  byId(node, 'view-name').value = '  Widget  ';
  byId(node, 'view-event_types-listen').checked = true;
  byId(node, 'view-now_slots-app').checked = false;
  byId(node, 'view-now_slots-game').checked = false;
  byId(node, 'view-usage_kinds-domain').checked = true;
  await sendForm(node, 'view-name');
  assert.deepEqual(f.writes()[0], { path: '/v1/views', method: 'POST', body: { name: 'Widget', show_device_names: false, event_types: ['listen'], now_slots: ['listening', 'watching'], usage_kinds: ['domain'] } });
  assert.equal(byId(node, 'view-name').value, 'Widget');
  assert.match(node.textContent, /Görünüm oluşturuldu/);
  byId(node, 'view-name').value = 'Yeni widget';
  byId(node, 'view-enabled').checked = false;
  byId(node, 'view-event_types-achievement').checked = true;
  await sendForm(node, 'view-name');
  assert.deepEqual(f.writes().at(-1), { path: '/v1/views/new-view', method: 'PUT', body: { name: 'Yeni widget', show_device_names: false, event_types: ['listen', 'achievement'], now_slots: ['listening', 'watching'], usage_kinds: ['domain'], enabled: false } });
  assert.deepEqual(f.notifications, [['Görünüm oluşturuldu.'], ['Görünüm kaydedildi.']]);
});

test('public requires a chosen checkbox, save and confirmation; cancellation sends no write', async t => {
  const f = await policyFixture(t);
  const node = f.view.node;
  byId(node, 'view-enabled').checked = true;
  byId(node, 'view-event_types-achievement').checked = true; // Even scripted selection cannot send it.
  await sendForm(node, 'view-name');
  assert.equal(f.writes().length, 0);
  assert.equal(f.dialog().open, true);
  assert.equal(document.activeElement, findButton(f.dialog(), 'Vazgeç'));
  await findButton(f.dialog(), 'Vazgeç').handlers.click();
  assert.equal(f.writes().length, 0);
  await sendForm(node, 'view-name');
  await findButton(f.dialog(), 'Yayını aç').handlers.click();
  assert.equal(f.dialog(), undefined);
  assert.equal(f.writes()[0].body.enabled, true);
  assert.ok(!f.writes()[0].body.event_types.includes('achievement'));
  byId(node, 'view-enabled').checked = false;
  await sendForm(node, 'view-name');
  assert.equal(f.dialog(), undefined);
  assert.equal(f.writes().at(-1).body.enabled, false);
});

test('views add and remove normalized hiding rules for all six fields without duplicates', async t => {
  const f = await policyFixture(t);
  const node = f.view.node;
  f.select('custom');
  assert.deepEqual(byId(node, 'view-rule-field').children.map(item => item.value), ['artist', 'title', 'show', 'app', 'domain', 'game']);
  byId(node, 'view-rule-value').value = '  ';
  await sendForm(node, 'view-rule-value');
  assert.equal(f.writes().length, 0);
  byId(node, 'view-rule-value').handlers.input();
  assert.equal(byId(node, 'view-rule-value').validationMessage, '');
  for (const field of ['artist', 'title', 'show', 'app', 'domain', 'game', 'game']) {
    byId(node, 'view-rule-field').value = field;
    byId(node, 'view-rule-value').value = '  FIXTURE  ';
    await sendForm(node, 'view-rule-value');
    assert.deepEqual(f.writes().at(-1), { path: '/v1/views/custom/rules', method: 'POST', body: { field, value: 'FIXTURE' } });
  }
  assert.equal(descendants(node).filter(item => item.tag === 'strong' && item.textContent === 'fixture').length, 6);
  for (const field of ['artist', 'title', 'show', 'app', 'domain', 'game']) {
    await findButton(node, 'Gizleme kuralını kaldır').handlers.click();
    assert.deepEqual(f.writes().at(-1), { path: '/v1/views/custom/rules', method: 'DELETE', body: { field, value: 'fixture' } });
  }
  assert.match(node.textContent, /Henüz gizlenen bir şey yok/);
});

test('view deletion explains linked-token 409, keeps retry open and then deletes successfully', async t => {
  const f = await policyFixture(t);
  const node = f.view.node;
  f.select('disabled'); // Disabled policies may still have active tokens.
  f.state.hook = call => { if (call.method === 'DELETE') throw new ApiError('Conflict', 409); };
  await findButton(node, 'Görünümü sil').handlers.click();
  await findButton(f.dialog(), 'Görünümü sil').handlers.click();
  assert.equal(f.dialog().open, true);
  assert.match(alerts(f.dialog())[0].textContent, /Bağlı token.*Token’lar.*iptal et.*kapalı görünüm/);
  assert.equal(f.state.views.some(view => view.id === 'disabled'), true);
  f.state.hook = null;
  await findButton(f.dialog(), 'Görünümü sil').handlers.click();
  assert.equal(f.dialog(), undefined);
  assert.equal(f.state.views.some(view => view.id === 'disabled'), false);
  assert.match(node.textContent, /Görünüm silindi/);
});

test('views lock forms and navigation while saving, expose errors and allow retry', async t => {
  const f = await policyFixture(t);
  const node = f.view.node;
  f.select('custom');
  const response = deferred();
  f.state.hook = call => call.method === 'PUT' ? response.promise : undefined;
  const pending = sendForm(node, 'view-name');
  assert.equal(disabled(findButton(node, 'Görünümü kaydet')), true);
  assert.equal(findButton(node, 'Yeni görünüm').disabled, true);
  assert.match(node.textContent, /İşlem sürüyor/);
  await sendForm(node, 'view-name');
  await findButton(node, 'Yeni görünüm').handlers.click();
  assert.equal(f.writes().length, 1);
  response.reject(new ApiError('Fixture kaydetme hatası', 400));
  await pending;
  assert.match(alerts(node)[0].textContent, /Fixture kaydetme hatası/);
  assert.equal(disabled(findButton(node, 'Görünümü kaydet')), false);
  assert.equal(findButton(node, 'Yeni görünüm').disabled, false);
  f.state.hook = null;
  await sendForm(node, 'view-name');
  assert.equal(alerts(node).length, 0);
  assert.match(node.textContent, /Görünüm kaydedildi/);
});

for (const kind of ['save', 'create', 'add-rule', 'remove-rule', 'delete', 'public']) test(`views ignore an in-flight ${kind} after dispose`, async t => {
  const f = await policyFixture(t);
  const node = f.view.node;
  f.select(kind === 'public' ? 'public' : 'custom');
  if (kind === 'create') await findButton(node, 'Yeni görünüm').handlers.click();
  if (kind === 'remove-rule') {
    byId(node, 'view-rule-field').value = 'artist';
    byId(node, 'view-rule-value').value = 'fixture';
    await sendForm(node, 'view-rule-value');
    f.notifications.length = 0;
  }
  const response = deferred();
  f.state.hook = call => call.method ? response.promise : undefined;
  let pending;
  if (kind === 'delete') {
    await findButton(node, 'Görünümü sil').handlers.click();
    pending = findButton(f.dialog(), 'Görünümü sil').handlers.click();
  } else if (kind === 'public') {
    byId(node, 'view-enabled').checked = true;
    await sendForm(node, 'view-name');
    pending = findButton(f.dialog(), 'Yayını aç').handlers.click();
  } else if (kind === 'remove-rule') pending = findButton(node, 'Gizleme kuralını kaldır').handlers.click();
  else if (kind === 'add-rule') {
    byId(node, 'view-rule-value').value = 'fixture';
    byId(node, 'view-rule-field').value = 'artist';
    pending = sendForm(node, 'view-rule-value');
  } else {
    byId(node, 'view-name').value = 'Changed';
    pending = sendForm(node, 'view-name');
  }
  f.view.dispose();
  const before = node.textContent, count = f.calls.length;
  response.resolve(kind === 'add-rule' ? { field: 'artist', value: 'fixture' } : { ...f.state.views[0], name: 'Late' });
  await pending;
  assert.equal(node.textContent, before);
  assert.equal(f.calls.length, count);
  assert.equal(f.dialog(), undefined);
  assert.deepEqual(f.notifications, []);
});

test('tokens require an enabled view, display names, retain Kontrol and recommend read for sharing', async t => {
  const f = await policyFixture(t, 'tokens');
  const node = f.view.node;
  const select = byId(node, 'token-view');
  assert.equal(select.value, '');
  assert.equal(select.children.find(item => item.value === 'disabled').disabled, true);
  assert.equal(select.children.find(item => item.value === 'public').disabled, true);
  assert.match(node.textContent, /Bilinmeyen görünüm \(missing\)/);
  const customRow = descendants(node).find(item => item.tag === 'li' && item.textContent.includes('<script>fixture</script>'));
  assert.match(customRow.textContent, /<img onerror=fixture> Müzik/);
  assert.equal(descendants(node).some(item => ['img', 'script'].includes(item.tag)), false);
  assert.equal(descendants(node).find(item => item.tag === 'label' && item.attrs.for === 'scope-control').textContent, 'Kontrol');
  assert.match(node.textContent, /admin.*sahip token.*read önerilir/);
  assert.match(descendants(node).find(item => item.tag === 'label' && item.attrs.for === 'scope-scrobble.write').textContent, /Scrobble gönderme/);
  // `ingest:<ad>` genel veri gönderme ucu için izole kapsam olarak sunulur; admin scrobble göndermez
  assert.equal(descendants(node).some(item => item.attrs?.id === 'scope-ingest'), true);
  assert.doesNotMatch(node.textContent, /okuma ve yazmayı/);
  assert.match(node.textContent, /admin: her şeyi yönetir ve okur; scrobble göndermez/);
  byId(node, 'token-name').value = 'Widget';
  for (const value of ['', 'disabled', 'public', 'unknown']) {
    select.value = value;
    await sendForm(node, 'token-name');
    assert.match(alerts(node)[0].textContent, /Etkin bir görünüm seç/);
  }
  assert.equal(f.writes().length, 0);
  select.value = 'custom';
  await sendForm(node, 'token-name');
  assert.deepEqual(f.writes()[0], { path: '/v1/tokens', method: 'POST', body: { name: 'Widget', scopes: ['read'], view: 'custom' } });
  assert.equal(byId(node, 'created-token').value, 'fixture-plaintext');
  assert.equal(f.state.secret.token, null);
  assert.equal(document.activeElement, byId(node, 'created-token'));
  assert.match(node.textContent, /Token oluşturuldu|yalnız bir kez/);
  await findButton(node, 'Token’ı gizle').handlers.click();
  assert.equal(byId(node, 'created-token').value, '');
});

for (const failure of ['reject', 'malformed', 'duplicate', 'bad-rule', 'bad-permissions']) test(`tokens fail closed on ${failure} view lists and recover only on successful retry`, async t => {
  const f = await policyFixture(t, 'tokens', { hook(call) {
    if (call.path !== '/v1/views') return;
    if (failure === 'reject') throw new ApiError('Görünümler alınamadı', 500);
    if (failure === 'malformed') return {};
    const policy = { id: 'owner', name: 'Owner', enabled: true, builtin: true, rules: [], event_types: [], now_slots: [], usage_kinds: [] };
    if (failure === 'duplicate') return [policy, policy];
    if (failure === 'bad-rule') return [{ ...policy, rules: [null] }];
    return [{ ...policy, event_types: [null] }];
  } });
  const node = f.view.node;
  assert.equal(findButton(node, 'Token oluştur').disabled, true);
  assert.equal(byId(node, 'token-view').disabled, true);
  assert.ok(alerts(node).length);
  byId(node, 'token-name').value = 'Blocked';
  byId(node, 'token-view').value = 'owner';
  await sendForm(node, 'token-name');
  assert.equal(f.writes().length, 0);
  f.state.hook = null;
  await findButton(node, 'Listeyi yenile').handlers.click();
  assert.equal(findButton(node, 'Token oluştur').disabled, false);
  assert.equal(byId(node, 'token-view').disabled, false);
  assert.equal(alerts(node).length, 0);
  assert.equal(byId(node, 'token-view').value, 'owner'); // Explicitly selected above, never defaulted.
});

test('tokens preserve the one-time secret on refresh failure but block further creation', async t => {
  const f = await policyFixture(t, 'tokens');
  const node = f.view.node;
  byId(node, 'token-name').value = 'Widget';
  byId(node, 'token-view').value = 'custom';
  f.state.hook = call => { if (call.path === '/v1/views') throw new ApiError('Görünüm listesi alınamadı', 500); };
  await sendForm(node, 'token-name');
  assert.equal(byId(node, 'created-token').value, 'fixture-plaintext');
  assert.equal(findButton(node, 'Token oluştur').disabled, true);
  assert.match(alerts(node)[0].textContent, /Görünüm listesi alınamadı/);
  byId(node, 'token-name').value = 'Never owner fallback';
  await sendForm(node, 'token-name');
  assert.equal(f.writes().length, 1);
  f.state.hook = null;
  await findButton(node, 'Listeyi yenile').handlers.click();
  assert.equal(byId(node, 'created-token').value, 'fixture-plaintext');
  assert.equal(findButton(node, 'Token oluştur').disabled, false);
  f.listeners.get('pagehide')();
  assert.equal(byId(node, 'created-token').value, '');
});

test('token create errors unlock retry without changing scope or view', async t => {
  const f = await policyFixture(t, 'tokens');
  const node = f.view.node;
  byId(node, 'token-name').value = 'Widget';
  byId(node, 'token-view').value = 'custom';
  const response = deferred();
  f.state.hook = call => call.method === 'POST' ? response.promise : undefined;
  const pending = sendForm(node, 'token-name');
  assert.equal(findButton(node, 'Token oluştur').disabled, true);
  assert.equal(findButton(node, 'Listeyi yenile').disabled, true);
  assert.equal(disabled(byId(node, 'token-view')), true);
  await sendForm(node, 'token-name');
  assert.equal(f.writes().length, 1);
  response.reject(new ApiError('Fixture token hatası', 400));
  await pending;
  assert.equal(findButton(node, 'Token oluştur').disabled, false);
  assert.match(alerts(node)[0].textContent, /Fixture token hatası/);
  assert.equal(byId(node, 'token-view').value, 'custom');
  f.state.hook = null;
  await sendForm(node, 'token-name');
  assert.equal(alerts(node).length, 0);
  assert.equal(byId(node, 'created-token').value, 'fixture-plaintext');
});

for (const clipboard of ['absent', 'rejected']) test(`panel copy boxes and tokens keep selected text when clipboard is ${clipboard}`, async t => {
  const f = await policyFixture(t, 'tokens');
  setGlobal(t, 'navigator', clipboard === 'absent' ? {} : { clipboard: { writeText: async () => { throw new Error('fixture'); } } });
  const { messageBox } = await import('../assets/views/sync-text.js');
  const { copyBox } = await import('../assets/views/wizard-ui.js');
  const message = messageBox('Mesaj');
  message.show('fixture-message');
  const wizard = copyBox('fixture-command', 'Komut');
  f.body.append(message.node, wizard.node);
  byId(f.view.node, 'token-name').value = 'Widget';
  byId(f.view.node, 'token-view').value = 'custom';
  await sendForm(f.view.node, 'token-name');

  let selectedCode;
  document.createRange = () => ({ selectNodeContents(node) { this.node = node; } });
  document.getSelection = () => ({
    removeAllRanges: () => { selectedCode = null; },
    addRange: range => { selectedCode = range.node.textContent; },
  });
  const cases = [
    [message.node, findButton(message.node, 'Kopyala'), descendants(message.node).find(node => node.tag === 'textarea'), 'fixture-message'],
    [wizard.node, wizard.copy, wizard.code, 'fixture-command'],
    [f.view.node, findButton(f.view.node, 'Token’ı kopyala'), byId(f.view.node, 'created-token'), 'fixture-plaintext'],
  ];
  for (const [node, copy, field, value] of cases) {
    const selected = () => field === wizard.code ? selectedCode : field.value.slice(field.selectionStart, field.selectionEnd);
    const attempts = [];
    for (const succeeds of [true, false]) {
      document.execCommand = command => {
        attempts.push([command, document.activeElement, selected()]);
        return succeeds;
      };
      await copy.handlers.click();
      assert.equal(document.activeElement, field);
      assert.equal(selected(), value);
      assert.match(node.textContent, succeeds ? /Panoya kopyalandı/ : /Seçili .* elle kopyala/);
    }
    assert.deepEqual(attempts, [['copy', field, value], ['copy', field, value]]);
  }
});

for (const operation of ['create', 'refresh', 'revoke', 'copy']) test(`tokens ignore pending ${operation} after dispose and erase plaintext`, async t => {
  const f = await policyFixture(t, 'tokens');
  const node = f.view.node;
  byId(node, 'token-name').value = 'Widget';
  byId(node, 'token-view').value = 'custom';
  if (operation !== 'create') await sendForm(node, 'token-name');
  const response = deferred();
  let pending;
  if (operation === 'copy') {
    setGlobal(t, 'navigator', { clipboard: { writeText: () => response.promise } });
    pending = findButton(node, 'Token’ı kopyala').handlers.click();
  } else {
    f.state.hook = () => response.promise;
    if (operation === 'refresh') pending = findButton(node, 'Listeyi yenile').handlers.click();
    else if (operation === 'revoke') {
      await findButton(node, 'Token’ı iptal et').handlers.click();
      pending = findButton(f.dialog(), 'Token’ı iptal et').handlers.click();
    } else pending = sendForm(node, 'token-name');
  }
  f.view.dispose();
  const before = node.textContent, count = f.calls.length, notifications = f.notifications.length;
  const result = { token: 'late-secret' };
  response.resolve(result);
  await pending;
  assert.equal(byId(node, 'created-token').value, '');
  if (operation === 'create') assert.equal(result.token, null);
  assert.equal(node.textContent, before);
  assert.equal(f.calls.length, count);
  assert.equal(f.notifications.length, notifications);
  assert.equal(f.dialog(), undefined);
  assert.equal(f.listeners.size, 0);
});

test('tokens refresh revocations and clear the displayed secret on success', async t => {
  const f = await policyFixture(t, 'tokens');
  const node = f.view.node;
  byId(node, 'token-name').value = 'Widget';
  byId(node, 'token-view').value = 'custom';
  await sendForm(node, 'token-name');
  await findButton(node, 'Token’ı iptal et').handlers.click();
  await findButton(f.dialog(), 'Token’ı iptal et').handlers.click();
  assert.equal(f.dialog(), undefined);
  assert.equal(byId(node, 'created-token').value, '');
  const rows = descendants(node).filter(item => item.tag === 'li' && /token-row/.test(item.className ?? item.attrs.class ?? ''));
  const revoked = rows.filter(row => /is-revoked/.test(row.className ?? row.attrs.class));
  assert.equal(revoked.length, 1);
  assert.equal(rows.at(-1), revoked[0]); // İptal edilen alta iner.
  assert.equal(descendants(revoked[0]).some(item => item.tag === 'button'), false);
  assert.match(revoked[0].textContent, /İptal edildi/);
  assert.equal(rows.filter(row => descendants(row).some(item => item.tag === 'button' && item.textContent === 'Token’ı iptal et')).length, rows.length - 1);
  assert.deepEqual(f.notifications.at(-1), ['Token iptal edildi.']);
});

for (const page of ['appearances', 'tokens']) test(`${page} aborts safely during initial policy load`, async t => {
  const response = deferred(), controller = new AbortController();
  const pending = policyFixture(t, page, { controller, hook: call => call.path === '/v1/views' ? response.promise : undefined });
  controller.abort();
  response.resolve([{ id: 'owner', name: 'Owner', builtin: true, enabled: true, event_types: [], now_slots: [], usage_kinds: [], rules: [] }]);
  const f = await pending;
  assert.equal(f.listeners.size, 0);
  if (page === 'tokens') {
    assert.equal(findButton(f.view.node, 'Token oluştur').disabled, true);
    await sendForm(f.view.node, 'token-name');
  } else await findButton(f.view.node, 'Yeni görünüm').handlers.click();
  assert.equal(f.writes().length, 0);
  assert.deepEqual(f.notifications, []);
});

test('refreshing policies clears a previously selected view when it becomes disabled', async t => {
  const f = await policyFixture(t, 'tokens');
  const node = f.view.node;
  byId(node, 'token-view').value = 'custom';
  byId(node, 'token-name').value = 'Blocked';
  f.state.views.find(view => view.id === 'custom').enabled = false;
  await findButton(node, 'Listeyi yenile').handlers.click();
  assert.equal(byId(node, 'token-view').value, '');
  assert.equal(byId(node, 'token-view').children.find(item => item.value === 'custom').disabled, true);
  await sendForm(node, 'token-name');
  assert.equal(f.writes().length, 0);
});

for (const phase of ['add', 'remove']) test(`hiding rule ${phase} errors retain the editor and allow retry`, async t => {
  const f = await policyFixture(t);
  const node = f.view.node;
  f.select('custom');
  byId(node, 'view-rule-field').value = 'title';
  byId(node, 'view-rule-value').value = '<SCRIPT>FIXTURE</SCRIPT>';
  if (phase === 'remove') await sendForm(node, 'view-rule-value');
  f.state.hook = call => { if (call.path.endsWith('/rules')) throw new ApiError('Fixture kural hatası', 400); };
  const act = () => phase === 'add' ? sendForm(node, 'view-rule-value') : findButton(node, 'Gizleme kuralını kaldır').handlers.click();
  await act();
  assert.match(alerts(node)[0].textContent, /Fixture kural hatası/);
  if (phase === 'add') assert.equal(byId(node, 'view-rule-value').value, '<SCRIPT>FIXTURE</SCRIPT>');
  else assert.match(node.textContent, /<script>fixture<\/script>/);
  f.state.hook = null;
  await act();
  assert.equal(alerts(node).length, 0);
  assert.equal(descendants(node).some(item => item.tag === 'script'), false);
});

test('ownership release requires explicit confirmation, warns about credentials and returns a handoff', async t => {
  fixtureDOM(t);
  const { ownershipControls } = await import('../assets/views/ownership.js');
  const writes = [], changes = [], notifications = [];
  const record = { version: 1, source: 'lastfm', generation: 1, target: 'fixture-peer' };
  const ctx = { notify: (...args) => notifications.push(args), api: async (path, options) => { writes.push({ path, ...options }); return record; } };
  const controls = ownershipControls(ctx, 'lastfm', { local: true, owner_label: 'Bu cihazda toplanıyor' }, value => changes.push(value));
  document.body.append(controls.node); t.after(controls.dispose);
  byId(controls.node, 'lastfm-target').value = ' fixture-peer ';
  await findButton(controls.node, 'Kaynağı bırak').handlers.click();
  let dialog = document.body.children.find(item => item.tag === 'dialog');
  assert.match(dialog.textContent, /Bu cihazdaki lastfm bağlantı bilgileri silinecek/);
  assert.equal(writes.length, 0);
  await findButton(dialog, 'Vazgeç').handlers.click();
  assert.equal(writes.length, 0);
  await findButton(controls.node, 'Kaynağı bırak').handlers.click();
  dialog = document.body.children.find(item => item.tag === 'dialog');
  await findButton(dialog, 'Bağlantıyı sil ve bırak').handlers.click();
  assert.deepEqual(writes, [{ path: '/v1/sources/lastfm/release', method: 'POST', body: { target: 'fixture-peer' } }]);
  assert.deepEqual(JSON.parse(byId(controls.node, 'lastfm-handoff').value), record);
  assert.equal(changes[0].local, false);
  assert.equal(findButton(controls.node, 'Kaynağı bırak').disabled, true);
});

test('ownership claim keeps failed confirmation open, then updates ownership after retry', async t => {
  fixtureDOM(t);
  const { ownershipControls } = await import('../assets/views/ownership.js');
  const calls = [], changes = [];
  const ctx = { notify() {}, api: async (path, options) => { calls.push({ path, ...options }); return { local: true, owner_label: 'Bu cihazda toplanıyor' }; } };
  const controls = ownershipControls(ctx, 'trakt', { local: false, owner_label: 'Sunucuda' }, value => changes.push(value));
  document.body.append(controls.node); t.after(controls.dispose);
  byId(controls.node, 'trakt-handoff').value = '{invalid';
  await findButton(controls.node, 'Kaynağı devral').handlers.click();
  const dialog = document.body.children.find(item => item.tag === 'dialog');
  await findButton(dialog, 'Devral').handlers.click();
  assert.equal(dialog.open, true); assert.equal(calls.length, 0);
  assert.match(dialog.textContent, /geçerli JSON/);
  byId(controls.node, 'trakt-handoff').value = '{"source":"trakt","generation":2}';
  await findButton(dialog, 'Devral').handlers.click();
  assert.equal(dialog.open, false); assert.equal(changes[0].local, true);
  assert.equal(byId(controls.node, 'trakt-handoff').value, '');
  assert.equal(findButton(controls.node, 'Kaynağı bırak').disabled, false);
  assert.deepEqual(calls[0].body, { source: 'trakt', generation: 2 });
});

for (const [name, id, title] of [['maloja', 'ml', 'Maloja'], ['koito', 'ko', 'Koito']]) test(`${title} card tests candidates without saving, sends the key only when typed and wipes it`, async t => {
  const { malojaCard, koitoCard } = await import('../assets/views/selfhosted.js');
  fixtureDOM(t);
  const calls = [];
  let settings = { enabled: false, base_url: '', api_key_set: false, poll_seconds: 30, backfill_on_first_enable: 'none', backfill_days: 0 };
  const view = await (name === 'maloja' ? malojaCard : koitoCard)({ notify() {}, refreshOverview() {}, api: async (path, options = {}) => {
    calls.push({ path, method: options.method, body: options.body ? { ...options.body } : undefined });
    if (path.endsWith('/test')) return { ok: true, has_history: false };
    if (options.method === 'PUT') {
      const { api_key, ...values } = options.body;
      settings = { ...settings, ...values, api_key_set: api_key === '' ? false : Boolean(api_key) || settings.api_key_set, backfill_on_first_enable: 'none', backfill_days: 0 };
    }
    return { settings, status: { state: 'off', reason: `${name}_invalid_response` } };
  } });
  const nodes = descendants(view.node), field = fieldId => nodes.find(item => item.id === fieldId);
  assert.equal(field(`${id}-key`).attrs.type, 'password');
  assert.equal(field(`${id}-key`).value, '');
  assert.equal(field(`${id}-url`).attrs.type, 'url');
  assert.match(view.node.textContent, /tanınmadı; hiçbir şey kaydedilmedi/);
  // a candidate test sends only the filled fields and saves nothing
  await findButton(view.node, 'Bağlantıyı dene').handlers.click();
  assert.deepEqual(calls.at(-1), { path: `/v1/sources/${name}/test`, method: 'POST', body: {} });
  field(`${id}-url`).value = ' http://nas.lan:4110 ';
  field(`${id}-key`).value = 'fixture-key';
  await findButton(view.node, 'Bağlantıyı dene').handlers.click();
  assert.deepEqual(calls.at(-1).body, { base_url: 'http://nas.lan:4110', api_key: 'fixture-key' });
  assert.equal(calls.some(item => item.method === 'PUT'), false);
  assert.match(view.node.textContent, /henüz dinleme kaydı yok/);
  // saving sends the typed key once, then wipes the field and shows that a key is stored
  assert.equal(field(`${id}-backfill`), undefined);
  field(`${id}-enabled`).checked = true;
  await nodes.find(item => item.tag === 'form').handlers.submit({ preventDefault() {} });
  assert.deepEqual(calls.at(-1), { path: `/v1/sources/${name}`, method: 'PUT', body: { enabled: true, base_url: 'http://nas.lan:4110', poll_seconds: 30, api_key: 'fixture-key' } });
  assert.equal(field(`${id}-key`).value, '');
  assert.equal(field(`${id}-key`).placeholder, 'kayıtlı');
  // an empty key field keeps the stored key (no api_key at all) ...
  await nodes.find(item => item.tag === 'form').handlers.submit({ preventDefault() {} });
  assert.equal('api_key' in calls.at(-1).body, false);
  // ... and the clear box sends an empty one
  field(`${id}-clear-key`).checked = true;
  await nodes.find(item => item.tag === 'form').handlers.submit({ preventDefault() {} });
  assert.equal(calls.at(-1).body.api_key, '');
  assert.match(field(`${id}-key`).placeholder, /isteğe bağlı/);
  assert.equal(field(`${id}-clear-key`).checked, false);
  field(`${id}-key`).value = 'left-over';
  view.dispose();
  assert.equal(field(`${id}-key`).value, '');
});

test('Maloja card shows a fixed message when saving is refused and never echoes server text', async t => {
  const { malojaCard } = await import('../assets/views/selfhosted.js');
  fixtureDOM(t);
  const settings = { enabled: false, base_url: '', api_key_set: false, poll_seconds: 30, backfill_on_first_enable: 'none', backfill_days: 0 };
  const view = await malojaCard({ notify() {}, refreshOverview() {}, api: async (path, options = {}) => {
    if (options.method === 'PUT') throw Object.assign(new Error('private-server-detail'), { status: 400 });
    if (path.endsWith('/test')) return { ok: false, reason: 'private-remote-reason' };
    return { settings, status: { state: 'off' } };
  } });
  const nodes = descendants(view.node);
  await nodes.find(item => item.tag === 'form').handlers.submit({ preventDefault() {} });
  assert.match(view.node.textContent, /http:\/\/ veya https:\/\/ ile başlamalı/);
  assert.doesNotMatch(view.node.textContent, /private-server-detail/);
  await findButton(view.node, 'Bağlantıyı dene').handlers.click();
  assert.match(view.node.textContent, /Bağlantı kontrol edilemedi\./);
  assert.doesNotMatch(view.node.textContent, /private-remote-reason/);
  view.dispose();
});

test('Maloja and Koito cards appear in the source list only when the server offers them', async t => {
  const { sourcesView } = await import('../assets/views/sources.js');
  fixtureDOM(t);
  const settings = {
    activitywatch: { enabled: false, poll_seconds: 5, browser_apps: [] },
    lastfm: { enabled: false, username: '', api_key_set: false, poll_seconds: 30, backfill_on_first_enable: 'none', backfill_days: 0 },
    maloja: { enabled: true, base_url: 'http://nas.lan:42010', api_key_set: false, poll_seconds: 30, backfill_on_first_enable: 'none', backfill_days: 0 },
    koito: { enabled: false, base_url: '', api_key_set: true, poll_seconds: 30, backfill_on_first_enable: 'none', backfill_days: 0 },
  };
  const ctx = { refreshOverview() {}, notify() {}, async api(path) {
    if (path === '/v1/sources') return { sources: Object.keys(settings).map(name => ({ name })) };
    if (path === '/v1/media/config') return { tmdb_enabled: false, music_enabled: false, user_agent: '', tmdb_token_set: false };
    const name = path.split('/').at(-1);
    assert.ok(name in settings, path);
    return { settings: settings[name], status: { state: 'off' } };
  } };
  const view = await sourcesView(ctx);
  const nodes = descendants(view.node);
  const titles = nodes.filter(node => node.className === 'source-card-name').map(node => node.textContent);
  assert.ok(titles.includes('Maloja') && titles.includes('Koito'));
  assert.equal(nodes.find(node => node.id === 'ml-url').value, 'http://nas.lan:42010');
  assert.equal(nodes.find(node => node.id === 'ko-key').placeholder, 'kayıtlı');
  assert.equal(nodes.find(node => node.id === 'ko-key').attrs.type, 'password');
  view.dispose();
});
