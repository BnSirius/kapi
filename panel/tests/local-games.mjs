import assert from 'node:assert/strict';
import test from 'node:test';
import { heroicCard, lutrisCard } from '../assets/views/local-games.js';
import { sourcesView } from '../assets/views/sources.js';
import { sourceLabel } from '../assets/format.js';
import { fieldReasonText, reasonText } from '../assets/views/reasons.js';

const walk = node => [node, ...node.children.flatMap(walk)];
const byId = (node, id) => walk(node).find(item => item.id === id);
const click = (node, label) => walk(node).find(item => item.tag === 'button' && item.textContent === label).handlers.click();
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
      if (name === 'id' || name === 'value') this[name] = String(value);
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
    showModal() { this.open = true; }
    close() { this.open = false; this.handlers.close?.(); }
    set textContent(value) { this.children = []; this.content = String(value); }
    get textContent() { return this.content ?? this.children.map(child => child.textContent).join(''); }
    set innerHTML(_) { throw new Error('unsafe DOM'); }
  }
  const doc = {
    createElement: tag => new Element(tag),
    createTextNode: value => Object.assign(new Element('#text'), { content: String(value) }),
    body: new Element('body'),
  };
  for (const [name, value] of Object.entries({ Node: Element, Element, document: doc })) {
    const old = Object.getOwnPropertyDescriptor(globalThis, name);
    Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
    t.after(() => { if (old) Object.defineProperty(globalThis, name, old); else delete globalThis[name]; });
  }
  return { doc };
}

const CASES = [
  {
    name: 'heroic',
    label: 'Heroic',
    factory: heroicCard,
    pathKey: 'config_dir',
    pathId: 'heroic-path',
    pollId: 'heroic-poll',
    enabledId: 'heroic-enabled',
    samplePath: '/home/fixture/.config/heroic',
    deleteLabel: 'kapi’deki Heroic verisini sil',
    invalidReason: 'heroic_config_dir_invalid',
    reasons: [
      ['heroic_dir_not_found', /dizini bulunamadı/],
      ['heroic_timestamp_missing', /timestamp\.json/],
      ['heroic_invalid_data', /biçimi geçersiz/],
      ['heroic_library_limit', /10\.000 oyun/],
      ['heroic_error', /Heroic verisi alınamadı/],
    ],
  },
  {
    name: 'lutris',
    label: 'Lutris',
    factory: lutrisCard,
    pathKey: 'db_path',
    pathId: 'lutris-path',
    pollId: 'lutris-poll',
    enabledId: 'lutris-enabled',
    samplePath: '/home/fixture/.local/share/lutris/pga.db',
    deleteLabel: 'kapi’deki Lutris verisini sil',
    invalidReason: 'lutris_db_path_invalid',
    reasons: [
      ['lutris_db_not_found', /pga\.db.*bulunamadı/],
      ['lutris_db_unreadable', /izinlerini kontrol et/],
      ['lutris_invalid_db', /oyun tablosunu içermiyor/],
      ['lutris_library_limit', /10\.000 oyun/],
      ['lutris_error', /Lutris verisi alınamadı/],
    ],
  },
];

async function setupCard(t, spec, handler) {
  const { doc } = installDOM(t);
  const fixture = () => ({
    settings: { enabled: false, [spec.pathKey]: null, poll_seconds: 300, future: 'keep-me' },
    status: { state: 'off', reason: null },
  });
  const calls = [];
  const route = new AbortController();
  const ctx = {
    signal: route.signal,
    refreshOverview() { ctx.refreshed = (ctx.refreshed ?? 0) + 1; },
    notify(msg) { ctx.notified = msg; },
    api: (path, options = {}) => {
      calls.push({ path, options, body: options.body ? { ...options.body } : undefined });
      return handler ? handler(path, options, fixture) : Promise.resolve(fixture());
    },
  };
  const view = await spec.factory(ctx);
  t.after(() => view.dispose());
  const submitForm = () => walk(view.node).find(item => item.tag === 'form').handlers.submit({ preventDefault() {} });
  return { view, calls, route, doc, ctx, submitForm };
}

test('source labels and all heroic/lutris reason codes are mapped', () => {
  for (const spec of CASES) {
    assert.equal(sourceLabel(spec.name), spec.label);
    assert.ok(fieldReasonText(spec.invalidReason));
    for (const [code, pattern] of spec.reasons) {
      assert.match(reasonText(code), pattern, code);
    }
  }
  assert.doesNotMatch(reasonText('heroic_unknown_internal_code'), /heroic_unknown_internal_code/);
  assert.doesNotMatch(reasonText('lutris_unknown_internal_code'), /lutris_unknown_internal_code/);
});

for (const spec of CASES) {
  test(`${spec.name}: test and save trim path, send null when cleared, preserve unknown settings`, async t => {
    const f = await setupCard(t, spec, async (path, options, fixture) => {
      if (path.endsWith('/test')) return { ok: true, reason: null, game_count: 14 };
      if (options.method === 'PUT') return { settings: { ...options.body }, status: { state: options.body.enabled ? 'ok' : 'off', reason: null } };
      return fixture();
    });
    const pathInput = byId(f.view.node, spec.pathId);
    const pollInput = byId(f.view.node, spec.pollId);
    assert.equal(pollInput.attrs.min, '30');
    assert.equal(pollInput.attrs.max, '86400');

    pathInput.value = `  ${spec.samplePath}  `;
    click(f.view.node, 'Bağlantıyı dene');
    await tick();
    assert.deepEqual(f.calls.at(-1), {
      path: `/v1/sources/${spec.name}/test`,
      options: { method: 'POST', body: { [spec.pathKey]: spec.samplePath } },
      body: { [spec.pathKey]: spec.samplePath },
    });
    assert.match(f.view.node.textContent, /14 oyun bulundu/);
    assert.match(f.view.node.textContent, /Ayarlar kaydedilmedi/);

    byId(f.view.node, spec.enabledId).checked = true;
    pollInput.value = '600';
    f.submitForm();
    await tick();
    assert.deepEqual(f.calls.at(-1).body, {
      enabled: true,
      [spec.pathKey]: spec.samplePath,
      poll_seconds: 600,
      future: 'keep-me',
    });
    assert.equal(f.ctx.refreshed, 1);

    pathInput.value = '   ';
    f.submitForm();
    await tick();
    assert.equal(f.calls.at(-1).body[spec.pathKey], null);
  });

  test(`${spec.name}: maps known test/validation reasons and hides raw or unknown errors`, async t => {
    for (const [code, pattern] of spec.reasons) {
      const f = await setupCard(t, spec, async (path, options, fixture) => {
        if (path.endsWith('/test')) return { ok: false, reason: code, game_count: null };
        return fixture();
      });
      click(f.view.node, 'Bağlantıyı dene');
      await tick();
      assert.match(f.view.node.textContent, pattern, code);
      f.view.dispose();
    }

    const unknown = await setupCard(t, spec, async (path, options, fixture) => {
      if (path.endsWith('/test')) return { ok: false, reason: 'secret_internal_reason', game_count: null };
      if (options.method === 'PUT') {
        const err = new Error('private server trace');
        err.status = 400;
        err.reason = spec.invalidReason;
        throw err;
      }
      return fixture();
    });
    click(unknown.view.node, 'Bağlantıyı dene');
    await tick();
    assert.doesNotMatch(unknown.view.node.textContent, /secret_internal_reason/);
    unknown.submitForm();
    await tick();
    assert.equal(walk(unknown.view.node).find(item => item.attrs.role === 'alert').textContent, fieldReasonText(spec.invalidReason));
    assert.doesNotMatch(unknown.view.node.textContent, /private server trace/);
  });

  test(`${spec.name}: abort ignores stale response, purge requires confirmation, malformed settings fail closed`, async t => {
    const pending = deferred();
    const f = await setupCard(t, spec, (path, options, fixture) => options.method ? pending.promise : Promise.resolve(fixture()));
    click(f.view.node, 'Bağlantıyı dene');
    const before = f.view.node.textContent;
    f.route.abort();
    pending.resolve({ ok: true, reason: null, game_count: 99 });
    await tick();
    assert.equal(f.view.node.textContent, before);

    const g = await setupCard(t, spec, async (path, options, fixture) => {
      if (options.method === 'DELETE') return { deleted: 7 };
      return fixture();
    });
    click(g.view.node, spec.deleteLabel);
    const dialog = g.doc.body.children.at(-1);
    assert.equal(g.calls.length, 1);
    click(dialog, 'Veriyi sil');
    await tick();
    assert.equal(g.calls.at(-1).options.method, 'DELETE');
    assert.equal(g.calls.at(-1).path, `/v1/sources/${spec.name}/data`);
    assert.match(g.ctx.notified, /7 kayıt silindi/);

    click(g.view.node, spec.deleteLabel);
    const next = g.doc.body.children.at(-1);
    g.view.dispose();
    assert.equal(next.open, false);

    await assert.rejects(setupCard(t, spec, async () => ({ settings: null })), /ayarları okunamadı/);
  });
}

for (const role of ['desktop', 'server', undefined]) {
  test(`sourcesView role=${role}: Heroic and Lutris live under Games, start collapsed, and hide on server`, async t => {
    installDOM(t);
    const settings = {
      activitywatch: { enabled: false, base_url: 'http://127.0.0.1:5600', poll_seconds: 5, hyprland_listener: true, browser_apps: [] },
      lastfm: { enabled: false, username: '', api_key_set: false, poll_seconds: 30 },
      steam: { enabled: false, api_key_set: false, steamid64_set: false, poll_seconds: 300 },
      heroic: { enabled: false, config_dir: null, poll_seconds: 300 },
      lutris: { enabled: false, db_path: null, poll_seconds: 300 },
    };
    const ctx = {
      role,
      signal: new AbortController().signal,
      refreshOverview() {},
      notify() {},
      async api(path) {
        if (path === '/v1/sources') return { sources: Object.keys(settings).map(name => ({ name, server_role_disabled: role === 'server' && ['activitywatch', 'heroic', 'lutris'].includes(name) })) };
        if (path === '/v1/media/config') return { tmdb_enabled: false, music_enabled: false, user_agent: '', tmdb_token_set: false };
        const name = path.split('/').at(-1);
        return { settings: settings[name], status: { state: 'off', reason: null } };
      },
    };
    const view = await sourcesView(ctx);
    t.after(() => view.dispose());
    const cards = view.node.querySelectorAll('.source-card');
    const names = cards.map(card => card.querySelector('.source-card-name')?.textContent);
    if (role === 'server') {
      assert.ok(!names.includes('Heroic'));
      assert.ok(!names.includes('Lutris'));
    } else {
      assert.ok(names.includes('Heroic'));
      assert.ok(names.includes('Lutris'));
      const gamesGroup = view.node.querySelectorAll('.source-group').find(group => group.querySelector('.source-group-title')?.textContent === 'Oyun');
      const gameNames = gamesGroup.querySelectorAll('.source-card-name').map(node => node.textContent);
      assert.deepEqual(gameNames, ['Steam', 'Heroic', 'Lutris']);
      for (const title of ['Heroic', 'Lutris']) {
        const card = cards.find(node => node.querySelector('.source-card-name')?.textContent === title);
        assert.equal(card.getAttribute('data-open'), 'false');
        assert.equal(card.getAttribute('data-source'), 'games');
      }
    }
  });
}
