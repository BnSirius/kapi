// Sahte fetch ile çekirdek davranış testi. Çalıştır: `node --test examples/site-karti/`
// (yalnız yapay veri; gerçek servis yok). Ajanlar için izole çalıştırıcı (`examples/` salt okunur):
// `/usr/bin/python3 -I -S scripts/agent-safe-run.py node --test examples/site-karti/`
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';

const require = createRequire(import.meta.url);
const { createKart, normalizeBase } = require('./kart.js');
const source = readFileSync(new URL('./kart.js', import.meta.url), 'utf8');

const BASE = 'https://kapi.example.test';
const NOW = { listening: { title: 'Bakır Rüzgâr', artist: 'Örnek Grup', album: 'Örnek Albüm', since: '2026-11-24T10:00:00Z' }, watching: null, app: null, game: null, updated_at: '2026-11-24T10:00:00Z' };
const ITEM = (id, title, artist = 'Örnek Grup') => ({ id, type: 'listen', title, subtitle: artist, started_at: '2026-11-24T09:00:00Z', meta: { artist, album: 'Örnek Albüm' } });

function reply(status, body, headers = {}) {
  return {
    status,
    ok: status >= 200 && status < 300,
    headers: { get: name => headers[name] ?? headers[name.toLowerCase()] ?? null },
    json: async () => body,
    blob: async () => body,
  };
}

function harness(routes, extra = {}) {
  const calls = [];
  const timers = [];
  const rendered = [];
  const covers = [];
  const revoked = [];
  const state = { hidden: false };
  const kart = createKart({
    base: BASE,
    pollMs: 45000,
    random: () => 0.5, // jitter çarpanı 1.0
    fetch: async (url, init) => {
      calls.push({ url, init });
      const path = url.slice(BASE.length);
      const route = routes[path] ?? routes[path.split('?')[0]];
      if (!route) throw new Error(`beklenmeyen istek ${url}`);
      return typeof route === 'function' ? route() : route;
    },
    setTimeout: (fn, ms) => {
      const timer = { ms, live: true };
      timer.fn = () => { timer.live = false; return fn(); };
      timers.push(timer);
      return timers.length - 1;
    },
    clearTimeout: id => { if (timers[id]) timers[id].live = false; },
    isHidden: () => state.hidden,
    objectUrl: { create: blob => `blob:${blob.size}`, revoke: href => revoked.push(href) },
    view: { render: model => rendered.push(model), setCover: (id, href) => covers.push([id, href]) },
    ...extra,
  });
  return { kart, calls, timers, rendered, covers, revoked, state, last: () => rendered.at(-1), live: () => timers.filter(t => t.live) };
}

const settle = () => new Promise(resolve => setImmediate(resolve));
const jpeg = size => ({ type: 'image/jpeg', size });

test('normal tur: iki ucu kimliksiz okur, 45 sn sonrasına kurar', async () => {
  const h = harness({
    '/public/now': reply(200, NOW),
    '/public/timeline': reply(200, { items: [ITEM('e1', 'Bakır Rüzgâr'), ITEM('e2', 'Başka Parça')], next_cursor: null }),
    '/public/media/events/e1/image': reply(200, jpeg(10)),
    '/public/media/events/e2/image': reply(404, null),
  });
  h.kart.start();
  await settle();
  const urls = h.calls.map(c => c.url);
  assert.deepEqual(urls.slice(0, 2), [`${BASE}/public/now`, `${BASE}/public/timeline?type=listen&limit=5`]);
  for (const { init } of h.calls) {
    assert.equal(init.credentials, 'omit');
    assert.equal(init.mode, 'cors');
    assert.equal(init.method, 'GET');
    assert.deepEqual(Object.keys(init.headers), ['Accept']); // ön kontrol (preflight) gerektirmez
  }
  assert.equal(h.last().status, 'ok');
  assert.equal(h.last().now.title, 'Bakır Rüzgâr');
  assert.equal(h.last().nowCoverId, 'e1'); // şu an çalan, timeline'daki aynı parça
  assert.deepEqual(h.last().items.map(i => i.title), ['Bakır Rüzgâr', 'Başka Parça']);
  assert.deepEqual(h.covers, [['e1', 'blob:10']]);
  assert.ok(urls.includes(`${BASE}/public/media/events/e2/image`));
  assert.deepEqual(h.live().map(t => t.ms), [45000]);
});

test('404: "public kapalı", liste boşalır, seyrek yoklar', async () => {
  const h = harness({ '/public/now': reply(404, {}), '/public/timeline': reply(404, {}) });
  h.kart.start();
  await settle();
  assert.equal(h.last().status, 'closed');
  assert.deepEqual(h.last().items, []);
  assert.equal(h.last().now, null);
  assert.deepEqual(h.live().map(t => t.ms), [300000]);
});

test('429: Retry-After ve üstel geri çekilme; başarıda sıfırlanır; eski veri korunur', async () => {
  let limited = false;
  let retry = '120';
  const h = harness({
    '/public/now': () => reply(200, NOW),
    '/public/timeline': () => (limited ? reply(429, {}, { 'Retry-After': retry }) : reply(200, { items: [ITEM('e1', 'Bakır Rüzgâr')] })),
    '/public/media/events/e1/image': reply(404, null),
  });
  h.kart.start();
  await settle();
  assert.equal(h.last().status, 'ok');
  limited = true;
  await h.live()[0].fn();
  assert.equal(h.last().status, 'limited');
  assert.equal(h.last().items.length, 1, 'son iyi liste durur');
  assert.equal(h.live().at(-1).ms, 120000); // max(Retry-After, 45 sn)
  retry = '1';
  await h.live()[0].fn();
  assert.equal(h.live().at(-1).ms, 90000); // 45 sn * 2
  await h.live()[0].fn();
  assert.equal(h.live().at(-1).ms, 180000);
  await h.live()[0].fn();
  await h.live()[0].fn();
  assert.equal(h.live().at(-1).ms, 300000, 'üst sınır');
  limited = false;
  await h.live()[0].fn();
  assert.equal(h.last().status, 'ok');
  assert.equal(h.live().at(-1).ms, 45000, 'başarı geri çekilmeyi sıfırlar');
});

test('ağ hatası ve 5xx: geri çekilir, çökmez', async () => {
  let mode = 'throw';
  const h = harness({
    '/public/now': () => { if (mode === 'throw') throw new TypeError('ağ'); return reply(500, {}); },
    '/public/timeline': () => reply(200, { items: [] }),
  });
  h.kart.start();
  await settle();
  assert.equal(h.last().status, 'error');
  assert.equal(h.live().at(-1).ms, 45000);
  mode = '500';
  await h.live()[0].fn();
  assert.equal(h.last().status, 'error');
  assert.equal(h.live().at(-1).ms, 90000);
});

test('sekme gizliyken yoklama durur; görünür olunca hemen yenilenir', async () => {
  const h = harness({
    '/public/now': reply(200, NOW),
    '/public/timeline': reply(200, { items: [ITEM('e1', 'Bakır Rüzgâr')] }),
    '/public/media/events/e1/image': reply(404, null),
  });
  h.kart.start();
  await settle();
  assert.equal(h.live().length, 1);
  const before = h.calls.length;
  h.state.hidden = true;
  h.kart.onVisibilityChange();
  assert.equal(h.live().length, 0, 'bekleyen zamanlayıcı iptal');
  await settle();
  assert.equal(h.calls.length, before, 'gizliyken istek yok');
  h.state.hidden = false;
  h.kart.onVisibilityChange();
  await settle();
  assert.ok(h.calls.length > before, 'görünür olunca yenilendi');
  assert.equal(h.live().length, 1);
  // başlangıçta gizli sekme hiç istek atmaz
  const hidden = harness({}, { isHidden: () => true });
  hidden.kart.start();
  await settle();
  assert.equal(hidden.calls.length, 0);
});

test('kapak: yalnız image/jpeg ve makul boyut; ayrılan kimlikler revoke', async () => {
  let items = [ITEM('e1', 'A'), ITEM('e2', 'B'), ITEM('e3', 'C')];
  const h = harness({
    '/public/now': reply(200, { ...NOW, listening: null }),
    '/public/timeline': () => reply(200, { items }),
    '/public/media/events/e1/image': reply(200, jpeg(5)),
    '/public/media/events/e2/image': reply(200, { type: 'text/html', size: 5 }),
    '/public/media/events/e3/image': reply(200, jpeg(10 * 1024 * 1024)),
  });
  h.kart.start();
  await settle();
  assert.deepEqual(h.covers, [['e1', 'blob:5']]);
  const imageCalls = () => h.calls.filter(c => c.url.endsWith('/image')).length;
  assert.equal(imageCalls(), 3);
  items = [];
  await h.live()[0].fn();
  assert.equal(imageCalls(), 3, 'bilinen kimlik yeniden istenmez');
  assert.deepEqual(h.revoked, ['blob:5'], 'listeden çıkan kapak serbest bırakılır');
});

test('kapak: 503 sonraki turda denenir, 404 ve 410 yeniden istenmez', async () => {
  let attempts = 0;
  const h = harness({
    '/public/now': reply(200, NOW),
    '/public/timeline': reply(200, { items: [ITEM('e1', 'Bakır Rüzgâr'), ITEM('e2', 'B'), ITEM('e3', 'C')] }),
    '/public/media/events/e1/image': () => ++attempts === 1 ? reply(503, null) : reply(200, jpeg(5)),
    '/public/media/events/e2/image': reply(404, null),
    '/public/media/events/e3/image': reply(410, null),
  });
  h.kart.start();
  await settle();
  assert.deepEqual(h.covers, []);
  await h.live()[0].fn();
  assert.deepEqual(h.covers, [['e1', 'blob:5']]);
  const images = h.calls.filter(call => call.url.endsWith('/image')).map(call => call.url.split('/').at(-2));
  assert.deepEqual(images, ['e1', 'e2', 'e3', 'e1']);
});

test('kimlik bir yol parçası olarak kodlanır', async () => {
  const h = harness({
    '/public/now': reply(200, NOW),
    '/public/timeline': reply(200, { items: [ITEM('a/b?c#d', 'X')] }),
    '/public/media/events/a%2Fb%3Fc%23d/image': reply(404, null),
  });
  h.kart.start();
  await settle();
  assert.ok(h.calls.some(c => c.url === `${BASE}/public/media/events/a%2Fb%3Fc%23d/image`));
});

test('sunucu metni düz metin kalır, biçimsiz yanıt çökmez', async () => {
  const evil = '<img src=x onerror=alert(1)>';
  const h = harness({
    '/public/now': reply(200, { listening: { title: evil, artist: 42, album: null, since: {} } }),
    '/public/timeline': reply(200, { items: [ITEM('e1', evil), null, 7, { title: 5 }, { id: 'x', title: '' }] }),
    '/public/media/events/e1/image': reply(404, null),
  });
  h.kart.start();
  await settle();
  assert.equal(h.last().now.title, evil); // olduğu gibi (yalnız textContent ile basılır)
  assert.equal(h.last().now.artist, '');
  assert.deepEqual(h.last().items.map(i => i.title), [evil]);
  const bad = harness({ '/public/now': reply(200, 'x'), '/public/timeline': reply(200, { items: 'x' }) });
  bad.kart.start();
  await settle();
  assert.equal(bad.last().status, 'ok');
  assert.deepEqual(bad.last().items, []);
});

test('kaynak: innerHTML ve benzeri yok', () => {
  for (const banned of ['innerHTML', 'outerHTML', 'insertAdjacentHTML', 'document.write', 'eval(', 'new Function', 'setInterval']) {
    assert.ok(!source.includes(banned), banned);
  }
});

test('taban URL: yalnız boş (aynı origin) ya da http(s) origin', () => {
  assert.equal(normalizeBase('', 'https://site.example'), 'https://site.example');
  assert.equal(normalizeBase(' https://kapi.example.test/ '), 'https://kapi.example.test');
  assert.equal(normalizeBase('http://127.0.0.1:8765'), 'http://127.0.0.1:8765');
  for (const bad of ['', 'javascript:alert(1)', 'ftp://x.example', 'https://u:p@x.example', 'https://x.example/yol', 'https://x.example/?a=1', 'kapi.example']) {
    assert.throws(() => normalizeBase(bad, bad === '' ? 'null' : undefined), bad);
  }
});
