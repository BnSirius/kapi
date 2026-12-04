import assert from 'node:assert/strict';
import test from 'node:test';
import { updateView, updateSummary, updateErrorText, applyText, checkFailureText } from '../assets/views/update.js';
import { ApiError } from '../assets/api.js';

const walk = node => [node, ...node.children.flatMap(walk)];
const tick = async () => { for (let i = 0; i < 12; i++) await Promise.resolve(); };

function setGlobal(t, name, value) {
  const old = Object.getOwnPropertyDescriptor(globalThis, name);
  Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
  t.after(() => { if (old) Object.defineProperty(globalThis, name, old); else delete globalThis[name]; });
}

function dom(t) {
  class Element {
    constructor(tag) { this.tag = tag; this.children = []; this.attrs = {}; this.handlers = {}; this.value = ''; this.disabled = false; this.checked = false; this.isConnected = true; }
    setAttribute(name, value) { this.attrs[name] = value; if (['id', 'value'].includes(name)) this[name] = value; }
    addEventListener(name, fn) { this.handlers[name] = fn; }
    append(...nodes) { this.children.push(...nodes); }
    replaceChildren(...nodes) { this.children = []; this.append(...nodes); }
    set textContent(value) { this.children = []; this.content = String(value); }
    get textContent() { return this.content ?? this.children.map(child => child.textContent).join(''); }
    set innerHTML(_) { throw new Error('unsafe DOM'); }
  }
  setGlobal(t, 'Node', Element);
  setGlobal(t, 'document', { createElement: tag => new Element(tag), createTextNode: value => Object.assign(new Element('#text'), { textContent: value }) });
}

const status = (extra = {}) => ({
  enabled: true, current: '0.1.0', checked_at: 1_800_000_000, latest: '0.2.0', update_available: true, security: false,
  released: '2026-12-01', notes_url: 'https://github.com/example/kapi/releases/tag/v0.2.0', package: 'aur',
  hint: { command: 'yay -Syu kapi-bin', apply_supported: false }, error: null, ...extra,
});

function fixture(handler) {
  const notes = [], calls = [];
  const controller = new AbortController();
  return { notes, calls, ctx: { signal: controller.signal, notify: (m, bad) => notes.push([m, bad]), api: async (path, options = {}) => { calls.push({ path, ...options }); return handler(path, options); } } };
}

test('summary: normal and security releases are worded differently; no update gives null', () => {
  assert.equal(updateSummary(status({ update_available: false })), null);
  assert.match(updateSummary(status()).title, /Yeni sürüm var: v0\.2\.0/);
  const urgent = updateSummary(status({ security: true }));
  assert.equal(urgent.security, true);
  assert.match(urgent.title, /Güvenlik güncellemesi var: v0\.2\.0/);
});

test('apply text follows the package type; the package manager is shown, never run', () => {
  assert.match(applyText(status()), /paket yöneticisiyle.*yay -Syu kapi-bin/);
  assert.match(applyText(status({ package: 'tarball', hint: { command: 'kapi update apply', apply_supported: true } })), /`kapi update apply`/);
  assert.match(applyText(status({ package: 'appimage', hint: { command: null, apply_supported: false } })), /AppImage/);
  assert.match(applyText(status({ package: 'unknown', hint: { command: null, apply_supported: false } })), /bilinmiyor/);
});

test('error codes become fixed Turkish text; unknown codes show nothing', () => {
  for (const code of ['no_key', 'fetch', 'too_large', 'signature', 'manifest', 'expired', 'rollback']) assert.notEqual(updateErrorText(code), '');
  assert.equal(updateErrorText('<script>'), '');
  assert.equal(updateErrorText(null), '');
});

test('view shows version, last check, availability, privacy note and the toggle state', async t => {
  dom(t);
  const f = fixture(async () => status({ security: true }));
  const view = await updateView(f.ctx);
  const text = view.node.textContent;
  assert.match(text, /Güvenlik güncellemesi var: v0\.2\.0/);
  assert.match(text, /Kurulu sürüm.*v0\.1\.0/);
  assert.match(text, /IP adresini ve kapi sürümünü/);
  assert.match(text, /GitHub/);
  assert.deepEqual(f.calls.map(c => [c.path, c.method]), [['/v1/update', undefined]]);
  const box = walk(view.node).find(n => n.attrs.id === 'update-enabled');
  assert.equal(box.checked, true);
  const link = walk(view.node).find(n => n.tag === 'a');
  assert.equal(link.attrs.rel, 'noopener noreferrer');
});

test('a notes link outside the project releases is not rendered', async t => {
  dom(t);
  const view = await updateView(fixture(async () => status({ notes_url: 'javascript:alert(1)' })).ctx);
  assert.equal(walk(view.node).find(n => n.tag === 'a'), undefined);
});

test('toggle: PUT {enabled}, repaints from the answer, notifies', async t => {
  dom(t);
  const f = fixture(async (path, o) => o.method === 'PUT' ? status({ enabled: o.body.enabled, update_available: false, latest: null }) : status());
  const view = await updateView(f.ctx);
  const box = walk(view.node).find(n => n.attrs.id === 'update-enabled');
  box.checked = false; box.handlers.change(); await tick();
  const put = f.calls.find(c => c.method === 'PUT');
  assert.deepEqual([put.path, put.body], ['/v1/update', { enabled: false }]);
  assert.equal(box.checked, false);
  assert.match(f.notes.at(-1)[0], /kapatıldı/);
  assert.match(view.node.textContent, /güncel görünüyor|Henüz yeni sürüm/);
});

test('toggle: a failed save restores the switch and shows the error', async t => {
  dom(t);
  const f = fixture(async (path, o) => { if (o.method === 'PUT') throw new ApiError('Kaydedilemedi', 500); return status(); });
  const view = await updateView(f.ctx);
  const box = walk(view.node).find(n => n.attrs.id === 'update-enabled');
  box.checked = false; box.handlers.change(); await tick();
  assert.equal(box.checked, true);
  const alert = walk(view.node).filter(n => n.attrs.role === 'alert' && n.tag === 'p').at(-1);
  assert.equal(alert.hidden, false); assert.match(alert.textContent, /Kaydedilemedi/);
});

test('a core without the update service gets a plain page; other errors propagate', async t => {
  dom(t);
  const view = await updateView(fixture(async () => { throw new ApiError('yok', 404); }).ctx);
  assert.match(view.node.textContent, /güncelleme denetimi yok/);
  await assert.rejects(updateView(fixture(async () => { throw new ApiError('x', 500); }).ctx));
});

const findButton = (node, label) => walk(node).find(n => n.tag === 'button' && n.textContent === label);

test('"Şimdi denetle": POST /v1/update/check, repaints from the answer, notifies', async t => {
  dom(t);
  const f = fixture(async (path, o) => o.method === 'POST' ? status({ latest: '0.3.0', security: true }) : status({ update_available: false, latest: null }));
  const view = await updateView(f.ctx);
  assert.doesNotMatch(view.node.textContent, /v0\.3\.0/);
  findButton(view.node, 'Şimdi denetle').handlers.click(); await tick();
  const post = f.calls.find(c => c.method === 'POST');
  assert.equal(post.path, '/v1/update/check');
  assert.match(view.node.textContent, /Güvenlik güncellemesi var: v0\.3\.0/);
  assert.match(f.notes.at(-1)[0], /Güvenlik güncellemesi var: v0\.3\.0/);
  assert.equal(findButton(view.node, 'Şimdi denetle').disabled, false);
});

test('"Şimdi denetle": a failed check shows the fixed error text, an up-to-date answer says so', async t => {
  dom(t);
  let answer = status({ update_available: false, latest: null, error: 'signature' });
  const f = fixture(async (path, o) => o.method === 'POST' ? answer : status());
  const view = await updateView(f.ctx);
  findButton(view.node, 'Şimdi denetle').handlers.click(); await tick();
  assert.match(f.notes.at(-1)[0], /imzası doğrulanamadı/);
  assert.equal(f.notes.at(-1)[1], true);
  answer = status({ update_available: false, latest: null, error: null });
  findButton(view.node, 'Şimdi denetle').handlers.click(); await tick();
  assert.match(f.notes.at(-1)[0], /kapi güncel/);
});

test('"Şimdi denetle": disabled and rate-limited answers become plain Turkish', async t => {
  dom(t);
  assert.match(checkFailureText({ code: 'UPDATE_DISABLED', status: 409 }), /Otomatik denetim kapalı/);
  assert.match(checkFailureText({ status: 429, retryAfter: 42 }), /42 saniye/);
  assert.match(checkFailureText({ status: 429, retryAfter: 0 }), /60 saniye/);
  assert.equal(checkFailureText({ status: 500 }), '');
  for (const failure of [Object.assign(new ApiError('x', 409), { code: 'UPDATE_DISABLED' }), new ApiError('x', 429, 30)]) {
    const f = fixture(async (path, o) => { if (o.method === 'POST') throw failure; return status(); });
    const view = await updateView(f.ctx);
    findButton(view.node, 'Şimdi denetle').handlers.click(); await tick();
    const alert = walk(view.node).find(n => n.attrs.role === 'alert' && n.tag === 'p' && !n.hidden);
    assert.ok(alert, 'error shown');
    assert.match(alert.textContent, /kapalı|saniye/);
  }
  // other failures keep the generic message of the API layer
  const g = fixture(async (path, o) => { if (o.method === 'POST') throw new ApiError('Beklenmeyen', 500); return status(); });
  const view = await updateView(g.ctx);
  findButton(view.node, 'Şimdi denetle').handlers.click(); await tick();
  assert.match(walk(view.node).find(n => n.attrs.role === 'alert' && n.tag === 'p' && !n.hidden).textContent, /Beklenmeyen/);
});
