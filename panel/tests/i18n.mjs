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
