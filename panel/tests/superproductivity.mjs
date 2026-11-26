import assert from 'node:assert/strict';
import test from 'node:test';
import { superproductivityCard } from '../assets/views/superproductivity.js';
import { viewList } from '../assets/views/view-policy.js';

const walk = node => [node, ...node.children.flatMap(walk)];
const byId = (node, id) => walk(node).find(item => item.id === id);
const click = (node, label) => walk(node).find(item => item.tag === 'button' && item.textContent === label).handlers.click();
const tick = async () => { for (let i = 0; i < 8; i++) await Promise.resolve(); };
const deferred = () => { let resolve; const promise = new Promise(r => { resolve = r; }); return { promise, resolve }; };
const fixture = () => ({ settings: { enabled: false, base_url: 'fixture', poll_seconds: 60, timezone: 'UTC', day_start_hour: 0, token_set: true, future: 'preserve' }, status: { state: 'paused' } });
async function setup(t, handler) {
  class Element {
    constructor(tag) { this.tag = tag; this.children = []; this.attrs = {}; this.handlers = {}; this.value = ''; this.isConnected = true; }
    setAttribute(name, value) { this.attrs[name] = value; if (['id', 'value'].includes(name)) this[name] = value; }
    addEventListener(name, fn) { this.handlers[name] = fn; }
    append(...nodes) { this.children.push(...nodes); }
    remove() { this.removed = true; }
    showModal() { this.open = true; }
    close() { this.open = false; this.handlers.close?.(); }
    set textContent(value) { this.children = []; this.content = String(value); }
    get textContent() { return this.content ?? this.children.map(child => child.textContent).join(''); }
    set innerHTML(_) { throw new Error('unsafe DOM'); }
  }
  const doc = { createElement: tag => new Element(tag), createTextNode: value => Object.assign(new Element('#text'), { textContent: value }), body: new Element('body') };
  for (const [name, value] of Object.entries({ Node: Element, document: doc })) {
    const old = Object.getOwnPropertyDescriptor(globalThis, name); Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
    t.after(() => { if (old) Object.defineProperty(globalThis, name, old); else delete globalThis[name]; });
  }
  const calls = [], route = new AbortController();
  const ctx = { signal: route.signal, refreshOverview() {}, notify() {}, api: (path, options = {}) => { calls.push({ path, options, snapshot: options.body && { ...options.body } }); return handler ? handler(path, options) : Promise.resolve(fixture()); } };
  const view = await superproductivityCard(ctx);
  return { view, calls, route, doc, submit: () => walk(view.node).find(x => x.tag === 'form').handlers.submit({ preventDefault() {} }) };
}

test('candidate test and save preserve unknown settings and clear token', async t => {
  const f = await setup(t, async (path, options) => path.endsWith('/test') ? { ok: true } : fixture());
  assert.equal(f.calls.length, 1); const token = byId(f.view.node, 'sp-token'); assert.equal(token.attrs.type, 'password'); assert.match(token.placeholder, /kayıtlı/);
  token.value = 'fixture-secret'; byId(f.view.node, 'sp-base').value = 'candidate'; click(f.view.node, 'Bağlantıyı dene'); await tick();
  assert.deepEqual(f.calls.at(-1).snapshot, { base_url: 'candidate', token: 'fixture-secret' }); assert.equal(token.value, ''); assert.equal(f.calls.at(-1).options.body.token, undefined);
  token.value = 'new-secret'; f.submit(); await tick(); assert.equal(f.calls.at(-1).snapshot.future, 'preserve'); assert.equal(f.calls.at(-1).snapshot.day_start_hour, 0); assert.equal(f.calls.at(-1).snapshot.token, 'new-secret'); assert.equal(token.value, '');
  assert.doesNotMatch(f.view.node.textContent, /fixture-secret|new-secret/); f.view.dispose();
});

test('errors are generic and abort clears both field and pending body, stale result ignored', async t => {
  const pending = deferred(); const f = await setup(t, (path, options) => options.method ? pending.promise : Promise.resolve(fixture()));
  const token = byId(f.view.node, 'sp-token'); token.value = 'private'; click(f.view.node, 'Bağlantıyı dene'); f.route.abort();
  assert.equal(token.value, ''); assert.equal(f.calls.at(-1).options.body.token, undefined); const before = f.view.node.textContent;
  pending.resolve({ ok: true }); await tick(); assert.equal(f.view.node.textContent, before);
  const g = await setup(t, async (path, options) => { if (options.method) throw new Error('private remote details'); return fixture(); });
  byId(g.view.node, 'sp-token').value = 'another'; click(g.view.node, 'Bağlantıyı dene'); await tick(); assert.equal(byId(g.view.node, 'sp-token').value, ''); assert.doesNotMatch(g.view.node.textContent, /private remote details/);
});

test('purge requires confirmation and keeps token; dispose closes dialog', async t => {
  const f = await setup(t); click(f.view.node, 'kapi’deki Super Productivity verisini sil');
  const dialog = f.doc.body.children.at(-1); assert.match(dialog.textContent, /token korunur/); assert.equal(f.calls.length, 1);
  click(dialog, 'Veriyi sil'); await tick(); assert.equal(f.calls.at(-1).options.method, 'DELETE');
  click(f.view.node, 'kapi’deki Super Productivity verisini sil'); const next = f.doc.body.children.at(-1); f.view.dispose(); assert.equal(next.open, false);
});

test('malformed settings and work permission validation fail closed', async t => {
  await assert.rejects(setup(t, async () => ({ settings: null })), /ayarları okunamadı/);
  const policy = { id: 'x', name: 'x', enabled: true, builtin: false, event_types: ['work'], now_slots: [], usage_kinds: [], rules: [] };
  assert.equal(viewList([policy])[0].event_types[0], 'work'); assert.throws(() => viewList([{ ...policy, event_types: ['unknown'] }]));
});
