import assert from 'node:assert/strict';
import test from 'node:test';
import { retroachievementsCard } from '../assets/views/retroachievements.js';
import { gameScrobbleCard } from '../assets/views/game-scrobble.js';
import { tokensView } from '../assets/views/tokens.js';
import { sourcesView } from '../assets/views/sources.js';
import { sourceLabel } from '../assets/format.js';
import { fieldReasonText, reasonText } from '../assets/views/reasons.js';

const walk = node => [node, ...node.children.flatMap(walk)];
const byId = (node, id) => walk(node).find(item => item.id === id);
const findBtn = (node, label) => walk(node).find(item => item.tag === 'button' && item.textContent === label);
const click = (node, label) => findBtn(node, label).handlers.click();
const tick = async () => { for (let i = 0; i < 8; i++) await Promise.resolve(); };
const deferred = () => { let resolve; const promise = new Promise(r => { resolve = r; }); return { promise, resolve }; };

function installDOM(t) {
  class Element {
    constructor(tag) {
      this.tag = tag;
      this.children = [];
      this.attrs = {};
      this.handlers = {};
      this.value = '';
      this.checked = false;
      this.disabled = false;
      this.hidden = false;
      this.isConnected = true;
    }
    get className() { return this.attrs.class || ''; }
    set className(value) { this.attrs.class = value; }
    get id() { return this.attrs.id || ''; }
    set id(value) { this.attrs.id = value; }
    get placeholder() { return this.attrs.placeholder || ''; }
    set placeholder(value) { this.attrs.placeholder = value; }
    setAttribute(name, value) {
      this.attrs[name] = String(value);
      if (name === 'id' || name === 'value' || name === 'placeholder') this[name] = String(value);
      if (name === 'hidden') this.hidden = true;
    }
    getAttribute(name) { return Object.hasOwn(this.attrs, name) ? this.attrs[name] : null; }
    removeAttribute(name) { delete this.attrs[name]; if (name === 'hidden') this.hidden = false; }
    addEventListener(name, fn) { this.handlers[name] = fn; }
    removeEventListener(name, fn) { if (this.handlers[name] === fn) delete this.handlers[name]; }
    append(...nodes) { this.children.push(...nodes.map(node => typeof node === 'string' ? Object.assign(new Element('#text'), { content: node }) : node)); }
    replaceChildren(...nodes) { this.children = []; this.content = undefined; this.append(...nodes); }
    dispatchEvent() { return true; }
    querySelector(selector) { return this.querySelectorAll(selector)[0] ?? null; }
    querySelectorAll(selector) {
      const match = node => {
        if (selector.startsWith('.')) return node.className.split(/\s+/).includes(selector.slice(1));
        if (selector.startsWith('#')) return node.id === selector.slice(1);
        return node.tag === selector;
      };
      return walk(this).filter(node => node !== this && match(node));
    }
    remove() { this.removed = true; }
    focus() { doc.activeElement = this; }
    select() {}
    scrollIntoView() {}
    setCustomValidity(msg) { this.validity = msg; }
    reportValidity() { this.reported = true; }
    showModal() { this.open = true; }
    close() { this.open = false; this.handlers.close?.(); }
    set textContent(value) { this.children = []; this.content = String(value); }
    get textContent() { return this.content ?? this.children.map(child => child.textContent).join(''); }
    set innerHTML(_) { throw new Error('unsafe DOM'); }
  }
  const doc = {
    activeElement: null,
    createElement: tag => new Element(tag),
    createTextNode: value => Object.assign(new Element('#text'), { content: String(value) }),
    body: new Element('body'),
  };
  const win = { addEventListener() {}, removeEventListener() {} };
  for (const [name, value] of Object.entries({ Node: Element, Element, document: doc, window: win })) {
    const old = Object.getOwnPropertyDescriptor(globalThis, name);
    Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
    t.after(() => { if (old) Object.defineProperty(globalThis, name, old); else delete globalThis[name]; });
  }
  return { doc };
}

test('source labels and all RetroAchievements / game_scrobble reason codes are mapped', () => {
  assert.equal(sourceLabel('retroachievements'), 'RetroAchievements');
  assert.equal(sourceLabel('game_scrobble'), 'Oyun scrobble');
  for (const code of ['retroachievements_username_required', 'retroachievements_username_invalid', 'retroachievements_api_key_invalid']) {
    assert.ok(fieldReasonText(code), code);
  }
  for (const code of [
    'retroachievements_credentials_missing', 'retroachievements_access_denied', 'retroachievements_rate_limited',
    'retroachievements_backoff', 'retroachievements_unavailable', 'retroachievements_invalid_response',
    'retroachievements_http_error', 'retroachievements_progress_pending', 'retroachievements_error',
    'game_scrobble_error',
  ]) {
    assert.doesNotMatch(reasonText(code), new RegExp(code), code);
    assert.doesNotMatch(reasonText(code), /Kaynak durumu kontrol edilemedi/, code);
  }
});

test('RetroAchievements card saves, wipes secret, omits blank api_key, tests and deletes with confirmation', async t => {
  const { doc } = installDOM(t);
  const calls = [];
  let state = { enabled: false, username: '', api_key_set: false, poll_seconds: 300 };
  const route = new AbortController();
  const ctx = {
    signal: route.signal,
    refreshOverview() { ctx.refreshed = (ctx.refreshed ?? 0) + 1; },
    notify(msg) { ctx.notified = msg; },
    api: async (path, options = {}) => {
      calls.push({ path, method: options.method ?? 'GET', body: options.body ? { ...options.body } : undefined, ref: options.body });
      if (path.endsWith('/test')) return { ok: true, reason: null, has_history: true, latest_at: '2026-11-15T12:00:00Z' };
      if (options.method === 'DELETE') return { deleted: 12 };
      if (options.method === 'PUT') {
        state = { enabled: options.body.enabled, username: options.body.username, poll_seconds: options.body.poll_seconds, api_key_set: Boolean(options.body.api_key) || state.api_key_set };
      }
      return { settings: { ...state }, status: { state: state.enabled ? 'ok' : 'off', reason: null } };
    },
  };
  const view = await retroachievementsCard(ctx);
  t.after(() => view.dispose());
  const userInput = byId(view.node, 'ra-user');
  const keyInput = byId(view.node, 'ra-key');
  const pollInput = byId(view.node, 'ra-poll');
  assert.equal(keyInput.attrs.type, 'password');
  assert.equal(keyInput.attrs.autocomplete, 'new-password');
  assert.equal(pollInput.attrs.min, '60');
  assert.equal(pollInput.attrs.max, '86400');

  // Test connection with candidate credentials clears input and does not save
  userInput.value = '  RetroHero  ';
  keyInput.value = '  ra_secret_key_123  ';
  click(view.node, 'Bağlantıyı dene');
  await tick();
  assert.deepEqual(calls.at(-1).body, { username: 'RetroHero', api_key: 'ra_secret_key_123' });
  assert.equal(calls.at(-1).ref.api_key, undefined);
  assert.equal(keyInput.value, '');
  assert.match(view.node.textContent, /RetroAchievements bağlantısı çalışıyor/);
  assert.match(view.node.textContent, /Ayarlar kaydedilmedi/);

  // Save with secret wipes key and preserves placeholder
  byId(view.node, 'ra-enabled').checked = true;
  keyInput.value = 'ra_saved_key_456';
  pollInput.value = '600';
  walk(view.node).find(item => item.tag === 'form').handlers.submit({ preventDefault() {} });
  await tick();
  assert.deepEqual(calls.at(-1).body, { enabled: true, username: 'RetroHero', poll_seconds: 600, api_key: 'ra_saved_key_456' });
  assert.equal(keyInput.value, '');
  assert.equal(keyInput.placeholder, 'Kayıtlı');
  assert.equal(ctx.refreshed, 1);

  // Save without key omits api_key so saved secret is kept
  pollInput.value = '900';
  walk(view.node).find(item => item.tag === 'form').handlers.submit({ preventDefault() {} });
  await tick();
  assert.deepEqual(calls.at(-1).body, { enabled: true, username: 'RetroHero', poll_seconds: 900 });
  assert.equal('api_key' in calls.at(-1).body, false);

  // Delete requires confirmation
  click(view.node, 'kapi’deki RetroAchievements verisini sil');
  const dialog = doc.body.children.at(-1);
  click(dialog, 'Veriyi sil');
  await tick();
  assert.equal(calls.at(-1).method, 'DELETE');
  assert.equal(calls.at(-1).path, '/v1/sources/retroachievements/data');
  assert.match(ctx.notified, /12 kayıt silindi/);
});

test('RetroAchievements abort ignores late response and malformed settings fail closed', async t => {
  installDOM(t);
  const pending = deferred();
  const route = new AbortController();
  const view = await retroachievementsCard({
    signal: route.signal,
    refreshOverview() {},
    notify() {},
    api: (path, options = {}) => options.method ? pending.promise : Promise.resolve({ settings: { enabled: false, username: 'u', api_key_set: true, poll_seconds: 300 }, status: { state: 'off', reason: null } }),
  });
  t.after(() => view.dispose());
  click(view.node, 'Bağlantıyı dene');
  const before = view.node.textContent;
  route.abort();
  pending.resolve({ ok: true, has_history: false, latest_at: null });
  await tick();
  assert.equal(view.node.textContent, before);

  await assert.rejects(retroachievementsCard({ signal: new AbortController().signal, api: async () => ({ settings: null }) }), /okunamadı/);
});

test('game_scrobble card shows intake hint, has no /test button, saves now_ttl_seconds and deletes data', async t => {
  const { doc } = installDOM(t);
  const calls = [];
  const ctx = {
    signal: new AbortController().signal,
    refreshOverview() { ctx.refreshed = (ctx.refreshed ?? 0) + 1; },
    notify(msg) { ctx.notified = msg; },
    api: async (path, options = {}) => {
      calls.push({ path, method: options.method ?? 'GET', body: options.body ? { ...options.body } : undefined });
      if (options.method === 'DELETE') return { deleted: 5 };
      if (options.method === 'PUT') return { settings: { ...options.body }, status: { state: options.body.enabled ? 'ok' : 'off', reason: null } };
      return { settings: { enabled: false, now_ttl_seconds: 7200 }, status: { state: 'off', reason: null } };
    },
  };
  const view = await gameScrobbleCard(ctx);
  t.after(() => view.dispose());
  assert.equal(findBtn(view.node, 'Bağlantıyı dene'), undefined, 'game_scrobble has no /test endpoint');
  assert.match(view.node.textContent, /POST \/v1\/games\/scrobble/);
  assert.match(view.node.textContent, /kapi game-wrap/);
  assert.match(view.node.textContent, /game_scrobble\.write/);

  const ttl = byId(view.node, 'gs-ttl');
  assert.equal(ttl.attrs.min, '60');
  assert.equal(ttl.attrs.max, '43200');
  byId(view.node, 'gs-enabled').checked = true;
  ttl.value = '3600';
  walk(view.node).find(item => item.tag === 'form').handlers.submit({ preventDefault() {} });
  await tick();
  assert.deepEqual(calls.at(-1).body, { enabled: true, now_ttl_seconds: 3600 });
  assert.equal(ctx.refreshed, 1);

  click(view.node, 'kapi’deki oyun scrobble verisini sil');
  click(doc.body.children.at(-1), 'Veriyi sil');
  await tick();
  assert.equal(calls.at(-1).method, 'DELETE');
  assert.equal(calls.at(-1).path, '/v1/sources/game_scrobble/data');
  assert.match(ctx.notified, /5 kayıt silindi/);
});

test('tokens view supports game_scrobble.write and enforces mutual exclusivity with other scopes', async t => {
  installDOM(t);
  const calls = [];
  const view = await tokensView({
    signal: new AbortController().signal,
    notify() {},
    api: async (path, options = {}) => {
      calls.push({ path, method: options.method ?? 'GET', body: options.body ? { ...options.body } : undefined });
      if (path === '/v1/views') return [{ id: 'owner', name: 'Owner', enabled: true, builtin: true, rules: [], event_types: [], now_slots: [], usage_kinds: [] }];
      if (options.method === 'POST') return { token: 'kapi_game_test_token' };
      return [];
    },
  });
  t.after(() => {});
  const readBox = byId(view.node, 'scope-read');
  const adminBox = byId(view.node, 'scope-admin');
  const gsBox = byId(view.node, 'scope-game_scrobble.write');
  const swBox = byId(view.node, 'scope-scrobble.write');
  assert.ok(gsBox);
  assert.match(view.node.textContent, /game_scrobble\.write · Oyun scrobble gönderme/);

  // Selecting game_scrobble.write unchecks read/admin/scrobble.write
  adminBox.checked = true;
  gsBox.checked = true;
  gsBox.handlers.change();
  assert.equal(readBox.checked, false);
  assert.equal(adminBox.checked, false);
  assert.equal(swBox.checked, false);

  // Selecting read unchecks game_scrobble.write
  readBox.checked = true;
  readBox.handlers.change();
  assert.equal(gsBox.checked, false);

  // Re-select game_scrobble.write and create token
  gsBox.checked = true;
  gsBox.handlers.change();
  byId(view.node, 'token-name').value = 'Lutris wrapper';
  byId(view.node, 'token-view').value = 'owner';
  walk(view.node).find(item => item.tag === 'form').handlers.submit({ preventDefault() {} });
  await tick();
  assert.deepEqual(calls.find(c => c.method === 'POST').body, {
    name: 'Lutris wrapper',
    scopes: ['game_scrobble.write'],
    view: 'owner',
  });
  view.dispose();
});

for (const role of ['desktop', 'server']) {
  test(`sourcesView role=${role}: RetroAchievements and game_scrobble stay visible under Games and start collapsed`, async t => {
    installDOM(t);
    const settings = {
      activitywatch: { enabled: false, base_url: 'http://127.0.0.1:5600', poll_seconds: 5, hyprland_listener: true, browser_apps: [] },
      lastfm: { enabled: false, username: '', api_key_set: false, poll_seconds: 30 },
      steam: { enabled: false, api_key_set: false, steamid64_set: false, poll_seconds: 300 },
      retroachievements: { enabled: false, username: '', api_key_set: false, poll_seconds: 300 },
      heroic: { enabled: false, config_dir: null, poll_seconds: 300 },
      lutris: { enabled: false, db_path: null, poll_seconds: 300 },
      game_scrobble: { enabled: false, now_ttl_seconds: 7200 },
    };
    const view = await sourcesView({
      role,
      signal: new AbortController().signal,
      refreshOverview() {},
      notify() {},
      async api(path) {
        if (path === '/v1/sources') return { sources: Object.keys(settings).map(name => ({ name, server_role_disabled: role === 'server' && ['activitywatch', 'heroic', 'lutris'].includes(name) })) };
        if (path === '/v1/media/config') return { tmdb_enabled: false, igdb_enabled: false, igdb_configured: false, music_enabled: false, user_agent: '', tmdb_token_set: false };
        const name = path.split('/').at(-1);
        return { settings: settings[name], status: { state: 'off', reason: null } };
      },
    });
    t.after(() => view.dispose());
    const gamesGroup = view.node.querySelectorAll('.source-group').find(group => group.querySelector('.source-group-title')?.textContent === 'Oyun');
    const gameNames = gamesGroup.querySelectorAll('.source-card-name').map(node => node.textContent);
    if (role === 'server') {
      assert.deepEqual(gameNames, ['Steam', 'RetroAchievements', 'Oyun scrobble']);
    } else {
      assert.deepEqual(gameNames, ['Steam', 'RetroAchievements', 'Heroic', 'Lutris', 'Oyun scrobble']);
    }
    for (const title of ['RetroAchievements', 'Oyun scrobble']) {
      const card = view.node.querySelectorAll('.source-card').find(node => node.querySelector('.source-card-name')?.textContent === title);
      assert.equal(card.getAttribute('data-open'), 'false');
      assert.equal(card.getAttribute('data-source'), 'games');
    }
    const igdbCard = view.node.querySelectorAll('.source-card').find(node => node.querySelector('.source-card-name')?.textContent === 'IGDB');
    assert.ok(igdbCard);
    assert.equal(igdbCard.getAttribute('data-open'), 'false');
    assert.equal(igdbCard.getAttribute('data-source'), 'enrich');
  });
}
