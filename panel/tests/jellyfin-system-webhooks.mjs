import assert from 'node:assert/strict';
import test from 'node:test';
import { ApiError } from '../assets/api.js';
import { jellyfinCard } from '../assets/views/jellyfin.js';
import { sourcesView } from '../assets/views/sources.js';
import { systemCard, backupsCard } from '../assets/views/system-backups.js';
import { dataView } from '../assets/views/data.js';
import { webhooksCard } from '../assets/views/webhooks.js';
import { tokensView } from '../assets/views/tokens.js';
import { fieldReasonText, reasonText } from '../assets/views/reasons.js';

const walk = node => [node, ...(node?.children ?? []).flatMap(walk)];
const byId = (node, id) => walk(node).find(item => item.id === id);
const findButton = (node, label) => walk(node).find(item => item.tag === 'button' && item.textContent === label);
const alerts = node => walk(node).filter(item => item.attrs?.role === 'alert' && !item.hidden);
const tick = async () => { for (let i = 0; i < 12; i++) await Promise.resolve(); };
const TURKISH_CHARS = /[çğıöşüÇĞİÖŞÜ]/;

function setGlobal(t, name, value) {
  const old = Object.getOwnPropertyDescriptor(globalThis, name);
  Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
  t.after(() => {
    if (old) Object.defineProperty(globalThis, name, old);
    else delete globalThis[name];
  });
}

function makeDOM(t, { storage } = {}) {
  const listeners = new Map();
  const store = storage ?? new Map();
  setGlobal(t, 'localStorage', {
    getItem: key => store.get(key) ?? null,
    setItem: (key, value) => store.set(key, String(value)),
    removeItem: key => store.delete(key),
  });
  class Element {
    constructor(tag) {
      this.tag = tag;
      this.tagName = tag;
      this.children = [];
      this.attrs = {};
      this.handlers = {};
      this.value = '';
      this.checked = false;
      this.disabled = false;
      this.hidden = false;
      this.isConnected = true;
    }
    setAttribute(name, value) {
      this.attrs[name] = String(value);
      if (['id', 'value', 'placeholder', 'class'].includes(name)) {
        if (name === 'class') this.className = String(value);
        else this[name] = String(value);
      }
    }
    getAttribute(name) {
      if (name === 'class') return this.className ?? this.attrs.class;
      return this.attrs[name];
    }
    removeAttribute(name) { delete this.attrs[name]; }
    addEventListener(name, fn) { this.handlers[name] = fn; }
    removeEventListener(name, fn) { if (this.handlers[name] === fn) delete this.handlers[name]; }
    append(...nodes) {
      for (const child of nodes) {
        if (child == null || child === false) continue;
        if (typeof child === 'object') { child.parent = this; child.parentElement = this; }
        this.children.push(child);
      }
    }
    insertBefore(node, ref) {
      const idx = this.children.indexOf(ref);
      node.parent = this;
      node.parentElement = this;
      if (idx >= 0) this.children.splice(idx, 0, node);
      else this.children.push(node);
      return node;
    }
    replaceChildren(...nodes) {
      this.children.forEach(child => { if (typeof child === 'object') { child.parent = null; child.parentElement = null; } });
      this.children = [];
      this.append(...nodes);
    }
    remove() {
      this.isConnected = false;
      if (this.parent) this.parent.children = this.parent.children.filter(c => c !== this);
      this.parent = null;
      this.parentElement = null;
    }
    focus() { doc.activeElement = this; }
    select() { this.selectionStart = 0; this.selectionEnd = this.value.length; }
    scrollIntoView() { this.scrolled = true; }
    setCustomValidity(msg) { this.validationMessage = msg; }
    reportValidity() { this.reported = true; return !this.validationMessage; }
    dispatchEvent() { return true; }
    showModal() { this.open = true; (walk(this).find(n => n.autofocus) ?? this).focus(); }
    close() { this.open = false; this.handlers.close?.(); }
    querySelector(selector) {
      const cls = selector.startsWith('.') ? selector.slice(1) : null;
      return walk(this).find(item => cls ? String(item.className ?? '').split(/\s+/).includes(cls) : item.tag === selector) ?? null;
    }
    querySelectorAll(selector) {
      const cls = selector.startsWith('.') ? selector.slice(1) : null;
      return walk(this).filter(item => cls ? String(item.className ?? '').split(/\s+/).includes(cls) : item.tag === selector);
    }
    set textContent(value) { this.replaceChildren(); this.content = String(value); }
    get textContent() { return this.content ?? this.children.map(child => child.textContent).join(''); }
    set innerHTML(_) { throw new Error('innerHTML forbidden'); }
  }
  const body = new Element('body');
  const doc = {
    body,
    activeElement: body,
    createElement: tag => new Element(tag),
    createTextNode: value => Object.assign(new Element('#text'), { textContent: value }),
  };
  setGlobal(t, 'Node', Element);
  setGlobal(t, 'document', doc);
  setGlobal(t, 'window', {
    addEventListener: (name, fn) => listeners.set(name, fn),
    removeEventListener: (name, fn) => { if (listeners.get(name) === fn) listeners.delete(name); },
  });
  return { body, doc, listeners, store, dialog: () => body.children.find(c => c.tag === 'dialog') };
}

function makeCtx(handler) {
  const calls = [];
  const notes = [];
  const controller = new AbortController();
  return {
    calls,
    notes,
    controller,
    ctx: {
      signal: controller.signal,
      notify: (msg, bad) => notes.push([msg, bad]),
      refreshOverview: async () => { calls.push({ path: ':refresh' }); },
      api: async (path, options = {}) => {
        const call = { path, method: options.method ?? 'GET', body: options.body ? structuredClone(options.body) : undefined };
        calls.push(call);
        return handler(path, options, call);
      },
    },
  };
}

// ---- Jellyfin card ----------------------------------------------------------------------------

test('jellyfinCard: write-only api_key, preserves unknown fields, wipes on save/error/test/dispose, supports purge', async t => {
  makeDOM(t);
  let state = {
    enabled: false,
    base_url: 'http://192.168.1.20:8096',
    user_id: '0123456789abcdef0123456789abcdef',
    api_key_set: true,
    poll_seconds: 60,
    include_music: true,
    include_video: true,
    future_unknown_flag: 'keep-me',
  };
  let failMode = null;
  let capturedBody = null;
  const f = makeCtx(async (path, options) => {
    if (path === '/v1/sources/jellyfin' && (!options.method || options.method === 'GET')) {
      return { settings: structuredClone(state), status: { state: 'ok', reason: null } };
    }
    if (path === '/v1/sources/jellyfin' && options.method === 'PUT') {
      capturedBody = options.body;
      if (failMode === 'put') throw new ApiError('fail', 500);
      const { api_key, ...rest } = options.body;
      state = { ...rest, api_key_set: api_key === '' ? false : (Boolean(api_key) || state.api_key_set) };
      return { settings: structuredClone(state), status: { state: 'ok', reason: null } };
    }
    if (path === '/v1/sources/jellyfin/test') {
      capturedBody = options.body;
      if (failMode === 'test') throw new ApiError('fail', 500);
      return { ok: true, server_name: 'Home Jellyfin', version: '10.9.10' };
    }
    if (path === '/v1/sources/jellyfin/data' && options.method === 'DELETE') {
      return { deleted: 12 };
    }
    throw new Error(`unexpected ${path}`);
  });

  const view = await jellyfinCard(f.ctx);
  t.after(() => view.dispose());

  const keyInput = byId(view.node, 'jf-key');
  const pollInput = byId(view.node, 'jf-poll');
  assert.equal(keyInput.attrs.type, 'password');
  assert.equal(keyInput.value, '');
  assert.equal(keyInput.placeholder, 'Kayıtlı');
  assert.equal(pollInput.attrs.min, '30');
  assert.equal(pollInput.attrs.max, '86400');

  // Test connection wipes input and payload body
  keyInput.value = 'secret-test-key';
  await findButton(view.node, 'Bağlantıyı dene').handlers.click();
  assert.equal(keyInput.value, '');
  assert.equal('api_key' in capturedBody, false, 'api_key wiped from request body');
  assert.match(view.node.textContent, /Home Jellyfin · 10\.9\.10/);

  // Test connection failure still wipes input and body
  failMode = 'test';
  keyInput.value = 'secret-test-key-2';
  await findButton(view.node, 'Bağlantıyı dene').handlers.click();
  assert.equal(keyInput.value, '');
  assert.equal('api_key' in capturedBody, false);
  failMode = null;

  // Save preserves unknown setting, omits api_key_set, wipes api_key
  keyInput.value = 'secret-save-key';
  byId(view.node, 'jf-include-music').checked = false;
  await walk(view.node).find(x => x.tag === 'form').handlers.submit({ preventDefault() {} });
  await tick();
  const putCall = f.calls.find(c => c.method === 'PUT');
  assert.equal(putCall.body.future_unknown_flag, 'keep-me');
  assert.equal('api_key_set' in putCall.body, false);
  assert.equal(putCall.body.include_music, false);
  assert.equal(putCall.body.api_key, 'secret-save-key');
  assert.equal(keyInput.value, '');
  assert.equal('api_key' in capturedBody, false);

  // Save failure still wipes api_key
  failMode = 'put';
  keyInput.value = 'secret-fail-key';
  await walk(view.node).find(x => x.tag === 'form').handlers.submit({ preventDefault() {} });
  await tick();
  assert.equal(keyInput.value, '');
  assert.equal('api_key' in capturedBody, false);
  failMode = null;

  // Clear saved key sends api_key: ''
  byId(view.node, 'jf-clear-key').checked = true;
  await walk(view.node).find(x => x.tag === 'form').handlers.submit({ preventDefault() {} });
  await tick();
  assert.equal(f.calls.filter(c => c.method === 'PUT').at(-1).body.api_key, '');
  assert.equal(keyInput.placeholder, 'API anahtarı (isteğe bağlı)');

  // Purge data via confirmAction
  findButton(view.node, 'kapi’deki Jellyfin verisini sil').handlers.click();
  const dlg = globalThis.document.body.children.find(c => c.tag === 'dialog');
  assert.ok(dlg?.open);
  await findButton(dlg, 'Veriyi sil').handlers.click();
  await tick();
  assert.ok(f.calls.some(c => c.path === '/v1/sources/jellyfin/data' && c.method === 'DELETE'));
  assert.match(f.notes.at(-1)[0], /12 kayıt silindi/);

  // Dispose wipes key
  keyInput.value = 'dangling-key';
  view.dispose();
  assert.equal(keyInput.value, '');
});

test('sourcesView: Jellyfin shows with ownChip collapsed under Shows and movies; /v1/sources/health badges render and tolerate failures', async t => {
  makeDOM(t);
  const settings = {
    activitywatch: { enabled: false, base_url: 'http://127.0.0.1:5600', poll_seconds: 5, hyprland_listener: true, browser_apps: [] },
    lastfm: { enabled: false, username: 'u', api_key_set: true, poll_seconds: 30 },
    trakt: { enabled: true, client_id_set: true, client_secret_set: false, poll_seconds: 60 },
    jellyfin: { enabled: false, base_url: '', user_id: '', api_key_set: false, poll_seconds: 60, include_music: true, include_video: true },
  };
  let failHealth = false;
  const f = makeCtx(async path => {
    if (path === '/v1/sources') return { sources: Object.keys(settings).map(name => ({ name })) };
    if (path === '/v1/sources/health') {
      if (failHealth) throw new ApiError('not found', 404);
      return {
        sources: [
          { source: 'trakt', auth_halted: true, consecutive_failures: 3, next_poll_in_s: null, last_reason: 'secret-raw-code' },
          { source: 'jellyfin', auth_halted: false, consecutive_errors: 0, next_poll_at: '2026-12-29T18:00:00Z' },
          { source: 'lastfm', auth_halted: false, consecutive_failures: 1, retry_after: 45 },
        ],
      };
    }
    if (path === '/v1/media/config') return { tmdb_enabled: false, igdb_enabled: false, igdb_configured: false, music_enabled: false, user_agent: '', tmdb_token_set: false };
    const name = path.split('/').at(-1);
    return { settings: settings[name], status: { state: 'off', reason: null } };
  });

  const view = await sourcesView(f.ctx);
  t.after(() => view.dispose());

  const videoGroup = view.node.querySelectorAll('.source-group').find(g => g.querySelector('.source-group-title')?.textContent === 'Dizi ve film');
  const videoNames = videoGroup.querySelectorAll('.source-card-name').map(n => n.textContent);
  assert.deepEqual(videoNames, ['Trakt', 'Jellyfin']);

  const jfCard = view.node.querySelectorAll('.source-card').find(c => c.querySelector('.source-card-name')?.textContent === 'Jellyfin');
  assert.equal(jfCard.getAttribute('data-open'), 'false');
  assert.equal(jfCard.getAttribute('data-source'), 'watch');
  assert.match(jfCard.textContent, /Kendi sunucun gerekir/);
  assert.match(jfCard.textContent, /Sonraki yoklama:/);

  const traktCard = view.node.querySelectorAll('.source-card').find(c => c.querySelector('.source-card-name')?.textContent === 'Trakt');
  assert.match(traktCard.textContent, /Kimlik doğrulama durduruldu/);
  assert.match(traktCard.textContent, /3 ardışık hata/);
  assert.doesNotMatch(traktCard.textContent, /secret-raw-code/);

  const lfCard = view.node.querySelectorAll('.source-card').find(c => c.querySelector('.source-card-name')?.textContent === 'Last.fm');
  assert.match(lfCard.textContent, /1 ardışık hata/);
  assert.match(lfCard.textContent, /Yeniden deneme: 45 sn/);

  assert.match(fieldReasonText('jellyfin_settings_required') ?? '', /Jellyfin/);
  assert.match(reasonText('jellyfin_settings_required'), /Jellyfin/);

  // Fault-tolerant when /v1/sources/health fails
  failHealth = true;
  const view2 = await sourcesView(f.ctx);
  t.after(() => view2.dispose());
  assert.equal(view2.node.querySelectorAll('.source-card-health').length, 0);
});

// ---- System diagnostics & Encrypted backups ---------------------------------------------------

test('systemCard and backupsCard: display metrics/jobs, create and verify backups, map 403 PASSWORD_REQUIRED and 422', async t => {
  makeDOM(t);
  let backups = [
    { id: 'bkp-1', created_at: '2026-12-28T10:00:00Z', size_bytes: 2048, sha256: 'abcdef1234567890ffff', verified: false },
  ];
  let verifyMode = 'ok';
  let createMode = 'ok';
  const f = makeCtx(async (path, options) => {
    if (path === '/v1/system/storage') {
      return { db_bytes: 4096, wal_bytes: 512, backups_count: backups.length, backups_total_bytes: 2048, events_count: 42, reviews_count: 3, media_items_count: 7, schema_version: 18 };
    }
    if (path === '/v1/system/health') {
      return { status: 'ok', vault: 'unlocked', schema_version: 18, role: 'desktop', sources: [] };
    }
    if (path === '/v1/system/jobs') {
      return { jobs: [{ kind: 'summary', active: 1, state: 'running' }, { kind: 'media_enrich', active: 0, state: 'idle' }] };
    }
    if (path === '/v1/backups' && (!options.method || options.method === 'GET')) {
      return { backups: structuredClone(backups) };
    }
    if (path === '/v1/backups' && options.method === 'POST') {
      assert.deepEqual(options.body, { prune: true });
      if (createMode === 'pw') throw Object.assign(new ApiError('pw', 403), { code: 'PASSWORD_REQUIRED' });
      const created = { id: 'bkp-2', created_at: '2026-12-29T10:00:00Z', size_bytes: 4096, sha256: '11112222333344445555', verified: false };
      backups = [created, ...backups];
      return { backup: created, pruned: 1 };
    }
    if (path === '/v1/backups/bkp-1/verify' && options.method === 'POST') {
      assert.deepEqual(options.body, {});
      if (verifyMode === 'pw') throw Object.assign(new ApiError('pw', 403), { code: 'PASSWORD_REQUIRED' });
      if (verifyMode === 'corrupt') throw new ApiError('bad', 422);
      return { id: 'bkp-1', ok: true, encrypted: true, integrity: 'ok', schema_version: 18, events_count: 42, size_bytes: 2048, sha256: 'abcdef1234567890ffff' };
    }
    return { timezone: 'UTC' };
  });

  const view = dataView(f.ctx);
  t.after(() => view.dispose());
  await tick();

  assert.match(view.node.textContent, /Sistem tanılama/);
  assert.match(view.node.textContent, /4\.0 KB/);
  assert.match(view.node.textContent, /512 B/);
  assert.match(view.node.textContent, /42/);
  assert.match(view.node.textContent, /18/);
  assert.match(view.node.textContent, /Özet hesaplama/);
  assert.match(view.node.textContent, /Çalışıyor · 1/);

  // Verify backup OK
  await findButton(view.node, 'Doğrula').handlers.click();
  await tick();
  assert.match(view.node.textContent, /Bütünlük: ok · şifreli · 42 olay · SHA-256: abcdef123456/);

  // Verify backup 403 PASSWORD_REQUIRED
  verifyMode = 'pw';
  await findButton(view.node, 'Doğrula').handlers.click();
  await tick();
  assert.match(view.node.textContent, /parolanla giriş/);

  // Verify backup 422
  verifyMode = 'corrupt';
  await findButton(view.node, 'Doğrula').handlers.click();
  await tick();
  assert.match(view.node.textContent, /şifresiz, bozuk veya güvenli değil/);

  // Create backup 403 PASSWORD_REQUIRED
  createMode = 'pw';
  await findButton(view.node, 'Yeni şifreli yedek oluştur').handlers.click();
  await tick();
  assert.match(alerts(view.node).at(-1).textContent, /parolanla giriş/);

  // Create backup OK
  createMode = 'ok';
  await findButton(view.node, 'Yeni şifreli yedek oluştur').handlers.click();
  await tick();
  assert.match(view.node.textContent, /Yedek oluşturuldu: bkp-2/);
  assert.match(view.node.textContent, /1 eski yedek temizlendi/);

  // Fault-tolerant standalone systemCard when endpoints reject
  const badCtx = makeCtx(async () => { throw new ApiError('nope', 404); });
  const sys = systemCard(badCtx.ctx);
  await tick();
  assert.match(sys.node.textContent, /kullanılamıyor/);
  sys.dispose();

  // Webhook transport init_failed renders a clear warning without URL/secret
  const initFailCtx = makeCtx(async path => {
    if (path === '/v1/system/health') {
      return { status: 'ok', vault: 'unlocked', schema_version: 35, role: 'desktop', sources: [], webhook_transport: 'init_failed' };
    }
    if (path === '/v1/system/storage') {
      return { db_bytes: 1024, wal_bytes: 0, backups_count: 0, backups_total_bytes: 0, events_count: 0, reviews_count: 0, media_items_count: 0, schema_version: 35 };
    }
    if (path === '/v1/system/jobs') return { jobs: [] };
    return {};
  });
  const sysWarn = systemCard(initFailCtx.ctx);
  await tick();
  const warnAlerts = alerts(sysWarn.node);
  assert.equal(warnAlerts.length, 1);
  assert.match(warnAlerts[0].textContent, /Webhook iletim istemcisi başlatılamadı/);
  sysWarn.dispose();

  const bkp = backupsCard(badCtx.ctx);
  await tick();
  assert.equal(alerts(bkp.node).length, 0);
  bkp.dispose();
});

// ---- Webhooks card ----------------------------------------------------------------------------

test('webhooksCard: lists, creates with one-time secret, clipboard fallback, wipes on pagehide/dispose, deletes with confirm', async t => {
  let card;
  t.after(() => card?.dispose());
  const dom = makeDOM(t);
  let hooks = [
    { id: 'wh-1', name: 'Existing', url: 'https://example.org/hook', events: ['event.created'], enabled: true, created_at: 1700000000, updated_at: 1700000010 },
  ];
  let createdSecretObj = null;
  const f = makeCtx(async (path, options) => {
    if (path === '/v1/webhooks' && (!options.method || options.method === 'GET')) {
      return { webhooks: structuredClone(hooks) };
    }
    if (path === '/v1/webhooks' && options.method === 'POST') {
      const created = { id: 'wh-2', ...options.body, created_at: 1700000100, updated_at: 1700000100 };
      hooks.push(created);
      createdSecretObj = { ...created, secret: 'whsec_fixture_once' };
      return createdSecretObj;
    }
    if (path === '/v1/webhooks/wh-1' && options.method === 'DELETE') {
      hooks = hooks.filter(h => h.id !== 'wh-1');
      return null;
    }
    throw new Error(`unexpected ${path}`);
  });

  card = await webhooksCard(f.ctx);
  assert.match(card.node.textContent, /Existing/);

  // Create webhook
  byId(card.node, 'webhook-name').value = 'My Hook';
  byId(card.node, 'webhook-url').value = 'https://hooks.example.org/kapi';
  byId(card.node, 'webhook-event-review.updated').checked = true;
  byId(card.node, 'webhook-allow-local').checked = true;
  byId(card.node, 'webhook-enabled').checked = true;
  await walk(card.node).find(x => x.tag === 'form').handlers.submit({ preventDefault() {} });
  await tick();

  const post = f.calls.find(c => c.method === 'POST');
  assert.deepEqual(post.body, {
    name: 'My Hook',
    url: 'https://hooks.example.org/kapi',
    events: ['event.created', 'review.updated'],
    allow_local: true,
    enabled: true,
  });
  const secretInput = byId(card.node, 'created-webhook-secret');
  assert.equal(secretInput.value, 'whsec_fixture_once');
  assert.equal(createdSecretObj.secret, null);

  // Clipboard rejected fallback keeps text selected
  setGlobal(t, 'navigator', { clipboard: { writeText: async () => { throw new Error('denied'); } } });
  await findButton(card.node, 'Sırrı kopyala').handlers.click();
  assert.match(card.node.textContent, /elle kopyala/);
  assert.equal(secretInput.selectionEnd, 'whsec_fixture_once'.length);

  // Delete via confirmAction
  findButton(card.node, 'Sil').handlers.click();
  const dlg = dom.dialog();
  assert.ok(dlg?.open);
  await findButton(dlg, 'Webhook’u sil').handlers.click();
  await tick();
  assert.ok(f.calls.some(c => c.path === '/v1/webhooks/wh-1' && c.method === 'DELETE'));
  assert.doesNotMatch(card.node.textContent, /Existing/);
  assert.equal(secretInput.value, '');

  secretInput.value = 'fixture-before-hide';
  dom.listeners.get('pagehide')();
  assert.equal(secretInput.value, '');

  // Re-populate secret and verify dispose wipes it
  secretInput.value = 'temp-secret';
  card.dispose();
  assert.equal(secretInput.value, '');
  assert.equal(dom.listeners.has('pagehide'), false);
});

test('tokensView integrates webhooksCard and single pagehide wipes both token and webhook secrets', async t => {
  let view;
  t.after(() => view?.dispose());
  const dom = makeDOM(t);
  const f = makeCtx(async (path, options) => {
    if (path === '/v1/views') return [{ id: 'owner', name: 'Owner', enabled: true, builtin: true, rules: [], event_types: [], now_slots: [], usage_kinds: [] }];
    if (path === '/v1/tokens' && options.method === 'POST') return { token: 'tok_once' };
    if (path === '/v1/tokens') return [];
    if (path === '/v1/webhooks' && options.method === 'POST') return { id: 'w1', ...options.body, created_at: 1, updated_at: 1, secret: 'wh_once' };
    if (path === '/v1/webhooks') return { webhooks: [] };
    return null;
  });

  view = await tokensView(f.ctx);
  byId(view.node, 'token-name').value = 'App';
  byId(view.node, 'token-view').value = 'owner';
  await walk(view.node).find(x => x.tag === 'form').handlers.submit({ preventDefault() {} });
  await tick();

  const whForm = walk(view.node).filter(x => x.tag === 'form').at(1);
  byId(view.node, 'webhook-name').value = 'Hook';
  byId(view.node, 'webhook-url').value = 'https://hooks.example.org/kapi';
  await whForm.handlers.submit({ preventDefault() {} });
  await tick();

  assert.equal(byId(view.node, 'created-token').value, 'tok_once');
  assert.equal(byId(view.node, 'created-webhook-secret').value, 'wh_once');
  dom.listeners.get('pagehide')();
  assert.equal(byId(view.node, 'created-token').value, '');
  assert.equal(byId(view.node, 'created-webhook-secret').value, '');
});

test('tokensView supports isolated ingest:<name> scope, validates pattern and reserved names', async t => {
  let view;
  t.after(() => view?.dispose());
  makeDOM(t);
  const f = makeCtx(async (path, options) => {
    if (path === '/v1/views') return [{ id: 'owner', name: 'Owner', enabled: true, builtin: true, rules: [], event_types: [], now_slots: [], usage_kinds: [] }];
    if (path === '/v1/tokens' && options.method === 'POST') return { token: 'kapi_ingest_fixture' };
    if (path === '/v1/tokens') return [];
    return null;
  });

  view = await tokensView(f.ctx);
  const readBox = byId(view.node, 'scope-read');
  const controlBox = byId(view.node, 'scope-control');
  const adminBox = byId(view.node, 'scope-admin');
  const swBox = byId(view.node, 'scope-scrobble.write');
  const gsBox = byId(view.node, 'scope-game_scrobble.write');
  const ingestBox = byId(view.node, 'scope-ingest');
  const ingestName = byId(view.node, 'scope-ingest-name');
  const form = walk(view.node).find(x => x.tag === 'form');

  assert.ok(ingestBox);
  assert.ok(ingestName);
  assert.equal(ingestName.parent.hidden, true);
  assert.equal(Boolean(ingestName.required), false);
  assert.match(view.node.textContent, /ingest:<name> · Özel kaynak gönderimi/);

  // Selecting ingest unchecks all other scopes and shows #scope-ingest-name
  readBox.checked = true;
  controlBox.checked = true;
  adminBox.checked = true;
  swBox.checked = true;
  gsBox.checked = true;
  ingestBox.checked = true;
  ingestBox.handlers.change();
  assert.equal(readBox.checked, false);
  assert.equal(controlBox.checked, false);
  assert.equal(adminBox.checked, false);
  assert.equal(swBox.checked, false);
  assert.equal(gsBox.checked, false);
  assert.equal(ingestName.parent.hidden, false);
  assert.equal(ingestName.required, true);

  // Selecting another scope unchecks ingest and hides #scope-ingest-name
  readBox.checked = true;
  readBox.handlers.change();
  assert.equal(ingestBox.checked, false);
  assert.equal(ingestName.parent.hidden, true);
  assert.equal(ingestName.required, false);

  // Re-select ingest and reject empty / invalid names
  ingestBox.checked = true;
  ingestBox.handlers.change();
  byId(view.node, 'token-name').value = 'KOReader';
  byId(view.node, 'token-view').value = 'owner';

  const invalidNames = ['', '   ', 'a', 'A1', 'BadName', '1script', 'has space', 'ko.reader', 'a'.repeat(33), 'Türkçe'];
  for (const bad of invalidNames) {
    ingestName.value = bad;
    ingestName.validationMessage = '';
    ingestName.reported = false;
    await form.handlers.submit({ preventDefault() {} });
    await tick();
    assert.ok(ingestName.validationMessage, `expected validation error for "${bad}"`);
    assert.equal(ingestName.reported, true);
    assert.equal(f.calls.filter(c => c.method === 'POST').length, 0);
  }

  // Reject all 15 reserved built-in source names
  const reserved = [
    'activitywatch', 'lastfm', 'listenbrainz', 'maloja', 'koito',
    'trakt', 'steam', 'retroachievements', 'heroic', 'lutris',
    'game_scrobble', 'scrobble', 'hardcover', 'superproductivity', 'jellyfin',
  ];
  assert.equal(reserved.length, 15);
  for (const name of reserved) {
    ingestName.value = name;
    ingestName.validationMessage = '';
    ingestName.reported = false;
    await form.handlers.submit({ preventDefault() {} });
    await tick();
    assert.match(ingestName.validationMessage, /yerleşik/, `expected reserved error for "${name}"`);
    assert.equal(ingestName.reported, true);
    assert.equal(f.calls.filter(c => c.method === 'POST').length, 0);
  }

  // Clearing validity on input works and valid name submits scopes: ['ingest:koreader']
  ingestName.handlers.input();
  assert.equal(ingestName.validationMessage, '');
  ingestName.value = 'koreader';
  await form.handlers.submit({ preventDefault() {} });
  await tick();
  const posts = f.calls.filter(c => c.method === 'POST');
  assert.equal(posts.length, 1);
  assert.deepEqual(posts[0].body, {
    name: 'KOReader',
    scopes: ['ingest:koreader'],
    view: 'owner',
  });
  assert.equal(ingestName.value, '');

  // Also verify underscore and hyphen valid name
  byId(view.node, 'token-name').value = 'My Script';
  ingestName.value = 'my_script-2';
  await form.handlers.submit({ preventDefault() {} });
  await tick();
  assert.deepEqual(f.calls.filter(c => c.method === 'POST').at(-1).body.scopes, ['ingest:my_script-2']);
});

test('EN locale leaks zero Turkish characters in Jellyfin, system/backups, and webhooks views', async t => {
  const store = new Map([['kapi.lang', 'en']]);
  makeDOM(t, { storage: store });
  // Re-import dynamically with ?fresh query isn't needed if i18n reads localStorage per call,
  // but check current module behavior by reading i18n.js contract: L() reads cached lang at module load.
  // Use a separate subprocess check if lang is cached.
  const { execFileSync } = await import('node:child_process');
  const script = `
    const store = new Map([['kapi.lang', 'en']]);
    globalThis.localStorage = { getItem: k => store.get(k) ?? null, setItem: (k, v) => store.set(k, v), removeItem: k => store.delete(k) };
    class Element {
      constructor(tag) { this.tag = tag; this.tagName = tag; this.children = []; this.attrs = {}; this.handlers = {}; this.value = ''; this.checked = false; this.disabled = false; this.hidden = false; this.isConnected = true; }
      setAttribute(n, v) { this.attrs[n] = String(v); if (n === 'class') this.className = String(v); else if (['id','value','placeholder'].includes(n)) this[n] = String(v); }
      getAttribute(n) { return n === 'class' ? this.className : this.attrs[n]; }
      removeAttribute(n) { delete this.attrs[n]; }
      addEventListener(n, fn) { this.handlers[n] = fn; }
      removeEventListener() {}
      append(...ns) { for (const c of ns) if (c != null && c !== false) { if (typeof c === 'object') { c.parent = this; } this.children.push(c); } }
      replaceChildren(...ns) { this.children = []; this.append(...ns); }
      remove() {}
      focus() {}
      setCustomValidity(m) { this.validationMessage = m; }
      reportValidity() { return !this.validationMessage; }
      set textContent(v) { this.children = []; this.content = String(v); }
      get textContent() { return this.content ?? this.children.map(c => c.textContent).join(''); }
      set innerHTML(_) { throw new Error('innerHTML forbidden'); }
    }
    globalThis.Node = Element;
    globalThis.document = { body: new Element('body'), createElement: t => new Element(t), createTextNode: v => Object.assign(new Element('#text'), { textContent: v }) };
    globalThis.window = { addEventListener() {}, removeEventListener() {} };
    const { jellyfinCard } = await import('./panel/assets/views/jellyfin.js');
    const { systemCard, backupsCard } = await import('./panel/assets/views/system-backups.js');
    const { webhooksCard } = await import('./panel/assets/views/webhooks.js');
    const { tokensView } = await import('./panel/assets/views/tokens.js');
    const { fieldReasonText } = await import('./panel/assets/views/reasons.js');
    const ctx = {
      signal: new AbortController().signal,
      notify() {},
      refreshOverview() {},
      api: async p => {
        if (p === '/v1/views') return [{ id: 'owner', name: 'Owner', enabled: true, builtin: true, rules: [], event_types: [], now_slots: [], usage_kinds: [] }];
        if (p === '/v1/tokens') return [];
        if (p === '/v1/sources/jellyfin') return { settings: { enabled: false, base_url: '', user_id: '', api_key_set: false, poll_seconds: 60, include_music: true, include_video: true }, status: { state: 'off', reason: 'jellyfin_settings_required' } };
        if (p === '/v1/system/storage') return { db_bytes: 1024, wal_bytes: 0, backups_count: 1, backups_total_bytes: 1024, events_count: 1, media_items_count: 1, reviews_count: 1, schema_version: 18 };
        if (p === '/v1/system/health') return { status: 'ok', vault: 'unlocked', role: 'desktop', schema_version: 18, sources: [], webhook_transport: 'init_failed' };
        if (p === '/v1/system/jobs') return { jobs: [{ kind: 'summary', active: 0, state: 'idle' }] };
        if (p === '/v1/backups') return { backups: [{ id: 'b1', created_at: '2026-12-28T10:00:00Z', size_bytes: 1024, sha256: 'abc123def456', verified: true }] };
        if (p === '/v1/webhooks') return { webhooks: [{ id: 'w1', name: 'Hook', url: 'https://example.org', events: ['event.created'], enabled: true, created_at: 1700000000, updated_at: 1700000000 }] };
        return {};
      },
    };
    const jf = await jellyfinCard(ctx);
    const sys = systemCard(ctx);
    const bkp = backupsCard(ctx);
    const wh = await webhooksCard(ctx);
    const tok = await tokensView(ctx);
    const find = (node, id) => node.id === id ? node : (node.children ?? []).map(c => typeof c === 'object' ? find(c, id) : null).find(Boolean);
    const ingestBox = find(tok.node, 'scope-ingest');
    const ingestName = find(tok.node, 'scope-ingest-name');
    const form = (function f(n) { return n.tag === 'form' ? n : (n.children ?? []).map(c => typeof c === 'object' ? f(c) : null).find(Boolean); })(tok.node);
    ingestBox.checked = true;
    ingestBox.handlers.change();
    ingestName.value = 'lastfm';
    find(tok.node, 'token-name').value = 'Test';
    find(tok.node, 'token-view').value = 'owner';
    await form.handlers.submit({ preventDefault() {} });
    const reservedMsg = ingestName.validationMessage;
    if (!/reserved/i.test(reservedMsg)) throw new Error('Expected EN reserved message, got: ' + reservedMsg);
    ingestName.value = 'Bad!';
    await form.handlers.submit({ preventDefault() {} });
    const patternMsg = ingestName.validationMessage;
    if (!/lowercase/i.test(patternMsg)) throw new Error('Expected EN pattern message, got: ' + patternMsg);
    ingestName.value = '';
    await form.handlers.submit({ preventDefault() {} });
    const emptyMsg = ingestName.validationMessage;
    if (!/Enter a source name/i.test(emptyMsg)) throw new Error('Expected EN empty message, got: ' + emptyMsg);
    for (let i = 0; i < 12; i++) await Promise.resolve();
    const combined = [jf.node.textContent, sys.node.textContent, bkp.node.textContent, wh.node.textContent, tok.node.textContent, reservedMsg, patternMsg, emptyMsg, fieldReasonText('jellyfin_settings_required')].join(' ');
    const match = combined.match(/.{0,20}[çğıöşüÇĞİÖŞÜ].{0,20}/);
    if (match) throw new Error('Turkish leaked: ' + match[0]);
    jf.dispose(); sys.dispose(); bkp.dispose(); wh.dispose(); tok.dispose();
  `;
  execFileSync(process.execPath, ['--input-type=module', '-e', script], { stdio: 'inherit' });
});
