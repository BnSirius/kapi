import assert from 'node:assert/strict';
import test from 'node:test';
import { timezoneCard, exportCard, exportUrl, exportError, timezoneError, EXPORT_KINDS } from '../assets/views/data-settings.js';
import { ApiError, download } from '../assets/api.js';
import { dataView } from '../assets/views/data.js';

const walk = node => [node, ...node.children.flatMap(walk)];
const byId = (node, id) => walk(node).find(item => item.id === id);
const byLabel = (node, label) => walk(node).find(item => item.tag === 'button' && item.textContent === label);
const tick = async () => { for (let i = 0; i < 12; i++) await Promise.resolve(); };

function setGlobal(t, name, value) {
  const old = Object.getOwnPropertyDescriptor(globalThis, name);
  Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
  t.after(() => { if (old) Object.defineProperty(globalThis, name, old); else delete globalThis[name]; });
}

function dom(t) {
  const clicked = [];
  class Element {
    constructor(tag) { this.tag = tag; this.children = []; this.attrs = {}; this.handlers = {}; this.value = ''; this.disabled = false; this.isConnected = true; }
    setAttribute(name, value) { this.attrs[name] = value; if (['id', 'value'].includes(name)) this[name] = value; }
    addEventListener(name, fn) { this.handlers[name] = fn; }
    append(...nodes) { this.children.push(...nodes); }
    replaceChildren(...nodes) { this.children = []; this.append(...nodes); }
    remove() { this.removed = true; }
    click() { clicked.push(this); }
    set textContent(value) { this.children = []; this.content = String(value); }
    get textContent() { return this.content ?? this.children.map(child => child.textContent).join(''); }
    set innerHTML(_) { throw new Error('unsafe DOM'); }
  }
  setGlobal(t, 'Node', Element);
  setGlobal(t, 'document', { createElement: tag => new Element(tag), createTextNode: value => Object.assign(new Element('#text'), { textContent: value }), body: new Element('body') });
  setGlobal(t, 'URL', Object.assign(function URLStub() {}, { createObjectURL: () => 'blob:yapay', revokeObjectURL() {} }));
  setGlobal(t, 'setTimeout', () => 0);
  return clicked;
}

function ctxFor(handler, extra = {}) {
  const notes = [], calls = [];
  const route = new AbortController();
  return { notes, calls, ctx: { signal: route.signal, notify: (m, bad) => notes.push([m, bad]), refreshOverview: async () => { calls.push('refresh'); }, api: async (path, options = {}) => { calls.push({ path, ...options }); return handler(path, options); }, ...extra } };
}
const submitForm = node => walk(node).find(x => x.tag === 'form').handlers.submit({ preventDefault() {} });

test('timezone: reads the saved value, saves via PUT, refreshes the overview', async t => {
  dom(t);
  const f = ctxFor(async (path, o) => o.method === 'PUT' ? { timezone: o.body.timezone } : { timezone: 'UTC' });
  const card = timezoneCard(f.ctx); await tick();
  assert.equal(card.input.value, 'UTC'); assert.match(card.node.textContent, /Kayıtlı saat dilimi: UTC/); assert.match(card.node.textContent, /senkronla/);
  card.input.value = ' Europe/Istanbul '; await submitForm(card.node);
  const put = f.calls.find(c => c.method === 'PUT');
  assert.deepEqual([put.path, put.body], ['/v1/settings', { timezone: 'Europe/Istanbul' }]);
  assert.equal(card.input.value, 'Europe/Istanbul'); assert.ok(f.calls.includes('refresh')); assert.match(f.notes.at(-1)[0], /Europe\/Istanbul/);
});

test('timezone: invalid / unavailable names show Turkish text, never the raw server detail', async t => {
  dom(t);
  let code = 'TIMEZONE_INVALID';
  const f = ctxFor(async (path, o) => { if (o.method === 'PUT') throw Object.assign(new ApiError('Mars/Olympus ham ayrıntı', 400), { code }); return { timezone: 'UTC' }; });
  const card = timezoneCard(f.ctx); await tick();
  card.input.value = 'Mars/Olympus'; await submitForm(card.node);
  const error = walk(card.node).find(x => x.attrs.role === 'alert');
  assert.match(error.textContent, /tanınmıyor/); assert.doesNotMatch(error.textContent, /ham ayrıntı/); assert.equal(error.hidden, false);
  code = 'TIMEZONE_UNAVAILABLE'; await submitForm(card.node); assert.match(error.textContent, /yüklenemiyor/);
  card.input.value = '  '; await submitForm(card.node); assert.match(error.textContent, /tanınmıyor/);
  assert.match(timezoneError(new Error('x')), /x/);
});

test('timezone: browser zone button fills the field; datalist only when Intl lists zones', async t => {
  dom(t);
  const f = ctxFor(async () => ({ timezone: 'UTC' }));
  const card = timezoneCard(f.ctx); await tick();
  const old = Intl.DateTimeFormat;
  setGlobal(t, 'Intl', Object.assign(Object.create(Intl), { DateTimeFormat: () => ({ resolvedOptions: () => ({ timeZone: 'Europe/Berlin' }) }), supportedValuesOf: () => ['Europe/Berlin', 'Europe/Istanbul'] }));
  byLabel(card.node, 'Tarayıcımın saat dilimini kullan').handlers.click();
  assert.equal(card.input.value, 'Europe/Berlin'); assert.equal(f.calls.filter(c => c.method === 'PUT').length, 0, 'filling does not save');
  const withList = timezoneCard(f.ctx);
  assert.equal(withList.input.attrs.list, 'timezone-options'); assert.equal(walk(withList.node).filter(x => x.tag === 'option').length, 3);
  setGlobal(t, 'Intl', Object.assign(Object.create(Intl), { DateTimeFormat: old, supportedValuesOf: undefined }));
  const plain = timezoneCard(f.ctx);
  assert.equal(plain.input.attrs.list, undefined); assert.equal(walk(plain.node).filter(x => x.tag === 'datalist').length, 0);
});

test('timezone: a failed read shows an error but the form stays usable', async t => {
  dom(t);
  const f = ctxFor(async () => { throw Object.assign(new ApiError('x', 500), { code: 'TIMEZONE_UNAVAILABLE' }); });
  const card = timezoneCard(f.ctx); await tick();
  assert.match(card.node.textContent, /okunamadı/); assert.equal(card.save.disabled, false);
});

test('export URL is built from the choices', () => {
  assert.equal(exportUrl({}), '/v1/export');
  assert.equal(exportUrl({ format: 'csv', kind: 'token' }), '/v1/export?format=csv&kind=token');
  assert.equal(exportUrl({ format: 'ndjson', kind: 'event' }), '/v1/export?kind=event');
  assert.equal(exportUrl({ format: 'csv', kind: 'event', start: '2026-01-01', end: '2026-01-31' }), '/v1/export?format=csv&kind=event&start=2026-01-01T00%3A00%3A00Z&end=2026-02-01T00%3A00%3A00Z');
  assert.equal(exportUrl({ kind: 'event', end: '2026-12-31' }), '/v1/export?kind=event&end=2027-01-01T00%3A00%3A00Z');
  assert.equal(exportUrl({ start: '2026-01-01' }), '/v1/export?start=2026-01-01T00%3A00%3A00Z');
  assert.equal(exportUrl({ kind: 'view', start: '2026-01-01' }), '/v1/export?kind=view', 'range is not sent for kinds without one');
  assert.equal(exportUrl({ kind: 'event', start: '2026-02-01', end: '2026-02-01' }).includes('end=2026-02-02'), true, 'single day is allowed');
  for (const bad of [{ format: 'zip' }, { format: 'csv' }, { kind: 'secrets' }]) assert.throws(() => exportUrl(bad), e => ['EXPORT_FORMAT', 'EXPORT_KIND'].includes(e.code));
  for (const bad of [{ start: '2026-02-02', end: '2026-02-01' }, { start: 'dün' }, { start: '2026-02-30', kind: 'event' }]) assert.throws(() => exportUrl(bad), e => e.code === 'EXPORT_RANGE', JSON.stringify(bad));
  const schema = JSON.parse(JSON.stringify(EXPORT_KINDS.map(([k]) => k).sort()));
  assert.deepEqual(schema, ['device', 'event', 'media', 'pause', 'setting', 'snapshot', 'source', 'store_rule', 'sync_device', 'token', 'usage', 'view', 'view_rule']);
});

test('export error texts', () => {
  const code = c => Object.assign(new ApiError('ham', 400), { code: c });
  assert.match(exportError(code('EXPORT_BUSY')), /sürüyor/); assert.match(exportError(code('EXPORT_FORMAT')), /Biçim/);
  assert.match(exportError(code('EXPORT_KIND')), /tür/); assert.match(exportError(code('EXPORT_RANGE')), /Tarih aralığı/);
  assert.match(exportError(new ApiError('ham', 429, 17)), /17 saniye/);
  assert.equal(exportError(new ApiError('Oturum sona erdi.', 401)), 'Oturum sona erdi.');
});

test('export: choices drive the request, file is saved through a hidden link, errors are mapped', async t => {
  const clicked = dom(t);
  const urls = []; let failure = null;
  const response = { headers: { get: () => 'attachment; filename="kapi-export-2026-11-20-event.csv"' }, blob: async () => ({ size: 3 }) };
  const f = ctxFor(async () => ({}), { download: async (url, options) => { urls.push(url); assert.ok(options.signal); if (failure) throw failure; return response; } });
  const card = exportCard(f.ctx);
  assert.deepEqual(walk(card.kind).filter(x => x.tag === 'option').map(x => x.value).slice(0, 2), ['', 'event']);
  assert.equal(card.kind.value, '');
  card.format.value = 'csv'; card.format.handlers.change();
  assert.equal(walk(card.kind).some(x => x.tag === 'option' && x.value === ''), false, 'csv needs a concrete kind');
  assert.equal(card.kind.value, 'event');
  card.start.value = '2026-01-01'; card.end.value = '2026-01-31'; await submitForm(card.node);
  assert.match(urls[0], /^\/v1\/export\?format=csv&kind=event&start=2026-01-01/);
  assert.equal(clicked.length, 1); assert.equal(clicked[0].attrs.download, 'kapi-export-2026-11-20-event.csv'); assert.equal(clicked[0].attrs.href, 'blob:yapay');
  assert.match(card.node.textContent, /indirildi/);
  card.kind.value = 'token'; card.kind.handlers.change(); assert.equal(card.start.disabled, true); assert.match(card.node.textContent, /tarih aralığı yoktur/);
  const error = walk(card.node).find(x => x.attrs.role === 'alert');
  card.kind.value = 'event'; card.kind.handlers.change();
  for (const [err, re] of [[Object.assign(new ApiError('x', 409), { code: 'EXPORT_BUSY' }), /sürüyor/], [new ApiError('x', 429, 9), /9 saniye/], [Object.assign(new ApiError('x', 400), { code: 'EXPORT_RANGE' }), /Tarih aralığı/]]) {
    failure = err; await submitForm(card.node); assert.match(error.textContent, re); assert.equal(error.hidden, false);
  }
  failure = null; card.start.value = '2026-03-01'; card.end.value = '2026-02-01'; const before = urls.length; await submitForm(card.node);
  assert.equal(urls.length, before, 'invalid range never reaches the API'); assert.match(error.textContent, /Tarih aralığı/);
  assert.equal(card.run.disabled, false);
});

test('download(): success returns the response, errors map like api()', async t => {
  const seen = [];
  setGlobal(t, 'fetch', async (url, options) => { seen.push([url, options]); return seen.length === 1 ? { ok: true, status: 200 } : { ok: false, status: 409, headers: { get: () => null }, json: async () => ({ detail: 'x', code: 'EXPORT_BUSY' }) }; });
  assert.equal((await download('/v1/export?kind=event')).ok, true);
  assert.equal(seen[0][1].method, 'GET'); assert.equal(seen[0][1].credentials, 'same-origin'); assert.equal(seen[0][1].cache, 'no-store'); assert.equal(seen[0][1].headers['X-Kapi-CSRF'], undefined);
  await assert.rejects(download('/v1/export'), e => e.code === 'EXPORT_BUSY' && e.status === 409);
});

test('Veri page holds both cards with labelled controls and real buttons', async t => {
  dom(t);
  const f = ctxFor(async () => ({ timezone: 'UTC' }));
  const view = dataView(f.ctx); await tick();
  const all = walk(view.node);
  assert.match(view.node.textContent, /Saat dilimi/); assert.match(view.node.textContent, /Verimi indir/); assert.match(view.node.textContent, /sır|Parolalar/);
  for (const id of ['timezone-name', 'export-format', 'export-kind', 'export-start', 'export-end']) {
    assert.ok(byId(view.node, id), id); assert.ok(all.some(x => x.tag === 'label' && x.attrs.for === id), `label for ${id}`);
  }
  assert.ok(all.filter(x => x.tag === 'button').every(x => x.attrs.type), 'buttons have a type');
  view.dispose();
});
