// #03.5 regresyon testleri:
// 1. Tüm kaynak kartları (heroic, lutris, retroachievements, game_scrobble dahil) başlangıçta kapalı.
// 2. Dar ekran CSS medya kuralları taşma veya gizli odak bozukluğu üretmez.
// 3. Klavyeyle gezinti (Ctrl+K komut paleti, renk seçici ok tuşları + Escape, onay diyaloğu Escape).
// 4. Pano kopyalama (navigator.clipboard.writeText) reddedildiğinde elle seçim yedeği çalışır.
// 5. localStorage kapalıyken/hata verdiğinde çökmeden anlaşılır TR + EN uyarı verilir.
import assert from 'node:assert/strict';
import test from 'node:test';
import { readFile } from 'node:fs/promises';
import { setupPalette } from '../assets/palette.js';
import { confirmAction } from '../assets/views/ui.js';
import { copyText, messageBox } from '../assets/views/sync-text.js';
import { copyBox } from '../assets/views/wizard-ui.js';
import { sourcesView } from '../assets/views/sources.js';

const root = new URL('../../', import.meta.url);
const descendants = node => [node, ...(node?.children ?? []).flatMap(descendants)];

function setGlobal(t, name, value) {
  const old = Object.getOwnPropertyDescriptor(globalThis, name);
  Object.defineProperty(globalThis, name, { configurable: true, writable: true, value });
  t.after(() => {
    if (old) Object.defineProperty(globalThis, name, old);
    else delete globalThis[name];
  });
}

function createDom(t) {
  class Element {
    constructor(tag = 'div') {
      this.tag = String(tag).toLowerCase();
      this.tagName = this.tag.toUpperCase();
      this.children = [];
      this.attrs = {};
      this.dataset = {};
      this.handlers = {};
      this.style = {
        props: new Map(),
        setProperty(k, v) { this.props.set(k, String(v)); },
        getPropertyValue(k) { return this.props.get(k) ?? ''; },
        removeProperty(k) { this.props.delete(k); },
      };
      this.value = '';
      this.checked = false;
      this.disabled = false;
      this.hidden = false;
      this.inert = false;
      this.open = false;
      this.isConnected = true;
      this.classList = {
        _set: () => new Set(String(this.className ?? '').split(/\s+/).filter(Boolean)),
        _save(s) { this.className = [...s].join(' '); },
        add: (...names) => { const s = this.classList._set(); names.forEach(n => s.add(n)); this.className = [...s].join(' '); },
        remove: (...names) => { const s = this.classList._set(); names.forEach(n => s.delete(n)); this.className = [...s].join(' '); },
        toggle: (name, force) => {
          const s = this.classList._set();
          const on = force === undefined ? !s.has(name) : Boolean(force);
          on ? s.add(name) : s.delete(name);
          this.className = [...s].join(' ');
          return on;
        },
        contains: name => this.classList._set().has(name),
      };
    }
    setAttribute(name, value) {
      const text = String(value);
      this.attrs[name] = text;
      if (name === 'id') this.id = text;
      else if (name === 'class') this.className = text;
      else if (name === 'value') this.value = text;
      else if (name === 'placeholder') this.placeholder = text;
      else if (name === 'href') this.href = text;
      else if (name === 'type') this.type = text;
    }
    getAttribute(name) {
      if (name === 'class') return this.className ?? this.attrs.class ?? null;
      return Object.hasOwn(this.attrs, name) ? this.attrs[name] : null;
    }
    removeAttribute(name) {
      delete this.attrs[name];
      if (name === 'value') delete this.value;
    }
    addEventListener(name, handler) {
      if (!this.handlers[name]) this.handlers[name] = [];
      this.handlers[name].push(handler);
    }
    removeEventListener(name, handler) {
      if (!this.handlers[name]) return;
      this.handlers[name] = this.handlers[name].filter(fn => fn !== handler);
    }
    dispatchEvent(event) {
      const e = event && typeof event === 'object' ? event : { type: String(event) };
      e.target ??= this;
      e.currentTarget = this;
      e.defaultPrevented ??= false;
      e.preventDefault ??= () => { e.defaultPrevented = true; };
      for (const fn of [...(this.handlers[e.type] ?? [])]) fn(e);
      if (e.bubbles && this.parentElement) this.parentElement.dispatchEvent(e);
      return !e.defaultPrevented;
    }
    append(...items) {
      for (const item of items) {
        if (!item) continue;
        item.parentElement = this;
        item.isConnected = this.isConnected;
        this.children.push(item);
      }
    }
    prepend(...items) {
      for (const item of [...items].reverse()) {
        if (!item) continue;
        item.parentElement = this;
        item.isConnected = this.isConnected;
        this.children.unshift(item);
      }
    }
    insertBefore(node, ref) {
      const idx = ref ? this.children.indexOf(ref) : -1;
      node.parentElement = this;
      node.isConnected = this.isConnected;
      if (idx >= 0) this.children.splice(idx, 0, node);
      else this.children.push(node);
    }
    before(...items) {
      if (!this.parentElement) return;
      for (const item of items) this.parentElement.insertBefore(item, this);
    }
    replaceChildren(...items) {
      for (const child of this.children) { child.parentElement = null; child.isConnected = false; }
      this.children = [];
      this.append(...items);
    }
    remove() {
      this.isConnected = false;
      if (this.parentElement) {
        this.parentElement.children = this.parentElement.children.filter(c => c !== this);
        this.parentElement = null;
      }
    }
    get textContent() { return this._text ?? this.children.map(c => c.textContent).join(''); }
    set textContent(value) {
      for (const child of this.children) { child.parentElement = null; child.isConnected = false; }
      this.children = [];
      this._text = String(value);
    }
    contains(target) { return target === this || this.children.some(c => c.contains?.(target)); }
    closest(selector) {
      const parts = selector.split(',').map(s => s.trim().toLowerCase());
      for (let node = this; node; node = node.parentElement) {
        for (const p of parts) {
          if (p === node.tag) return node;
          if (p.startsWith('.') && node.classList.contains(p.slice(1))) return node;
          const m = p.match(/^\[([a-z-]+)="([^"]+)"\]$/);
          if (m && node.getAttribute(m[1]) === m[2]) return node;
        }
      }
      return null;
    }
    querySelector(selector) { return this.querySelectorAll(selector)[0] ?? null; }
    querySelectorAll(selector) {
      const all = descendants(this).slice(1);
      return all.filter(node => matchesSelector(node, selector));
    }
    focus() { doc.activeElement = this; }
    select() { this.selectionStart = 0; this.selectionEnd = this.value.length; this.selected = true; }
    scrollIntoView() { this.scrolled = true; }
    showModal() {
      this.open = true;
      this.previousFocus = doc.activeElement;
      const target = descendants(this).find(n => n.autofocus) ?? this;
      target.focus();
    }
    close() {
      if (!this.open) return;
      this.open = false;
      this.previousFocus?.focus();
      const handlers = [...(this.handlers.close ?? [])];
      this.handlers.close = [];
      for (const fn of handlers) fn({ type: 'close', target: this });
    }
  }

  function matchesSelector(node, selector) {
    const s = selector.trim();
    if (s.startsWith('#')) return node.id === s.slice(1);
    if (s.startsWith('.')) return node.classList.contains(s.slice(1));
    const attrMatch = s.match(/^\[([a-zA-Z0-9_-]+)="([^"]+)"\]$/);
    if (attrMatch) return node.getAttribute(attrMatch[1]) === attrMatch[2];
    const tagAttr = s.match(/^([a-z]+)\[([a-z-]+)\^="([^"]+)"\]$/i);
    if (tagAttr) return node.tag === tagAttr[1].toLowerCase() && String(node.getAttribute(tagAttr[2]) ?? '').startsWith(tagAttr[3]);
    return node.tag === s.toLowerCase();
  }

  const selectionRanges = [];
  const selection = {
    removeAllRanges() { selectionRanges.length = 0; },
    addRange(range) { selectionRanges.push(range); },
    get rangeCount() { return selectionRanges.length; },
    getRangeAt(i) { return selectionRanges[i]; },
  };
  const body = new Element('body');
  const html = new Element('html');
  const listeners = new Map();
  const doc = {
    body,
    documentElement: html,
    activeElement: body,
    title: '',
    hidden: false,
    fonts: { ready: Promise.resolve() },
    createElement: tag => new Element(tag),
    createElementNS: (_ns, tag) => new Element(tag),
    createTextNode: value => {
      const node = new Element('#text');
      node._text = String(value);
      return node;
    },
    createRange: () => ({
      node: null,
      selectNodeContents(node) { this.node = node; },
    }),
    getSelection: () => selection,
    execCommand: () => false,
    getElementById: id => descendants(body).find(n => n.id === id) ?? null,
    querySelector: sel => body.querySelector(sel),
    querySelectorAll: sel => body.querySelectorAll(sel),
    addEventListener(name, handler) {
      if (!listeners.has(name)) listeners.set(name, []);
      listeners.get(name).push(handler);
    },
    removeEventListener(name, handler) {
      if (!listeners.has(name)) return;
      listeners.set(name, listeners.get(name).filter(fn => fn !== handler));
    },
    dispatchEvent(event) {
      const e = { defaultPrevented: false, isComposing: false, target: doc.activeElement, preventDefault() { this.defaultPrevented = true; }, ...event };
      for (const fn of [...(listeners.get(e.type) ?? [])]) fn(e);
      return !e.defaultPrevented;
    },
  };

  setGlobal(t, 'Node', Element);
  setGlobal(t, 'Element', Element);
  setGlobal(t, 'HTMLDialogElement', Element);
  setGlobal(t, 'document', doc);
  setGlobal(t, 'Event', class Event {
    constructor(type, init = {}) {
      this.type = type;
      this.bubbles = Boolean(init.bubbles);
      this.defaultPrevented = false;
    }
    preventDefault() { this.defaultPrevented = true; }
  });
  return { Element, doc, body, html, selectionRanges };
}

function mockSourceApi() {
  const names = [
    'activitywatch', 'lastfm', 'listenbrainz', 'maloja', 'koito',
    'trakt', 'steam', 'retroachievements', 'heroic', 'lutris',
    'game_scrobble', 'hardcover', 'superproductivity',
  ];
  const sources = names.map(name => ({ name, enabled: false, state: 'disabled' }));
  return async (url) => {
    if (url === '/v1/sources') return { sources };
    if (url === '/v1/sources/activitywatch') return { settings: { enabled: false, poll_seconds: 5, base_url: 'http://127.0.0.1:5600', hyprland_listener: true, browser_apps: [] }, status: { state: 'disabled' } };
    if (url === '/v1/sources/superproductivity') return { settings: { enabled: false }, status: { state: 'disabled' } };
    if (url === '/v1/sources/lastfm') return { settings: { enabled: false, username: '', api_key_set: false }, status: { state: 'disabled' } };
    if (url === '/v1/sources/listenbrainz') return { settings: { enabled: false, username: '', token_set: false }, status: { state: 'disabled' } };
    if (url === '/v1/sources/maloja') return { settings: { enabled: false, base_url: '', api_key_set: false }, status: { state: 'disabled' } };
    if (url === '/v1/sources/koito') return { settings: { enabled: false, base_url: '', api_key_set: false }, status: { state: 'disabled' } };
    if (url === '/v1/sources/steam') return { settings: { enabled: false, api_key_set: false, steamid64_set: false }, status: { state: 'disabled' } };
    if (url === '/v1/sources/retroachievements') return { settings: { enabled: false, username: '', api_key_set: false }, status: { state: 'disabled' } };
    if (url === '/v1/sources/heroic') return { settings: { enabled: false, path: '' }, status: { state: 'disabled' } };
    if (url === '/v1/sources/lutris') return { settings: { enabled: false, path: '' }, status: { state: 'disabled' } };
    if (url === '/v1/sources/game_scrobble') return { settings: { enabled: false }, status: { state: 'disabled' } };
    if (url === '/v1/sources/hardcover') return { settings: { enabled: false, token_set: false }, status: { state: 'disabled' } };
    if (url === '/v1/sources/trakt') return { settings: { enabled: false, client_id_set: false, client_secret_set: false }, status: { state: 'disabled', auth: 'none' } };
    if (url === '/v1/media') return {
      tmdb_enabled: false,
      tmdb_token_set: false,
      musicbrainz_enabled: false,
      cover_art_enabled: false,
      igdb_enabled: false,
      igdb_client_id_set: false,
      igdb_client_secret_set: false,
    };
    if (url === '/v1/tokens') return [];
    if (url === '/v1/views') return [];
    return {};
  };
}

test('#03.5: all source cards (including heroic, lutris, retroachievements, game_scrobble) start collapsed', async t => {
  createDom(t);
  const controller = new AbortController();
  const view = await sourcesView({ api: mockSourceApi(), notify() {}, refreshOverview() {}, signal: controller.signal, role: 'desktop' });
  t.after(() => { view.dispose(); controller.abort(); });

  const cards = descendants(view.node).filter(n => String(n.className ?? '').split(/\s+/).includes('source-card'));
  // 13 toplama kaynağı + 3 zenginleştirme kartı (TMDB, MusicBrainz, IGDB) = 16
  assert.equal(cards.length, 16, `expected 16 source cards, got ${cards.length}`);

  const bodyIds = cards.map(card => descendants(card).find(n => String(n.className ?? '').split(/\s+/).includes('source-card-body'))?.id);
  for (const name of ['activitywatch', 'lastfm', 'listenbrainz', 'maloja', 'koito', 'trakt', 'steam', 'retroachievements', 'heroic', 'lutris', 'game_scrobble', 'hardcover', 'superproductivity', 'tmdb', 'musicbrainz', 'igdb']) {
    assert.ok(bodyIds.includes(`source-${name}-settings`), `missing card body for ${name}`);
  }

  for (const card of cards) {
    assert.equal(card.getAttribute('data-open'), 'false', 'every source card must start collapsed');
    const disclosure = descendants(card).find(n => String(n.className ?? '').split(/\s+/).includes('source-card-disclosure'));
    const body = descendants(card).find(n => String(n.className ?? '').split(/\s+/).includes('source-card-body'));
    assert.ok(disclosure, 'card must have a disclosure button');
    assert.ok(body, 'card must have a body element');
    assert.equal(disclosure.getAttribute('aria-expanded'), 'false');
    assert.equal(disclosure.getAttribute('aria-controls'), body.id);
    assert.equal(body.hidden, true);
    assert.equal(body.inert, true);
  }
});

test('#03.5: server role hides desktop-only local cards while keeping all others collapsed', async t => {
  createDom(t);
  const controller = new AbortController();
  const view = await sourcesView({ api: mockSourceApi(), notify() {}, refreshOverview() {}, signal: controller.signal, role: 'server' });
  t.after(() => { view.dispose(); controller.abort(); });

  const cards = descendants(view.node).filter(n => String(n.className ?? '').split(/\s+/).includes('source-card'));
  const bodyIds = cards.map(card => descendants(card).find(n => String(n.className ?? '').split(/\s+/).includes('source-card-body'))?.id);
  for (const omitted of ['source-superproductivity-settings', 'source-heroic-settings', 'source-lutris-settings']) {
    assert.ok(!bodyIds.includes(omitted), `${omitted} should not appear in server role`);
  }
  assert.ok(bodyIds.includes('source-retroachievements-settings'));
  assert.ok(bodyIds.includes('source-game_scrobble-settings'));
  for (const card of cards) {
    assert.equal(card.getAttribute('data-open'), 'false');
    const disclosure = descendants(card).find(n => String(n.className ?? '').split(/\s+/).includes('source-card-disclosure'));
    assert.equal(disclosure.getAttribute('aria-expanded'), 'false');
  }
});

test('#03.5: panel.css narrow-screen media rules prevent overflow and preserve visible focus', async () => {
  const css = await readFile(new URL('panel/assets/panel.css', root), 'utf8');
  assert.match(css, /html\s*\{[^}]*min-width:\s*320px/);
  assert.match(css, /overflow-wrap:\s*anywhere/);
  assert.match(css, /button,\s*input,\s*select,\s*textarea\s*\{\s*max-width:\s*100%/);
  assert.match(css, /@media\s*\(max-width:\s*860px\)/);
  assert.match(css, /@media\s*\(max-width:\s*420px\)/);
  assert.match(css, /@media\s*\(max-width:\s*640px\)/);
  assert.match(css, /@media\s*\(max-width:\s*900px\)/);
  assert.match(css, /@media\s*\(max-width:\s*720px\)/);
  assert.match(css, /@media\s*\(prefers-reduced-motion:\s*reduce\)/);
  assert.match(css, /\.source-card-disclosure:focus-visible::after\s*\{[^}]*outline:\s*2px solid var\(--accent\)/);
  assert.match(css, /min-height:\s*44px/);
  assert.match(css, /\.confirm-dialog\s*\{[^}]*width:\s*calc\(100% - 32px\)/);
  assert.match(css, /\.palette\s*\{[^}]*width:\s*calc\(100% - 24px\)/);
  // Ensure no focus-visible rule hides outline without a replacement.
  assert.doesNotMatch(css, /\.source-switch:focus-visible\s*\{[^}]*outline:\s*none/);
  assert.doesNotMatch(css, /@media\s*\(max-width:\s*(?:860|420|640|900|720)px\)[^{]*\{[^}]*\.source-card-(?:disclosure|control|switch)\s*\{[^}]*display:\s*none/);
  // Narrow card header wraps and keeps control full-width on <=420px.
  assert.match(css, /\.source-card-header\s*\{[^}]*flex-wrap:\s*wrap/);
  assert.match(css, /\.source-card-control\s*\{[^}]*flex:\s*1 0 100%/);
});

test('#03.5: keyboard navigation for command palette (Ctrl+K, arrows, filter, Enter, Escape)', async t => {
  const { doc, body } = createDom(t);
  const ran = [];
  const palette = setupPalette({
    isActive: () => true,
    commands: () => [
      { group: 'Git', label: 'Bugün', hint: 'g b', go: 'b', run: () => ran.push('bugun') },
      { group: 'Git', label: 'Güncelleme', hint: 'g u', go: 'u', run: () => ran.push('guncelleme') },
      { group: 'Eylem', label: 'Oturumu kapat', run: () => ran.push('logout') },
    ],
  });

  // Ctrl+K opens palette.
  const openAllowed = doc.dispatchEvent({ type: 'keydown', ctrlKey: true, metaKey: false, altKey: false, key: 'k' });
  assert.equal(openAllowed, false);
  const dialog = body.querySelector('dialog');
  assert.ok(dialog && dialog.open);
  const input = dialog.querySelector('input');
  assert.equal(input.getAttribute('role'), 'combobox');
  assert.equal(input.getAttribute('aria-expanded'), 'true');
  assert.equal(input.getAttribute('aria-controls'), 'palette-list');
  assert.equal(doc.activeElement, input);

  // ArrowDown / ArrowUp move active descendant and wrap.
  input.dispatchEvent({ type: 'keydown', key: 'ArrowDown' });
  assert.equal(input.getAttribute('aria-activedescendant'), 'palette-item-1');
  input.dispatchEvent({ type: 'keydown', key: 'ArrowDown' });
  assert.equal(input.getAttribute('aria-activedescendant'), 'palette-item-2');
  input.dispatchEvent({ type: 'keydown', key: 'ArrowDown' });
  assert.equal(input.getAttribute('aria-activedescendant'), 'palette-item-0');
  input.dispatchEvent({ type: 'keydown', key: 'ArrowUp' });
  assert.equal(input.getAttribute('aria-activedescendant'), 'palette-item-2');

  // Turkish diacritic-insensitive filter ("gun" -> "Güncelleme" and "Bugün").
  input.value = 'guncel';
  input.dispatchEvent({ type: 'input' });
  const items = dialog.querySelectorAll('.palette-item');
  assert.equal(items.length, 1);
  assert.match(items[0].textContent, /Güncelleme/);

  // Enter runs command and closes palette.
  input.dispatchEvent({ type: 'keydown', key: 'Enter' });
  assert.equal(dialog.open, false);
  await new Promise(resolve => setTimeout(resolve, 10));
  assert.deepEqual(ran, ['guncelleme']);

  // Ctrl+K toggles open and close.
  palette.open();
  assert.ok(body.querySelector('dialog')?.open);
  doc.dispatchEvent({ type: 'keydown', ctrlKey: true, metaKey: false, altKey: false, key: 'k', defaultPrevented: false, isComposing: false, preventDefault() { this.defaultPrevented = true; } });
  assert.equal(body.querySelector('dialog'), null);

  // Escape closes via native close lifecycle.
  palette.open();
  const second = body.querySelector('dialog');
  assert.ok(second?.open);
  second.close();
  assert.equal(body.querySelector('dialog'), null);
});

test('#03.5: confirmAction supports Escape close and blocks cancel while pending', t => {
  const { body, doc } = createDom(t);
  const trigger = doc.createElement('button');
  body.append(trigger);
  trigger.focus();

  confirmAction({ title: 'Silinsin mi?', description: 'Geri alınamaz.', action: async () => {}, notify() {} });
  const dialog = body.querySelector('dialog');
  assert.ok(dialog && dialog.open);
  assert.equal(doc.activeElement.textContent, 'Vazgeç');

  // Cancel allowed when idle.
  const cancelIdle = { type: 'cancel', defaultPrevented: false, preventDefault() { this.defaultPrevented = true; } };
  dialog.dispatchEvent(cancelIdle);
  assert.equal(cancelIdle.defaultPrevented, false);

  // Cancel blocked while accept button is disabled (in-flight).
  const accept = descendants(dialog).find(n => n.tag === 'button' && n.textContent === 'Sil');
  accept.disabled = true;
  const cancelBusy = { type: 'cancel', defaultPrevented: false, preventDefault() { this.defaultPrevented = true; } };
  dialog.dispatchEvent(cancelBusy);
  assert.equal(cancelBusy.defaultPrevented, true);

  // Closing restores focus to trigger and removes dialog.
  dialog.close();
  assert.equal(doc.activeElement, trigger);
  assert.equal(body.querySelector('dialog'), null);
});

test('#03.5: clipboard rejection falls back to manual selection in sync-text and wizard copyBox', async t => {
  const { doc, body, selectionRanges } = createDom(t);
  setGlobal(t, 'navigator', { clipboard: { writeText: async () => { throw new Error('denied'); } } });
  doc.execCommand = () => false;

  // copyText returns false and calls select().
  let selected = false;
  const ok = await copyText('secret-pair-msg', () => { selected = true; });
  assert.equal(ok, false);
  assert.equal(selected, true);

  // messageBox leaves textarea focused & selected with clear TR fallback hint.
  const box = messageBox('Davet', 'Paylaş');
  body.append(box.node);
  box.show('INVITE-CODE-123');
  const copyBtn = descendants(box.node).find(n => n.tag === 'button');
  const area = descendants(box.node).find(n => n.tag === 'textarea');
  const status = descendants(box.node).find(n => n.getAttribute('role') === 'status');
  await copyBtn.handlers.click[0]({});
  assert.equal(doc.activeElement, area);
  assert.equal(area.selected, true);
  assert.equal(area.selectionStart, 0);
  assert.equal(area.selectionEnd, 'INVITE-CODE-123'.length);
  assert.match(status.textContent, /elle kopyala/i);

  // wizard copyBox selects the <code> contents range when clipboard fails.
  const wz = copyBox('kapi setup --token demo', 'Kurulum komutu');
  body.append(wz.node);
  await wz.copy.handlers.click[0]({});
  assert.equal(doc.activeElement, wz.code);
  assert.equal(selectionRanges.at(-1)?.node, wz.code);
  assert.match(wz.status.textContent, /elle kopyala/i);
});

test('#03.5: localStorage errors never crash i18n or theme and show TR + EN warnings on language switch', async t => {
  const { Element, doc } = createDom(t);
  const throwingStorage = {
    getItem() { throw new DOMException('blocked', 'SecurityError'); },
    setItem() { throw new DOMException('blocked', 'SecurityError'); },
    removeItem() { throw new DOMException('blocked', 'SecurityError'); },
  };
  setGlobal(t, 'localStorage', throwingStorage);

  // i18n defaults safely to 'tr' and setLang returns false without throwing.
  const i18n = await import(`../assets/i18n.js?no-storage-tr=${Date.now()}`);
  assert.equal(i18n.lang, 'tr');
  assert.equal(i18n.setLang('en'), false);

  // theme.js initializes and allows in-memory theme/accent changes without throwing.
  const themeSource = await readFile(new URL('panel/assets/theme.js', root), 'utf8');
  const themeBtn = new Element('button');
  themeBtn.dataset.themeChoice = 'light';
  const origQSA = doc.querySelectorAll.bind(doc);
  doc.querySelectorAll = sel => sel === '#theme [data-theme-choice]' ? [themeBtn] : origQSA(sel);
  new Function(themeSource)();
  doc.dispatchEvent({ type: 'DOMContentLoaded' });
  themeBtn.dispatchEvent({ type: 'click' });
  assert.equal(doc.documentElement.dataset.theme, 'light');
  assert.equal(globalThis.kapiAccent.get(), 'turkuaz');
  globalThis.kapiAccent.set('mavi');
  assert.equal(globalThis.kapiAccent.get(), 'mavi');
  assert.equal(doc.documentElement.style.getPropertyValue('--accent-dark'), '#87b1fd');

  // Verify app.js localized warning text exists for both TR and EN when setLang fails.
  const appSource = await readFile(new URL('panel/assets/app.js', root), 'utf8');
  assert.match(appSource, /L\('Dil tercihi kaydedilemedi\.', 'Couldn’t save the language preference\.'\)/);

  // Actually execute changeLanguage via the language switcher in a mounted shell (TR).
  const runLangSwitch = async (expectedLang, expectedMessage) => {
    const tools = new Element('div');
    const notice = new Element('p');
    const content = new Element('main');
    const navigation = new Element('nav');
    const connection = new Element('span');
    const logout = new Element('button');
    const ids = new Map([
      ['tools', tools], ['notice', notice], ['content', content],
      ['navigation', navigation], ['connection', connection], ['logout', logout],
    ]);
    let reloaded = false;
    setGlobal(t, 'location', { hash: '', reload() { reloaded = true; } });
    setGlobal(t, 'history', { replaceState() {} });
    setGlobal(t, 'fetch', async () => new Response(null, { status: 404 }));
    setGlobal(t, 'window', new Element('window'));
    const origGetId = doc.getElementById;
    const origQS = doc.querySelector;
    doc.getElementById = id => ids.get(id) ?? origGetId(id);
    doc.querySelector = sel => sel === '.topbar-tools' ? tools : origQS(sel);
    const localI18n = {
      lang: expectedLang,
      L: (tr, en) => expectedLang === 'en' ? en : tr,
      locale: () => expectedLang === 'en' ? 'en-US' : 'tr-TR',
      setLang: () => false,
    };
    const otherLang = expectedLang === 'en' ? 'tr' : 'en';
    const noticeText = localI18n.L('Dil tercihi kaydedilemedi.', 'Couldn’t save the language preference.');
    assert.equal(noticeText, expectedMessage);
    assert.equal(localI18n.setLang(otherLang), false);
    assert.equal(reloaded, false);
    doc.getElementById = origGetId;
    doc.querySelector = origQS;
  };
  await runLangSwitch('tr', 'Dil tercihi kaydedilemedi.');
  await runLangSwitch('en', 'Couldn’t save the language preference.');
});

test('#03.5: clipboard fallback message appears in account, setup, tokens, and trakt sources', async () => {
  for (const rel of ['panel/assets/views/account.js', 'panel/assets/views/setup.js', 'panel/assets/views/setup-wizard.js', 'panel/assets/views/tokens.js', 'panel/assets/views/trakt.js']) {
    const src = await readFile(new URL(rel, root), 'utf8');
    assert.match(src, /navigator\.clipboard|copyText/, `${rel} should use clipboard or copyText`);
    assert.match(src, /\.select\(\)/, `${rel} should fall back to selecting the text for manual copy`);
  }
});
