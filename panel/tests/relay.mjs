// Ö4 (K47): VDS'de saklanan veri bölümü (`status.relay`). TR; EN için relay-en.mjs. Yapay veri, sahte sunucu.
import assert from 'node:assert/strict';
import test from 'node:test';

const EN = process.env.KAPI_TEST_LANG === 'en';
globalThis.localStorage = { getItem: key => (key === 'kapi.lang' ? (EN ? 'en' : 'tr') : null), setItem() {} };
await import('../../scripts/panel-harness/mock.js');
const { scopedApi } = await import('../assets/api.js');

class Element {
  constructor(tag) { this.tag = tag; this.children = []; this.attrs = {}; this.handlers = {}; this.value = ''; this.checked = false; this.hidden = false; this.disabled = false; this.isConnected = true; }
  setAttribute(name, value) { this.attrs[name] = value; if (['id', 'value', 'placeholder'].includes(name)) this[name] = value; }
  getAttribute(name) { return this.attrs[name] ?? null; }
  removeAttribute(name) { delete this.attrs[name]; }
  addEventListener(name, handler) { this.handlers[name] = handler; }
  append(...children) { for (const child of children) { child.parent = this; this.children.push(child); } }
  prepend(...children) { this.children.unshift(...children); }
  replaceChildren(...children) { this.children = []; this.append(...children); }
  get textContent() { return this.content ?? this.children.map(child => child.textContent).join(''); }
  set textContent(value) { this.children = []; this.content = value; }
  focus() {} select() {}
}
function setGlobal(t, name, value) {
  const descriptor = Object.getOwnPropertyDescriptor(globalThis, name);
  Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
  t.after(() => { if (descriptor) Object.defineProperty(globalThis, name, descriptor); else delete globalThis[name]; });
}
globalThis.window ??= { addEventListener() {}, removeEventListener() {} };
const descendants = node => [node, ...node.children.flatMap(descendants)];
const textOf = node => node.textContent ?? '';
const tick = async () => { for (let i = 0; i < 25; i++) await new Promise(resolve => setImmediate(resolve)); };

function fixture(t, options) {
  setGlobal(t, 'Node', Element);
  setGlobal(t, 'document', { cookie: 'kapi_csrf=deneme', body: new Element('body'), createElement: tag => new Element(tag), createTextNode: value => Object.assign(new Element('#text'), { content: String(value) }) });
  setGlobal(t, 'navigator', { clipboard: { writeText: async () => {} } });
  const mock = globalThis.__kapiMockFactory(options);
  setGlobal(t, 'fetch', async (path, init = {}) => {
    const url = new URL(path, 'http://kapi.deneme');
    const body = init.body ? JSON.parse(init.body) : undefined;
    const result = await mock.handle(String(init.method ?? 'GET').toUpperCase(), url.pathname + url.search, { body, headers: new Headers(init.headers ?? {}) });
    if (result.status === 204) return new Response(null, { status: 204 });
    return new Response(JSON.stringify(result.body), { status: result.status, headers: { 'Content-Type': 'application/json', ...(result.headers ?? {}) } });
  });
}
async function open(t, options) {
  fixture(t, options);
  const { syncView } = await import('../assets/views/sync.js');
  const route = new AbortController();
  const view = await syncView({ signal: route.signal, api: scopedApi(route.signal), notify() {}, refreshOverview() {}, state: {}, role: options.rol ?? 'server' });
  t.after(() => { view.dispose(); route.abort(); });
  await tick();
  return view;
}
const slot = view => descendants(view.node).find(node => node.attrs['data-slot'] === 'relay');

test('relay yok: bölüm çizilmez', async t => {
  const view = await open(t, { senaryo: 'sunucu', relay: 'yok' });
  assert.ok(slot(view));
  assert.equal(slot(view).children.length, 0);
});

test('masaüstü rolünde relay gelse de bölüm çizilmez', async t => {
  const view = await open(t, { senaryo: 'owner', rol: 'desktop' });
  assert.ok(!slot(view));
  assert.ok(!descendants(view.node).some(node => node.className?.includes('relay-card')));
});

test('relay normal: saklanan veri satırı, disk çubuğu, uyarı yok', async t => {
  const view = await open(t, { senaryo: 'sunucu', relay: 'normal' });
  const text = textOf(slot(view));
  assert.match(text, EN ? /Data stored from other devices: 1\.2 GB \(3,400 packets\)/ : /Diğer cihazlardan saklanan veri: 1,2 GB \(3\.400 paket\)/);
  const meter = descendants(slot(view)).find(node => node.tag === 'meter');
  assert.ok(meter);
  assert.equal(Number(meter.attrs.max), 40 * 1073741824);
  assert.equal(Number(meter.attrs.value), 10 * 1073741824);
  assert.equal(descendants(slot(view)).find(node => node.className === 'relay-disk').attrs['data-full'], 'false');
  assert.ok(!descendants(slot(view)).some(node => node.className?.includes('relay-warning')));
});

test('relay near_full: uyarı şeridi ve uyarı renkli çubuk; veri silinmez ifadesi', async t => {
  const view = await open(t, { senaryo: 'sunucu', relay: 'dolu' });
  const warning = descendants(slot(view)).find(node => node.className?.includes('relay-warning'));
  assert.ok(warning);
  assert.equal(warning.attrs.role, 'alert');
  assert.match(textOf(warning), EN ? /almost full; data is not deleted automatically/ : /dolmak üzere; veri kendiliğinden silinmez/);
  assert.equal(descendants(slot(view)).find(node => node.className === 'relay-disk').attrs['data-full'], 'true');
});

test('disk bilgisi null ise çubuk yok ama saklanan veri görünür', async t => {
  const { relayCard } = await import('../assets/views/sync.js');
  fixture(t, { senaryo: 'sunucu' });
  const card = relayCard({ packets: 5, bytes: 2048, disk_free_bytes: null, disk_total_bytes: null, near_full: false });
  assert.ok(!descendants(card).some(node => node.tag === 'meter'));
  assert.match(textOf(card), EN ? /2 KB \(5 packets\)/ : /2 KB \(5 paket\)/);
  assert.equal(relayCard(undefined), null);
});

test('kaynak: relay bölümünde inline stil yok', async () => {
  const { readFile } = await import('node:fs/promises');
  const source = await readFile(new URL('../assets/views/sync.js', import.meta.url), 'utf8');
  const part = source.slice(source.indexOf('export function relayCard'), source.indexOf('export const QUEUE_LIMIT'));
  assert.doesNotMatch(part, /\.style|style:|innerHTML/);
});
