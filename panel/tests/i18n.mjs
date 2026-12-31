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

async function shell(t) {
  class Element {
    constructor() {
      this.children = [];
      this.attrs = {};
      this.dataset = {};
      this.handlers = {};
      this.style = { setProperty() {} };
      this.classList = { toggle: (name, enabled) => { this.error = enabled; } };
    }
    setAttribute(name, value) { this.attrs[name] = value; }
    append(node) { this.children.push(node); }
    insertBefore(node) { this.children.push(node); }
    replaceChildren(...nodes) { this.children = nodes; }
    before() {}
    querySelector() { return null; }
    querySelectorAll() { return []; }
    contains(node) { return node === this || this.children.some(child => child.contains?.(node)); }
    focus() { document.activeElement = this; }
    addEventListener(name, handler) {
      const prev = this.handlers[name];
      this.handlers[name] = prev ? event => { prev(event); handler(event); } : handler;
    }
  }
  const tools = new Element();
  const ids = new Map(['content', 'navigation', 'connection', 'notice', 'logout'].map(id => [id, new Element()]));
  let selected = 'first';
  let listener;
  let reloads = 0;
  const globals = {
    Node: Element,
    Element,
    window: new Element(),
    document: Object.assign(new Element(), {
      getElementById: id => ids.get(id),
      querySelector: selector => selector === '.topbar-tools' ? tools : null,
      createElement: () => new Element(),
      createTextNode: textContent => Object.assign(new Element(), { textContent }),
    }),
    location: { reload: () => { reloads++; } },
    fetch: async () => new Response(null, { status: 404 }),
    kapiAccent: {
      list: ['first', 'middle', 'last'].map(id => ({ id, name: [id, id] })),
      get: () => selected,
      set: id => { selected = id; listener(); },
      subscribe: callback => { listener = callback; },
    },
  };
  for (const [name, value] of Object.entries(globals)) {
    const descriptor = Object.getOwnPropertyDescriptor(globalThis, name);
    Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
    t.after(() => descriptor ? Object.defineProperty(globalThis, name, descriptor) : delete globalThis[name]);
  }
  await import(`../assets/app.js?${encodeURIComponent(t.name)}`);
  await new Promise(resolve => setImmediate(resolve));
  return { tools, notice: ids.get('notice'), reloads: () => reloads };
}

test('storage write failure shows feedback in the current language without reloading', async t => {
  const { tools, notice, reloads } = await shell(t);
  const { setLang } = await import('../assets/i18n.js');
  const write = t.mock.method(localStorage, 'setItem', () => { throw new Error('fixture'); });
  const [turkish, english] = tools.children.find(node => node.className.includes('lang-switch')).children;
  english.handlers.click();
  assert.equal(write.mock.callCount(), 0);
  assert.equal(setLang('tr'), false);
  turkish.handlers.click();
  assert.equal(reloads(), 0);
  assert.equal(notice.textContent, 'Couldn’t save the language preference.');
  assert.equal(notice.hidden, false);
  assert.equal(notice.error, true);
  write.mock.restore();
  turkish.handlers.click();
  assert.equal(store.get('kapi.lang'), 'tr');
  assert.equal(reloads(), 1);
  store.delete('kapi.lang');
});

test('accent radios focus the checked colour, wrap and return focus on Escape', async t => {
  const { tools } = await shell(t);
  const control = tools.children.find(node => node.className === 'accent-control');
  const [toggle, menu] = control.children;
  const group = menu.children.find(node => node.attrs.role === 'radiogroup');
  const radios = group.children;
  const check = index => {
    assert.deepEqual(radios.map(radio => radio.tabIndex), radios.map((_, i) => i === index ? 0 : -1));
    assert.deepEqual(radios.map(radio => radio.attrs['aria-checked']), radios.map((_, i) => String(i === index)));
    assert.equal(document.activeElement, radios[index]);
  };
  const press = (node, key) => {
    let prevented = false;
    node.handlers.keydown({ key, preventDefault: () => { prevented = true; } });
    assert.equal(prevented, true);
  };
  assert.equal(toggle.attrs['aria-haspopup'], undefined);
  assert.equal(menu.hidden, true);
  toggle.handlers.click();
  assert.equal(toggle.attrs['aria-expanded'], 'true');
  check(0);
  press(radios[0], 'ArrowUp');
  check(2);
  press(radios[2], 'ArrowRight');
  check(0);
  press(radios[0], 'ArrowDown');
  check(1);
  press(radios[1], 'ArrowLeft');
  check(0);
  press(radios[0], 'End');
  check(2);
  press(radios[2], 'Home');
  check(0);
  press(document, 'Escape');
  assert.equal(menu.hidden, true);
  assert.equal(toggle.attrs['aria-expanded'], 'false');
  assert.equal(document.activeElement, toggle);
  // Tabbing focus outside the accent control closes the popup; focus inside keeps it open.
  toggle.handlers.click();
  assert.equal(menu.hidden, false);
  control.handlers.focusout({ relatedTarget: radios[1] });
  assert.equal(menu.hidden, false);
  control.handlers.focusout({ relatedTarget: tools });
  assert.equal(menu.hidden, true);
  assert.equal(toggle.attrs['aria-expanded'], 'false');
});

const TURKISH_CHARS = /[çğıöşüÇĞİÖŞÜ]/;

function makeMiniDOM(t) {
  class MiniElement {
    constructor(tag = 'div') {
      this.tag = tag.toUpperCase();
      this.children = [];
      this.attrs = {};
      this.dataset = {};
      this.handlers = {};
      this.style = { setProperty() {}, removeProperty() {}, getPropertyValue: () => '' };
      this.classList = { toggle() {}, add() {}, remove() {}, contains: () => false };
      this.value = '';
      this.checked = false;
      this.disabled = false;
      this.hidden = false;
      this.open = false;
    }
    get className() { return this.attrs.class || ''; }
    set className(value) { this.attrs.class = value; }
    get id() { return this.attrs.id || ''; }
    set id(value) { this.attrs.id = value; }
    get placeholder() { return this.attrs.placeholder || ''; }
    set placeholder(value) { this.attrs.placeholder = value; }
    get href() { return this.attrs.href || ''; }
    set href(value) { this.attrs.href = value; }
    get hash() { return this.href.startsWith('#') ? this.href : ''; }
    get textContent() { return this._text ?? this.children.map(child => child.textContent ?? '').join(''); }
    set textContent(value) { this._text = String(value); this.children = []; }
    setAttribute(name, value) { this.attrs[name] = String(value); if (name === 'hidden') this.hidden = true; }
    getAttribute(name) { return Object.hasOwn(this.attrs, name) ? this.attrs[name] : null; }
    removeAttribute(name) { delete this.attrs[name]; if (name === 'hidden') this.hidden = false; }
    append(...nodes) { for (const node of nodes) this.children.push(typeof node === 'string' ? Object.assign(new MiniElement('#text'), { _text: node }) : node); }
    insertBefore(node) { this.children.unshift(node); }
    replaceChildren(...nodes) { this._text = undefined; this.children = nodes.map(node => typeof node === 'string' ? Object.assign(new MiniElement('#text'), { _text: node }) : node); }
    before() {}
    remove() {}
    focus() {}
    select() {}
    dispatchEvent() { return true; }
    addEventListener(name, handler) {
      const prev = this.handlers[name];
      this.handlers[name] = prev ? event => { prev(event); handler(event); } : handler;
    }
    removeEventListener() {}
    contains(node) { return node === this || this.children.some(child => child.contains?.(node)); }
    closest() { return null; }
    querySelector(selector) { return this.querySelectorAll(selector)[0] ?? null; }
    querySelectorAll(selector) {
      const out = [];
      const match = node => {
        if (!node || node.tag === '#TEXT') return false;
        if (selector.startsWith('#')) return node.id === selector.slice(1);
        if (selector.startsWith('.')) return node.className.split(/\s+/).includes(selector.slice(1));
        return node.tag === selector.toUpperCase();
      };
      const walk = node => {
        for (const child of node.children || []) {
          if (match(child)) out.push(child);
          walk(child);
        }
      };
      walk(this);
      return out;
    }
  }
  const body = new MiniElement('body');
  const doc = Object.assign(new MiniElement('#document'), {
    body,
    documentElement: new MiniElement('html'),
    title: '',
    cookie: '',
    hidden: false,
    getElementById: id => body.querySelector(`#${id}`),
    createElement: tag => new MiniElement(tag),
    createTextNode: text => Object.assign(new MiniElement('#text'), { _text: String(text) }),
  });
  const saved = { Node: globalThis.Node, Element: globalThis.Element, document: globalThis.document, window: globalThis.window };
  Object.defineProperty(globalThis, 'Node', { value: MiniElement, configurable: true, writable: true });
  Object.defineProperty(globalThis, 'Element', { value: MiniElement, configurable: true, writable: true });
  Object.defineProperty(globalThis, 'document', { value: doc, configurable: true, writable: true });
  Object.defineProperty(globalThis, 'window', { value: new MiniElement('window'), configurable: true, writable: true });
  t.after(() => {
    for (const [key, value] of Object.entries(saved)) {
      if (value === undefined) delete globalThis[key];
      else Object.defineProperty(globalThis, key, { value, configurable: true, writable: true });
    }
  });
  const collect = (node, { skipHidden = false } = {}) => {
    if (!node || (skipHidden && node.hidden)) return [];
    const items = [];
    if (node._text) items.push(node._text);
    for (const attr of ['placeholder', 'title', 'aria-label']) {
      if (node.attrs?.[attr]) items.push(node.attrs[attr]);
    }
    for (const child of node.children || []) items.push(...collect(child, { skipHidden }));
    return items;
  };
  return { MiniElement, doc, body, collect };
}

test('all panel asset modules load cleanly in English mode', async () => {
  store.set('kapi.lang', 'en');
  const { readdirSync } = await import('node:fs');
  const { join, relative } = await import('node:path');
  const { fileURLToPath, pathToFileURL } = await import('node:url');
  const assetsDir = fileURLToPath(new URL('../assets', import.meta.url));
  const files = [];
  const walk = dir => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (entry.isFile() && entry.name.endsWith('.js') && entry.name !== 'app.js' && entry.name !== 'theme.js') files.push(full);
    }
  };
  walk(assetsDir);
  assert.ok(files.length > 30, `expected panel asset modules, found ${files.length}`);
  for (const file of files.sort()) {
    await import(pathToFileURL(file).href);
    assert.ok(relative(assetsDir, file));
  }
});

test('ownership labels and source-card collector text translate server Turkish strings in English mode', async t => {
  store.set('kapi.lang', 'en');
  const { MiniElement, collect } = makeMiniDOM(t);
  const { ownerLabel, ownerPhrase, ownershipControls } = await import('../assets/views/ownership.js');
  assert.equal(ownerLabel({ owner: null, owner_label: 'Devredilmeyi bekliyor', local: false }), 'Waiting for handover');
  assert.equal(ownerLabel({ owner: 'self', owner_label: 'Bu cihazda toplanıyor', local: true }), 'Collected on this device');
  assert.equal(ownerLabel({ owner: 'server', owner_label: 'Sunucuda', local: false }), 'On the server');
  assert.equal(ownerLabel({ owner: 'peer', owner_label: 'Laptop cihazında', local: false }), 'On Laptop');
  assert.equal(ownerPhrase({ owner: null, owner_label: 'Devredilmeyi bekliyor', local: false }), 'waiting for handover');
  assert.equal(ownerPhrase({ owner: 'server', owner_label: 'Sunucuda', local: false }), 'on the server');
  assert.equal(ownerPhrase({ owner: 'peer', owner_label: 'Laptop cihazında', local: false }), 'on Laptop');
  assert.equal(ownerPhrase({}), 'on another device');

  const controls = ownershipControls({ notify() {}, api: async () => ({}) }, 'lastfm', { local: false, owner: 'server', owner_label: 'Sunucuda' }, () => {});
  t.after(() => controls.dispose());
  const text = collect(controls.node).join(' ');
  assert.ok(controls.node.textContent.includes('Collected by: On the server'), controls.node.textContent);
  assert.ok(!TURKISH_CHARS.test(text), text);

  const { sourceCardContext } = await import('../assets/views/source-card.js');
  for (const [ownership, expected] of [
    [{ owner: 'server', local: false, owner_label: 'Sunucuda', collector: { device_id: 'server', name: 'Sunucu', is_self: false } }, 'The server is collecting this source right now; this device isn’t collecting.'],
    [{ owner: 'server', local: false, owner_label: 'Sunucuda' }, 'This source is collected on the server; this device isn’t collecting.'],
    [{ owner: 'peer', local: false, owner_label: 'Laptop cihazında' }, 'This source is collected on Laptop; this device isn’t collecting.'],
    [{ owner: null, local: false, owner_label: 'Devredilmeyi bekliyor' }, 'The source is waiting for handover; this device isn’t collecting.'],
  ]) {
    const shell = sourceCardContext({ api: async () => ({ settings: { enabled: false }, status: { state: 'off' }, ownership }), notify() {}, state: {} }, { name: 'lastfm' });
    await shell.ctx.api('/v1/sources/lastfm');
    const body = new MiniElement('section');
    const toggleInput = Object.assign(new MiniElement('input'), { id: 'lf-enabled' });
    body.append(toggleInput);
    const wrapped = shell.wrap(body, { title: 'Last.fm', description: 'Music source', enabledId: 'lf-enabled' });
    t.after(() => shell.dispose());
    const note = wrapped.querySelector('.source-card-collector');
    assert.equal(note.textContent, expected);
    assert.ok(!TURKISH_CHARS.test(collect(wrapped).join(' ')), collect(wrapped).join(' '));
  }
});

test('source cards and push settings use English placeholders and leak no Turkish characters', async t => {
  store.set('kapi.lang', 'en');
  const { collect } = makeMiniDOM(t);
  const { listenbrainzCard } = await import('../assets/views/listenbrainz.js');
  const lb = await listenbrainzCard({
    api: async () => ({ settings: { enabled: false, username: '', user_agent: '', poll_seconds: 60 }, status: { state: 'off' } }),
    notify() {},
    signal: new AbortController().signal,
  });
  t.after(() => lb.dispose());
  const lbText = collect(lb.node).join(' ');
  assert.ok(lbText.includes('kapi/<version> (https://github.com/BnSirius/kapi)'), lbText);
  assert.ok(!TURKISH_CHARS.test(lbText), lbText);

  const { mediaCards } = await import('../assets/views/media.js');
  const media = await mediaCards({
    api: async () => ({ tmdb_enabled: false, tmdb_token_set: false, igdb_enabled: false, igdb_configured: false, music_enabled: false, user_agent: '', auto_enabled: true }),
    notify() {},
    signal: new AbortController().signal,
  });
  t.after(() => media.dispose());
  const mediaText = media.nodes.flatMap(node => collect(node)).join(' ');
  assert.ok(mediaText.includes('kapi/<version> (https://github.com/BnSirius/kapi)'), mediaText);
  assert.ok(mediaText.includes('IGDB Client ID'), mediaText);
  assert.ok(!TURKISH_CHARS.test(mediaText), mediaText);

  const { retroachievementsCard } = await import('../assets/views/retroachievements.js');
  const ra = await retroachievementsCard({
    api: async () => ({ settings: { enabled: false, username: '', api_key_set: false, poll_seconds: 300 }, status: { state: 'off' } }),
    notify() {},
    refreshOverview() {},
    signal: new AbortController().signal,
  });
  t.after(() => ra.dispose());
  const raText = collect(ra.node).join(' ');
  assert.ok(raText.includes('RetroAchievements'), raText);
  assert.ok(!TURKISH_CHARS.test(raText), raText);

  const { gameScrobbleCard } = await import('../assets/views/game-scrobble.js');
  const gs = await gameScrobbleCard({
    api: async () => ({ settings: { enabled: false, now_ttl_seconds: 7200 }, status: { state: 'off' } }),
    notify() {},
    refreshOverview() {},
    signal: new AbortController().signal,
  });
  t.after(() => gs.dispose());
  const gsText = collect(gs.node).join(' ');
  assert.ok(gsText.includes('Game scrobble'), gsText);
  assert.ok(gsText.includes('kapi game-wrap'), gsText);
  assert.ok(!TURKISH_CHARS.test(gsText), gsText);

  const { tokensView } = await import('../assets/views/tokens.js');
  const tok = await tokensView({
    api: async path => path === '/v1/views'
      ? [{ id: 'owner', name: 'Owner', enabled: true, builtin: true, rules: [], event_types: [], now_slots: [], usage_kinds: [] }]
      : [],
    notify() {},
    signal: new AbortController().signal,
  });
  const tokText = collect(tok.node).join(' ');
  assert.ok(tokText.includes('game_scrobble.write'), tokText);
  assert.ok(tokText.includes('Send game scrobbles'), tokText);
  assert.ok(!TURKISH_CHARS.test(tokText), tokText);
  tok.dispose();

  const { pushCard } = await import('../assets/views/sync-leave.js');
  const push = pushCard({ api: async () => ({}), alive: () => true, refresh: async () => {}, notify() {}, setDialog() {} }, {});
  const pushText = collect(push).join(' ');
  assert.ok(pushText.includes('https://server.example'), pushText);
  assert.ok(!TURKISH_CHARS.test(pushText), pushText);
});

test('sources view search folds using English locale and renders no Turkish characters', async t => {
  store.set('kapi.lang', 'en');
  const { collect } = makeMiniDOM(t);
  const { sourcesView } = await import('../assets/views/sources.js');
  const routes = {
    '/v1/sources': { sources: ['activitywatch', 'lastfm', 'listenbrainz', 'retroachievements', 'heroic', 'lutris', 'game_scrobble'].map(name => ({ name, state: 'off', enabled: false })) },
    '/v1/sources/activitywatch': { settings: { enabled: false, base_url: 'http://127.0.0.1:5600', poll_seconds: 5, hyprland_listener: true, browser_apps: [] }, status: { state: 'off' } },
    '/v1/sources/lastfm': { settings: { enabled: false, username: '', api_key_set: false, poll_seconds: 60 }, status: { state: 'off' } },
    '/v1/sources/listenbrainz': { settings: { enabled: false, username: '', user_agent: '', poll_seconds: 60 }, status: { state: 'off' } },
    '/v1/sources/retroachievements': { settings: { enabled: false, username: '', api_key_set: false, poll_seconds: 300 }, status: { state: 'off' } },
    '/v1/sources/heroic': { settings: { enabled: false, config_dir: null, poll_seconds: 300 }, status: { state: 'off' } },
    '/v1/sources/lutris': { settings: { enabled: false, db_path: null, poll_seconds: 300 }, status: { state: 'off' } },
    '/v1/sources/game_scrobble': { settings: { enabled: false, now_ttl_seconds: 7200 }, status: { state: 'off' } },
    '/v1/media/config': { tmdb_enabled: false, tmdb_token_set: false, igdb_enabled: false, igdb_configured: false, music_enabled: false, user_agent: '', auto_enabled: true },
  };
  const view = await sourcesView({ api: async path => routes[path] ?? {}, notify() {}, refreshOverview() {}, state: {}, signal: new AbortController().signal });
  t.after(() => view.dispose());
  const allText = collect(view.node).join(' ');
  assert.ok(!TURKISH_CHARS.test(allText), `Turkish leaked in sourcesView: ${allText.match(/.{0,25}[çğıöşüÇĞİÖŞÜ].{0,25}/)}`);

  const { fieldReasonText, reasonText } = await import('../assets/views/reasons.js');
  const { sourceLabel } = await import('../assets/format.js');
  assert.equal(sourceLabel('heroic'), 'Heroic');
  assert.equal(sourceLabel('lutris'), 'Lutris');
  assert.equal(sourceLabel('retroachievements'), 'RetroAchievements');
  assert.equal(sourceLabel('game_scrobble'), 'Game scrobble');
  const localGameReasons = [
    fieldReasonText('heroic_config_dir_invalid'),
    fieldReasonText('lutris_db_path_invalid'),
    fieldReasonText('retroachievements_username_required'),
    fieldReasonText('retroachievements_username_invalid'),
    fieldReasonText('retroachievements_api_key_invalid'),
    ...[
      'heroic_dir_not_found', 'heroic_timestamp_missing', 'heroic_invalid_data', 'heroic_library_limit', 'heroic_error',
      'lutris_db_not_found', 'lutris_db_unreadable', 'lutris_invalid_db', 'lutris_library_limit', 'lutris_error',
      'retroachievements_credentials_missing', 'retroachievements_access_denied', 'retroachievements_rate_limited',
      'retroachievements_backoff', 'retroachievements_unavailable', 'retroachievements_invalid_response',
      'retroachievements_http_error', 'retroachievements_progress_pending', 'retroachievements_error',
      'game_scrobble_error',
    ].map(code => reasonText(code)),
  ].join(' ');
  assert.ok(!TURKISH_CHARS.test(localGameReasons), `Turkish leaked in game reasons: ${localGameReasons}`);

  const search = view.node.querySelector('.source-search');
  search.value = 'musicbrainz';
  search.handlers.input();
  const cards = view.node.querySelectorAll('.source-card');
  const visible = cards.filter(card => !card.hidden).map(card => card.querySelector('.source-card-name')?.textContent);
  assert.ok(visible.some(name => name?.includes('MusicBrainz')), `expected MusicBrainz match, got ${visible}`);
});

test('app shell replaces all static Turkish index.html text when English is active', async t => {
  store.set('kapi.lang', 'en');
  const { MiniElement, doc, body } = makeMiniDOM(t);
  const bySelector = new Map();
  const register = (selector, node) => { bySelector.set(selector, node); return node; };
  const skip = register('.skip', Object.assign(new MiniElement('a'), { className: 'skip' }));
  skip.textContent = 'İçeriğe geç';
  const rail = register('.rail', Object.assign(new MiniElement('aside'), { className: 'rail' }));
  rail.setAttribute('aria-label', 'Panel araçları');
  const brand = register('.brand', Object.assign(new MiniElement('a'), { className: 'brand' }));
  brand.setAttribute('aria-label', 'kapi genel bakış');
  const nav = register('#navigation', Object.assign(new MiniElement('nav'), { id: 'navigation' }));
  nav.setAttribute('aria-label', 'Ana gezinme');
  const navGroups = [['summary', 'Özet'], ['manage', 'Yönetim'], ['vault', 'Kasa']].map(([group, label]) => {
    const node = register(`.nav-group-label[data-group="${group}"]`, new MiniElement('span'));
    node.textContent = label;
    return node;
  });
  const navLinks = [
    ['genel', 'Genel bakış'], ['bugun', 'Bugün'], ['ozetler', 'Özetler'], ['kaynaklar', 'Kaynaklar'],
    ['gorunumler', 'Görünümler'], ['gizlilik', 'Gizlilik'], ['tokenlar', 'Token’lar'], ['senkron', 'Senkron'],
    ['hesap', 'Hesap'], ['veri', 'Veri'], ['guncelleme', 'Güncelleme'],
  ].map(([route, label]) => {
    const link = Object.assign(new MiniElement('a'), { href: `#/${route}` });
    const span = new MiniElement('span'); span.textContent = label; link.append(span); nav.append(link);
    return link;
  });
  const paletteSpan = register('#palette-open span', new MiniElement('span'));
  paletteSpan.textContent = 'Ara veya git…';
  const connection = register('#connection', Object.assign(new MiniElement('span'), { id: 'connection' }));
  connection.textContent = 'Bağlanıyor';
  const themeLabel = register('#theme-label', Object.assign(new MiniElement('span'), { id: 'theme-label' }));
  themeLabel.textContent = 'Görünüm';
  const themeChoices = ['system', 'light', 'dark'].map(choice => register(`[data-theme-choice="${choice}"]`, new MiniElement('button')));
  const openApp = register('#open-app', Object.assign(new MiniElement('a'), { id: 'open-app' }));
  const openAppSpan = register('#open-app span', new MiniElement('span'));
  openAppSpan.textContent = 'Uygulama';
  const logout = register('#logout', Object.assign(new MiniElement('button'), { id: 'logout' }));
  const logoutSpan = register('#logout span', new MiniElement('span'));
  logoutSpan.textContent = 'Oturumu kapat';
  const content = register('#content', Object.assign(new MiniElement('main'), { id: 'content' }));
  const loading = register('#content .loading', Object.assign(new MiniElement('p'), { className: 'loading' }));
  loading.textContent = 'kapi durumu alınıyor…';
  const notice = register('#notice', Object.assign(new MiniElement('p'), { id: 'notice' }));
  const footerSpan = register('.footer span', new MiniElement('span'));
  footerSpan.textContent = 'kapi / özel alan';
  const version = register('#version', Object.assign(new MiniElement('span'), { id: 'version' }));
  version.textContent = 'Oturumla korunan erişim';
  const credit = register('#credit', Object.assign(new MiniElement('span'), { id: 'credit' }));
  const author = Object.assign(new MiniElement('a'), { className: 'credit-link' }); author.textContent = 'BnSirius';
  const heart = Object.assign(new MiniElement('span'), { className: 'heart' });
  const love = register('#credit .heart-love', Object.assign(new MiniElement('span'), { className: 'heart-love' })); love.textContent = 'sevgi';
  heart.append(love); credit.append(author, heart);
  const pageTitle = register('#page-title', Object.assign(new MiniElement('span'), { id: 'page-title' }));
  pageTitle.textContent = 'Kontrol paneli';
  const metaDesc = register('meta[name="description"]', new MiniElement('meta'));
  metaDesc.setAttribute('content', 'kapi kişisel veri ve gizlilik ayarları.');
  const tools = register('.topbar-tools', new MiniElement('div'));
  body.append(skip, rail, brand, nav, connection, themeLabel, openApp, logout, content, notice, footerSpan, version, credit, pageTitle, tools);

  doc.getElementById = id => bySelector.get(`#${id}`) ?? null;
  doc.querySelector = selector => bySelector.get(selector) ?? null;
  doc.querySelectorAll = selector => selector === 'a[href^="#/"]' ? navLinks : [];
  nav.querySelectorAll = selector => selector === 'a[href^="#/"]' || selector === 'a' ? navLinks : [];

  const prevFetch = globalThis.fetch;
  const prevLocation = globalThis.location;
  globalThis.fetch = async () => new Response(null, { status: 404 });
  globalThis.location = { hash: '#/genel', reload() {} };
  t.after(() => { globalThis.fetch = prevFetch; globalThis.location = prevLocation; });

  await import(`../assets/app.js?shell-en=${Date.now()}`);
  await new Promise(resolve => setImmediate(resolve));

  assert.equal(skip.textContent, 'Skip to content');
  assert.equal(rail.getAttribute('aria-label'), 'Panel tools');
  assert.equal(brand.getAttribute('aria-label'), 'kapi overview');
  assert.equal(nav.getAttribute('aria-label'), 'Main navigation');
  assert.deepEqual(navGroups.map(group => group.textContent), ['Summary', 'Management', 'Vault']);
  assert.deepEqual(navLinks.map(link => link.children[0].textContent), ['Overview', 'Today', 'Recaps', 'Sources', 'Views', 'Privacy', 'Tokens', 'Sync', 'Account', 'Data', 'Updates']);
  assert.equal(paletteSpan.textContent, 'Search or go…');
  assert.equal(themeLabel.textContent, 'Appearance');
  assert.equal(themeChoices[0].getAttribute('aria-label'), 'System theme');
  assert.equal(themeChoices[1].getAttribute('aria-label'), 'Light theme (day)');
  assert.equal(themeChoices[2].getAttribute('aria-label'), 'Dark theme (night)');
  assert.equal(openAppSpan.textContent, 'App');
  assert.equal(openApp.getAttribute('title'), 'Go to the kapi app');
  assert.equal(logoutSpan.textContent, 'Sign out');
  assert.equal(logout.getAttribute('title'), 'Sign out');
  assert.equal(footerSpan.textContent, 'kapi / private space');
  assert.equal(version.textContent, 'Session-protected access');
  assert.equal(love.textContent, 'love');
  assert.equal(credit.textContent, 'Made by BnSirius with love');
  assert.equal(metaDesc.getAttribute('content'), 'kapi personal data and privacy settings.');
  assert.ok(!TURKISH_CHARS.test([
    skip.textContent, rail.getAttribute('aria-label'), brand.getAttribute('aria-label'), nav.getAttribute('aria-label'),
    ...navLinks.map(link => link.children[0].textContent), paletteSpan.textContent, themeLabel.textContent,
    ...themeChoices.map(b => b.getAttribute('aria-label')), openAppSpan.textContent, openApp.getAttribute('title'),
    logoutSpan.textContent, logout.getAttribute('title'), footerSpan.textContent, version.textContent,
    credit.textContent, metaDesc.getAttribute('content'),
  ].join(' ')));
});

test('sync pairing waiting cards show Cancel pairing in English without Turkish leakage', async t => {
  store.set('kapi.lang', 'en');
  const { collect } = makeMiniDOM(t);
  const oldWindow = Object.getOwnPropertyDescriptor(globalThis, 'window');
  Object.defineProperty(globalThis, 'window', { value: { addEventListener() {}, removeEventListener() {} }, configurable: true, writable: true });
  t.after(() => oldWindow ? Object.defineProperty(globalThis, 'window', oldWindow) : delete globalThis.window);
  const { syncView } = await import('../assets/views/sync.js');
  const { connectComputer } = await import('../assets/views/connect-computer.js');
  const FP = 'ab'.repeat(32);

  const ownerView = await syncView({
    signal: new AbortController().signal,
    notify() {},
    refreshOverview() {},
    api: async () => ({
      enabled: true, worker_on: true, folder: '/srv/kapi', fingerprint: FP, device_id: 'own', owner: true,
      control_revision: 2, key_epoch: 1, devices: [{ device_id: 'own', name: 'Desktop', role: 'desktop', status: 'active', is_self: true, fingerprint: FP }],
      queue: { head: 1, sealed_through: 1, published_through: 1, records: 0, bytes: 0, privacy_blocked: false },
      worker: { scan_at: 1763500000, applied_total: 0, error: null }, waits: {}, halted: [], fork_revision: null,
      baseline: [], activitywatch_missing: 0, join: null,
      pairing: { pair_id: 'p-en', state: 'open', attempts: 0, owner_fingerprint: FP },
    }),
  });
  t.after(() => ownerView.dispose());
  const ownerText = collect(ownerView.node).join(' ');
  assert.ok(ownerText.includes('Cancel pairing'), ownerText);
  assert.ok(!TURKISH_CHARS.test(ownerText), ownerText);

  const joinView = await syncView({
    signal: new AbortController().signal,
    notify() {},
    refreshOverview() {},
    api: async () => ({
      enabled: false, folder: null, pairing: null,
      join: { pair_id: 'j-en', state: 'requested', attempts: 0, request: 'REQ-EN', owner_fingerprint: FP, sign_fingerprint: 'cd'.repeat(32), kx_fingerprint: 'ef'.repeat(32) },
    }),
  });
  t.after(() => joinView.dispose());
  const joinText = collect(joinView.node).join(' ');
  assert.ok(joinText.includes('Cancel pairing'), joinText);
  assert.ok(!TURKISH_CHARS.test(joinText), joinText);

  const connect = connectComputer({
    signal: new AbortController().signal,
    origin: () => 'https://server.example',
    pollMs: 3600000,
    api: async path => path === '/v1/sync/invite'
      ? { pair_id: 'c-en', connect: 'kapi-connect-v1:TEST', expires_at: 1763500600, owner_fingerprint: FP }
      : { enabled: true, owner: true, devices: [], pairing: { pair_id: 'c-en', state: 'open', attempts: 0, owner_fingerprint: FP } },
  });
  t.after(() => connect.dispose());
  await connect.ready;
  // Find and trigger "Create a connection code" button.
  const findBtn = (node, label) => node.tag === 'BUTTON' && node.textContent === label ? node : (node.children || []).map(c => findBtn(c, label)).find(Boolean);
  const createBtn = findBtn(connect.node, 'Create a connection code');
  assert.ok(createBtn);
  createBtn.handlers?.click?.();
  await new Promise(resolve => setImmediate(resolve));
  await new Promise(resolve => setImmediate(resolve));
  const connectText = collect(connect.node).join(' ');
  assert.ok(connectText.includes('Cancel pairing'), connectText);
  assert.ok(!TURKISH_CHARS.test(connectText), connectText);
});
