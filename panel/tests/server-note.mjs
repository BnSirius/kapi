// 6.3 / K4: sunucu rolünde "her yeniden başlatmada kilitli açılır" bilgi kutusu (TR; EN için server-note-en.mjs).
import assert from 'node:assert/strict';
import test from 'node:test';

const EN = process.env.KAPI_TEST_LANG === 'en';
globalThis.localStorage = { getItem: key => (key === 'kapi.lang' ? (EN ? 'en' : 'tr') : null), setItem() {} };
const TEXT = EN
  ? 'The server starts locked after every restart; you must unlock it from the panel with your password. While it is locked, collecting and reading stop.'
  : 'Sunucu her yeniden başladığında kilitli açılır; panelden parolanla açman gerekir. Kilitliyken toplama ve okuma durur.';

class Element {
  constructor(tag) { this.tag = tag; this.children = []; this.attrs = {}; this.handlers = {}; this.value = ''; }
  setAttribute(name, value) { this.attrs[name] = value; }
  addEventListener(name, handler) { this.handlers[name] = handler; }
  append(...children) { this.children.push(...children); }
  get className() { return this.attrs.class ?? ''; }
  set className(value) { this.attrs.class = value; }
  get textContent() { return this.content ?? this.children.map(child => child.textContent).join(''); }
  set textContent(value) { this.children = []; this.content = String(value); }
}
const all = node => [node, ...node.children.flatMap(all)];

function install(t, hostname) {
  const saved = { Node: globalThis.Node, document: globalThis.document, location: Object.getOwnPropertyDescriptor(globalThis, 'location') };
  globalThis.Node = Element;
  globalThis.document = { createElement: tag => new Element(tag), createTextNode: value => Object.assign(new Element('#text'), { content: String(value) }) };
  Object.defineProperty(globalThis, 'location', { configurable: true, writable: true, value: { hostname } });
  t.after(() => {
    globalThis.Node = saved.Node;
    globalThis.document = saved.document;
    if (saved.location) Object.defineProperty(globalThis, 'location', saved.location); else delete globalThis.location;
  });
}

test('serverLockNote prints the fixed text through textContent', async t => {
  install(t, 'kapi.example.org');
  const { serverLockNote } = await import('../assets/views/ui.js');
  const note = serverLockNote();
  assert.equal(note.tag, 'aside');
  assert.equal(note.className, 'info-box');
  assert.equal(note.textContent, TEXT);
  assert.equal(note.children.length, 0, 'plain text, no child elements');
});

test('isRemoteHost treats only loopback names as the desktop', async () => {
  const { isRemoteHost } = await import('../assets/views/ui.js');
  for (const host of ['127.0.0.1', '127.1.2.3', 'localhost', 'panel.localhost', '::1', '[::1]', '', undefined]) assert.equal(isRemoteHost(host), false, String(host));
  for (const host of ['kapi.example.org', '203.0.113.7', '[2001:db8::1]']) assert.equal(isRemoteHost(host), true, host);
});

test('locked login shows the note only on a non-loopback host', async t => {
  const { loginView } = await import('../assets/views/login.js');
  const render = (hostname, locked) => {
    install(t, hostname);
    return loginView({ locked, signal: new AbortController().signal, onSuccess() {} });
  };
  const has = view => all(view.node).some(item => item.className === 'info-box' && item.textContent === TEXT);
  for (const [hostname, locked, expected] of [['kapi.example.org', true, true], ['kapi.example.org', false, false], ['127.0.0.1', true, false], ['localhost', true, false]]) {
    const view = render(hostname, locked);
    assert.equal(has(view), expected, `${hostname} locked=${locked}`);
    view.dispose();
  }
});
