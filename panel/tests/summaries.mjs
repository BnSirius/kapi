import assert from 'node:assert/strict';
import test from 'node:test';
import { summariesView } from '../assets/views/summaries.js';
import { scopedApi } from '../assets/api.js';

const walk = node => [node, ...node.children.flatMap(walk)];
const byId = (node, id) => walk(node).find(item => item.id === id);
const click = (node, label) => walk(node).find(item => item.tag === 'button' && item.textContent === label).handlers.click();
const tick = async () => { for (let i = 0; i < 5; i++) await Promise.resolve(); };
const deferred = () => { let resolve, reject; const promise = new Promise((a, b) => { resolve = a; reject = b; }); return { promise, resolve, reject }; };
const keys = ['listen', 'watch', 'read', 'game', 'achievement', 'rating', 'work'];
function fixtureData(count = 2) {
  const totals = Object.fromEntries(keys.map(key => [key, { count, duration_s: null, duration_known_count: 0, estimated_count: key === 'game' ? 1 : 0 }]));
  return { totals, comparison: { totals: Object.fromEntries(keys.map(key => [key, { count: 0 }])), usage: { app: 0, domain: 0 } }, usage: { app: 3600, domain: 60 }, rankings: { tracks: [{ name: '<img src=x onerror=alert(1)>', count: 2, seconds: null, estimated_count: 0 }], tasks: [{ name: 'Yapay görev', count: 1, seconds: 3600 }], projects: [{ name: 'Yapay proje', count: 1, seconds: 0 }] }, series: [{ date: '2024-02-29', counts: Object.fromEntries(keys.map(key => [key, count])), seconds: { work: 0 } }] };
}
function setup(t, handler = async () => fixtureData()) {
  class Element {
    constructor(tag) { this.tag = tag; this.children = []; this.attrs = {}; this.handlers = {}; this.value = ''; }
    setAttribute(name, value) { this.attrs[name] = value; if (['id', 'value'].includes(name)) this[name] = value; }
    removeAttribute(name) { delete this.attrs[name]; }
    addEventListener(name, callback) { this.handlers[name] = callback; }
    append(...nodes) { this.children.push(...nodes); if (this.tag === 'select' && !this.value && nodes[0]) this.value = nodes[0].value; }
    replaceChildren(...nodes) { this.children = []; this.content = undefined; this.append(...nodes); }
    set textContent(value) { this.children = []; this.content = String(value); }
    get textContent() { return this.content ?? this.children.map(child => child.textContent).join(''); }
    set innerHTML(_) { throw new Error('unsafe HTML'); }
  }
  for (const [name, value] of Object.entries({ Node: Element, document: { createElement: tag => new Element(tag), createTextNode: value => Object.assign(new Element('#text'), { textContent: value }) } })) {
    const old = Object.getOwnPropertyDescriptor(globalThis, name); Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
    t.after(() => { if (old) Object.defineProperty(globalThis, name, old); else delete globalThis[name]; });
  }
  const calls = [], route = new AbortController();
  const view = summariesView({ signal: route.signal, api: (path, options) => { calls.push({ path, ...options }); return handler(path, options); } });
  return { view, calls, route, submit: () => walk(view.node).find(item => item.tag === 'form').handlers.submit({ preventDefault() {} }) };
}

test('valid data, null durations, malicious text, zero baseline and accessible series', async t => {
  const f = setup(t); await tick(); const text = f.view.node.textContent;
  assert.match(text, /<img src=x onerror=alert\(1\)>/); assert.match(text, /Bilinmiyor/); assert.match(text, /Önceki: 0/); assert.doesNotMatch(text, /%/);
  assert.match(text, /Yapay görev/); assert.match(text, /Yapay proje/); assert.match(text, /Çalışma kaydı/); assert.match(text, /2 görev-gün/); assert.match(text, /kaynak takvimine/); assert.match(text, /2024-02-29/); assert.match(text, /tahminî/); assert.equal(walk(f.view.node).filter(x => x.tag === 'meter').length, 1);
  byId(f.view.node, 'summary-kind').value = 'work'; byId(f.view.node, 'summary-kind').handlers.change(); assert.match(walk(f.view.node).find(x => x.tag === 'ol' && x.attrs['aria-label']?.includes('dağılımı')).attrs['aria-label'], /kaynak takvimi/); byId(f.view.node, 'summary-kind').value = 'watch'; byId(f.view.node, 'summary-kind').handlers.change(); assert.match(f.view.node.textContent, /2024-02-29/);
});

test('month, year, leap date and period navigation', async t => {
  const f = setup(t); await tick();
  byId(f.view.node, 'summary-year').value = '2024'; byId(f.view.node, 'summary-month').value = '2'; f.submit(); await tick();
  assert.match(f.calls.at(-1).path, /year=2024.*month=2/); assert.match(f.view.node.textContent, /2024-02-29/);
  click(f.view.node, 'Önceki dönem'); assert.match(f.calls.at(-1).path, /month=1/);
  click(f.view.node, 'Sonraki dönem'); assert.match(f.calls.at(-1).path, /month=2/);
  byId(f.view.node, 'summary-mode').value = 'year'; byId(f.view.node, 'summary-mode').handlers.change(); assert.equal(byId(f.view.node, 'summary-month').disabled, true); f.submit(); await tick();
  assert.doesNotMatch(f.calls.at(-1).path, /month=/); click(f.view.node, 'Sonraki dönem'); assert.match(f.calls.at(-1).path, /year=2025/);
  const count = f.calls.length; byId(f.view.node, 'summary-year').value = '9999'; f.submit(); assert.equal(f.calls.length, count); assert.match(f.view.node.textContent, /1970/);
});

test('empty data and error retry', async t => {
  let fail = true; const f = setup(t, async () => { if (fail) throw new Error('private'); return { totals: {}, usage: {}, comparison: {}, rankings: {}, series: [] }; });
  await tick(); assert.match(f.view.node.textContent, /yüklenemedi/); assert.doesNotMatch(f.view.node.textContent, /private/);
  fail = false; click(f.view.node, 'Yenile'); await tick(); assert.match(f.view.node.textContent, /Bu dönemde kayıt yok/); assert.match(f.view.node.textContent, /dağılım yok/);
});

test('stale response, abort, dispose and live invalidation without recomputation', async t => {
  const pending = []; const f = setup(t, () => { const d = deferred(); pending.push(d); return d.promise; });
  assert.match(f.view.node.textContent, /yükleniyor/); click(f.view.node, 'Yenile'); assert.equal(f.calls[0].signal.aborted, true);
  pending[1].resolve(fixtureData(7)); await tick(); pending[0].resolve(fixtureData(99)); await tick(); assert.match(f.view.node.textContent, /7 olay/); assert.doesNotMatch(f.view.node.textContent, /99 olay/);
  f.view.onLive('event'); f.view.onLive('usage'); f.view.onLive('reconnect'); assert.equal(f.calls.length, 2);
  assert.doesNotMatch(f.view.node.textContent, /7 olay/); assert.match(f.view.node.textContent, /Veriler değişti/);
  click(f.view.node, 'Yenile'); assert.equal(f.calls.length, 3);
  f.route.abort(); assert.equal(f.calls[2].signal.aborted, true); const before = f.view.node.textContent; pending[2].resolve(fixtureData(42)); await tick(); assert.equal(f.view.node.textContent, before);
  f.view.dispose(); f.view.onLive('event'); assert.equal(f.calls.length, 3);
});

test('pending jobs are polled to completion and cancelled on navigation', async t => {
  const id = '12345678-1234-1234-1234-123456789abc';
  const f = setup(t, async path => path.includes('/jobs/') ? fixtureData(9) : { status: 'pending', job_id: id });
  await tick(); assert.match(f.view.node.textContent, /hesaplanıyor/);
  await new Promise(resolve => setTimeout(resolve, 80)); await tick();
  assert.match(f.calls[1].path, new RegExp(`/jobs/${id}`)); assert.match(f.view.node.textContent, /9 olay/);
  click(f.view.node, 'Yenile'); await tick(); f.view.dispose(); await tick();
  assert.equal(f.calls.at(-1).method, 'DELETE');
});

test('live changes cancel a pending job once without restarting it', async t => {
  const id = '12345678-1234-1234-1234-123456789abc';
  const f = setup(t, async () => ({ status: 'pending', job_id: id })); await tick();
  f.view.onLive('productivity'); f.view.onLive('event'); await tick();
  assert.equal(f.calls.length, 2); assert.equal(f.calls[1].method, 'DELETE');
  assert.match(f.view.node.textContent, /Veriler değişti/);
  await new Promise(resolve => setTimeout(resolve, 70)); assert.equal(f.calls.length, 2);
});

test('invalid job paths and stale or busy errors never expose details', async t => {
  const f = setup(t, async () => ({ status: 'pending', job_id: '../../private' })); await tick();
  assert.equal(f.calls.length, 1); assert.match(f.view.node.textContent, /yüklenemedi/);
  f.view.dispose();
  for (const status of [409, 429]) {
    const other = setup(t, async () => { throw Object.assign(new Error('private'), { status }); });
    if (status === 429) await new Promise(resolve => setTimeout(resolve, 180));
    await tick(); assert.doesNotMatch(other.view.node.textContent, /private/);
    assert.match(other.view.node.textContent, status === 409 ? /gizlilik ayarı değişti/ : /meşgul/);
    other.view.dispose();
  }
});

test('replacement waits for cancellation and retries the transient busy slot', async t => {
  const id = '12345678-1234-1234-1234-123456789abc', gate = deferred();
  let deletes = 0, reads = 0;
  const f = setup(t, async (path, options) => {
    if (options?.method === 'DELETE') {
      if (++deletes === 1) throw Object.assign(new Error('busy'), { status: 429 });
      return gate.promise;
    }
    return ++reads === 1 ? { status: 'pending', job_id: id } : fixtureData(6);
  });
  await tick(); click(f.view.node, 'Yenile'); await tick();
  assert.equal(reads, 1);
  await new Promise(resolve => setTimeout(resolve, 70)); await tick();
  assert.equal(deletes, 2); assert.equal(reads, 1);
  gate.resolve(null); await tick(); await tick();
  assert.equal(reads, 2); assert.match(f.view.node.textContent, /6 olay/);
  f.view.dispose();
});

test('real API adapter preserves both request cancellation and route cancellation', async t => {
  const original = globalThis.fetch;
  const signals = [];
  globalThis.fetch = (path, options) => {
    signals.push(options.signal);
    return new Promise((resolve, reject) => options.signal.addEventListener('abort', () => reject(new DOMException('Cancelled', 'AbortError')), { once: true }));
  };
  t.after(() => { globalThis.fetch = original; });
  const route = new AbortController(), request = new AbortController();
  const api = scopedApi(route.signal);
  const first = api('/v1/summary?year=2024', { signal: request.signal });
  const firstRejected = assert.rejects(first, { name: 'AbortError' });
  request.abort(); await firstRejected; assert.equal(signals[0].aborted, true);
  const second = api('/v1/summary?year=2025', { signal: new AbortController().signal });
  const secondRejected = assert.rejects(second, { name: 'AbortError' });
  route.abort(); await secondRejected; assert.equal(signals[1].aborted, true);
  await assert.rejects(api('/v1/summary?year=2026', { signal: new AbortController().signal }), { name: 'AbortError' });
  assert.equal(signals.length, 2);
});

test('query budget failure offers a narrower period without exposing server details', async t => {
  const error = Object.assign(new Error('synthetic-private-detail'), { status: 422 });
  const f = setup(t, async () => { throw error; }); await tick();
  assert.match(f.view.node.textContent, /bir ay seçerek/);
  assert.doesNotMatch(f.view.node.textContent, /synthetic-private-detail/);
});

test('period mode applies immediately and navigation validates pending inputs', async t => {
  const f = setup(t); await tick();
  byId(f.view.node, 'summary-year').value = '2024';
  byId(f.view.node, 'summary-mode').value = 'year'; byId(f.view.node, 'summary-mode').handlers.change();
  assert.match(f.calls.at(-1).path, /year=2024/); assert.doesNotMatch(f.calls.at(-1).path, /month=/);
  click(f.view.node, 'Önceki dönem'); assert.match(f.calls.at(-1).path, /year=2023/); assert.doesNotMatch(f.calls.at(-1).path, /month=/);
  const count = f.calls.length;
  byId(f.view.node, 'summary-year').value = 'bad'; click(f.view.node, 'Sonraki dönem'); assert.equal(f.calls.length, count);
});
