import assert from 'node:assert/strict';
import test from 'node:test';
import { mediaCards } from '../assets/views/media.js';

const descendants = node => [node, ...node.children.flatMap(descendants)];
const byId = (node, id) => descendants(node).find(item => item.id === id);
const button = (node, label) => descendants(node).find(item => item.tag === 'button' && item.textContent === label);
const click = (node, label) => button(node, label).handlers.click();
const submit = node => descendants(node).find(item => item.tag === 'form').handlers.submit({ preventDefault() {} });
const deferred = () => { let resolve, reject; const promise = new Promise((yes, no) => { resolve = yes; reject = no; }); return { promise, resolve, reject }; };
const movie = { id: '019abc12-1111-7777-8888-123456789abc', source: 'trakt', type: 'watch', title: 'Fixture film', subtitle: '2026' };
const listen = { id: '019abc12-2222-7777-8888-123456789abc', source: 'lastfm', type: 'listen', title: 'Fixture parça', subtitle: 'Fixture sanatçı' };
const pathFor = item => `/v1/media/events/${item.id}`;
const ready = (item = movie) => ({ status: 'ready', kind: item === movie ? 'movie' : 'music', genres: ['Drama'], attribution: 'This product uses the TMDB API but is not endorsed or certified by TMDB.', image: { url: `${pathFor(item)}/image` } });

function fixtureDOM(t) {
  class Element {
    constructor(tag) { this.tag = tag; this.children = []; this.attrs = {}; this.handlers = {}; this.value = ''; this.checked = false; this.isConnected = true; }
    setAttribute(name, value) { this.attrs[name] = value; if (['id', 'value', 'placeholder'].includes(name)) this[name] = value; }
    removeAttribute(name) { delete this.attrs[name]; }
    addEventListener(name, handler) { this.handlers[name] = handler; }
    append(...children) { for (const child of children) { child.parent = this; this.children.push(child); } }
    replaceChildren(...children) { this.content = undefined; this.children = []; this.append(...children); }
    get textContent() { return this.content ?? this.children.map(child => child.textContent).join(''); }
    set textContent(value) { this.replaceChildren(); this.content = value; }
    set innerHTML(_) { throw new Error('HTML injection is forbidden'); }
    remove() { this.isConnected = false; if (this.parent) this.parent.children = this.parent.children.filter(child => child !== this); }
    showModal() { this.open = true; }
    close() { this.open = false; this.handlers.close?.(); }
  }
  const body = new Element('body');
  const globals = { Node: Element, document: { body, createElement: tag => new Element(tag), createTextNode: value => Object.assign(new Element('#text'), { textContent: value }) }, localStorage: new Proxy({}, { get() { throw new Error('Secret storage forbidden'); } }) };
  for (const [name, value] of Object.entries(globals)) {
    const previous = Object.getOwnPropertyDescriptor(globalThis, name);
    Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
    t.after(() => { if (previous) Object.defineProperty(globalThis, name, previous); else delete globalThis[name]; });
  }
  return body;
}
async function fixture(t, options = {}) {
  const body = fixtureDOM(t), calls = [], images = [], created = [], revoked = [];
  const state = { config: { tmdb_enabled: false, music_enabled: false, igdb_enabled: false, igdb_configured: false, user_agent: '', tmdb_token_set: true, artist_image_supported: false, auto_enabled: true, auto: { last_round_at: null, last_round_processed: 0, total_processed: 0, last_error: null } }, items: [movie, listen], metadata: ready(), hook: null, imageHook: null, ...options };
  const controller = new AbortController();
  const originalFetch = globalThis.fetch, originalCreate = URL.createObjectURL, originalRevoke = URL.revokeObjectURL;
  globalThis.fetch = async (path, request) => {
    images.push({ path, request });
    const intercepted = state.imageHook?.(path, request);
    if (intercepted !== undefined) return await intercepted;
    return { ok: true, status: 200, redirected: false, headers: new Headers({ 'Content-Type': 'image/jpeg' }), blob: async () => new Blob(['fixture JPEG'], { type: 'image/jpeg' }) };
  };
  URL.createObjectURL = blob => { assert.equal(blob.type, 'image/jpeg'); const url = `blob:fixture/${created.length}`; created.push(url); return url; };
  URL.revokeObjectURL = url => revoked.push(url);
  t.after(() => { globalThis.fetch = originalFetch; URL.createObjectURL = originalCreate; URL.revokeObjectURL = originalRevoke; });
  const ctx = {
    signal: controller.signal,
    notify() {},
    async api(path, request = {}) {
      const call = { path, method: request.method ?? 'GET', body: request.body ? { ...request.body } : undefined, ref: request.body, signal: request.signal };
      calls.push(call);
      const intercepted = state.hook?.(call);
      if (intercepted !== undefined) return await intercepted;
      if (path.startsWith('/v1/timeline?')) return { items: structuredClone(state.items), next_cursor: 'unused' };
      if (call.method === 'POST') return path.endsWith('/test') ? { ok: true } : structuredClone(state.metadata);
      if (call.method === 'DELETE') {
        if (path === '/v1/media/igdb/credentials') { state.config.igdb_configured = false; state.config.igdb_enabled = false; }
        else { state.config.tmdb_token_set = false; state.config.tmdb_enabled = false; }
        return null;
      }
      if (call.method === 'PUT') state.config = { ...state.config, ...call.body, tmdb_token_set: Boolean(call.body.tmdb_token) || state.config.tmdb_token_set, igdb_configured: Boolean(call.body.igdb_client_id && call.body.igdb_client_secret) || state.config.igdb_configured };
      if (path === '/v1/media/config') {
        const { tmdb_token, igdb_client_id, igdb_client_secret, ...config } = state.config;
        return structuredClone(config);
      }
      return structuredClone(state.metadata);
    },
  };
  const view = await mediaCards(ctx);
  view.node = view.nodes[0];
  body.append(...view.nodes);
  t.after(view.dispose);
  return { view, state, calls, images, created, revoked, controller, dialog: () => body.children.find(item => item.tag === 'dialog'), writes: () => calls.filter(call => call.method !== 'GET') };
}
async function select(f, item = movie) {
  f.view.node = item === movie ? f.view.nodes[0] : f.view.nodes[1];
  await click(f.view.node, item === movie ? 'Son izlemeleri listele' : 'Son dinlemeleri listele');
  const selection = byId(f.view.node, item === movie ? 'media-event-tmdb' : 'media-event-musicbrainz');
  selection.value = item.id;
  selection.handlers.change();
}
const enrich = f => click(f.view.node, 'Seçili olayı zenginleştir');
const providerSwitch = node => descendants(node).find(item => item.attrs.role === 'switch');

test('provider switches serialize fresh config, preserve foreign settings and never submit draft secrets', async t => {
  const f = await fixture(t, { config: { tmdb_enabled: false, music_enabled: false, user_agent: 'kapi/1 (saved@example.org)', tmdb_token_set: true } });
  const [tmdb, music] = f.view.nodes;
  assert.equal(f.view.nodes.length, 4, 'no separate Cover Art Archive card');
  byId(tmdb, 'media-token').value = 'synthetic-unsaved-token';
  byId(music, 'media-user-agent').value = 'kapi/1 (unsaved@example.org)';
  await Promise.all([providerSwitch(tmdb).handlers.click(), providerSwitch(music).handlers.click()]);
  assert.deepEqual(f.writes().map(call => call.body), [
    { tmdb_enabled: true, music_enabled: false, igdb_enabled: false, user_agent: 'kapi/1 (saved@example.org)' },
    { tmdb_enabled: true, music_enabled: true, igdb_enabled: false, user_agent: 'kapi/1 (saved@example.org)' },
  ]);
  assert.equal(providerSwitch(tmdb).attrs['aria-checked'], 'true');
  assert.equal(providerSwitch(music).attrs['aria-checked'], 'true');
  assert.equal(byId(tmdb, 'media-token').value, 'synthetic-unsaved-token');
  assert.equal(byId(music, 'media-user-agent').value, 'kapi/1 (unsaved@example.org)');
  for (const node of f.view.nodes.slice(0, 2)) assert.equal(descendants(node).find(item => item.className === 'source-card-body').hidden, true);
});

test('disposing while a provider toggle waits in the queue prevents its requests', async t => {
  const f = await fixture(t), response = deferred();
  f.state.hook = call => call.method === 'PUT' ? response.promise : undefined;
  const first = providerSwitch(f.view.nodes[0]).handlers.click();
  for (let i = 0; i < 15 && !f.writes().length; i++) await Promise.resolve();
  assert.equal(f.writes().length, 1);
  const second = providerSwitch(f.view.nodes[1]).handlers.click();
  f.view.dispose();
  const count = f.calls.length;
  response.resolve(f.state.config);
  await Promise.all([first, second]);
  assert.equal(f.calls.length, count);
  assert.equal(f.writes().length, 1);
});

// All transport is stubbed: no browser, sockets, account, keyring or real data.
test('two provider cards expose only their own settings; cover info lives on the MusicBrainz card', async t => {
  const f = await fixture(t), [tmdb, music] = f.view.nodes;
  assert.deepEqual(f.calls.map(call => call.path), ['/v1/media/config']);
  assert.deepEqual(f.view.nodes.slice(0, 3).map(node => descendants(node).find(item => item.className === 'source-card-name').textContent), ['TMDB', 'MusicBrainz ve albüm kapakları', 'IGDB']);
  assert.equal(f.view.nodes.length, 4, 'a fourth card carries the automatic-enrichment switch');
  assert.equal(byId(tmdb, 'media-token').attrs.type, 'password');
  assert.equal(byId(tmdb, 'media-token').attrs.autocomplete, 'new-password');
  assert.equal(byId(music, 'media-token'), undefined);
  assert.equal(byId(tmdb, 'media-user-agent'), undefined);
  assert.match(music.textContent, /Cover Art Archive’dan \(coverartarchive\.org\) çekilir; ek anahtar gerekmez/);
  assert.match(music.textContent, /MusicBrainz kapalıyken kapaklar da alınmaz/);
  assert.ok(!f.view.nodes.some(node => /Cover Art Archive$/.test(descendants(node).find(item => item.className === 'source-card-name')?.textContent ?? '')));
  assert.equal(f.writes().length, 0);
});

test('each save reads current settings, preserves other edits and never sends status or another form token', async t => {
  const f = await fixture(t), [tmdb, music] = f.view.nodes;
  byId(tmdb, 'media-token').value = 'fixture-private-token';
  byId(tmdb, 'media-tmdb').checked = true;
  byId(music, 'media-music').checked = true;
  byId(music, 'media-user-agent').value = 'kapi/1 (maintainer@example.org)';
  await submit(music);
  assert.deepEqual(f.writes()[0].body, { tmdb_enabled: false, music_enabled: true, igdb_enabled: false, user_agent: 'kapi/1 (maintainer@example.org)' });
  assert.equal(byId(tmdb, 'media-token').value, 'fixture-private-token');
  assert.equal(byId(tmdb, 'media-tmdb').checked, true);
  await submit(tmdb);
  assert.deepEqual(f.writes()[1].body, { tmdb_enabled: true, music_enabled: true, igdb_enabled: false, user_agent: 'kapi/1 (maintainer@example.org)', tmdb_token: 'fixture-private-token' });
  assert.equal(f.writes()[1].ref.tmdb_token, undefined);
  assert.equal(byId(tmdb, 'media-token').value, '');
  assert.doesNotMatch(tmdb.textContent, /fixture-private-token/);
});

test('concurrent saves serialize fresh reads and retain both changes', async t => {
  const f = await fixture(t), [tmdb, music] = f.view.nodes, gate = deferred();
  let delayed = false;
  f.state.hook = call => { if (call.method === 'PUT' && !delayed) { delayed = true; return gate.promise.then(() => { f.state.config = { ...f.state.config, ...call.body }; return structuredClone(f.state.config); }); } };
  byId(tmdb, 'media-tmdb').checked = true;
  byId(music, 'media-music').checked = true;
  byId(music, 'media-user-agent').value = 'kapi/1 (maintainer@example.org)';
  const first = submit(tmdb), second = submit(music);
  for (let i = 0; i < 10 && !delayed; i++) await Promise.resolve();
  assert.equal(f.writes().length, 1);
  gate.resolve(); await Promise.all([first, second]);
  assert.equal(f.writes().length, 2);
  assert.equal(f.state.config.tmdb_enabled, true);
  assert.equal(f.state.config.music_enabled, true);
});

test('each preview lists only its provider events', async t => {
  const f = await fixture(t), [tmdb, music] = f.view.nodes;
  await click(tmdb, 'Son izlemeleri listele');
  await click(music, 'Son dinlemeleri listele');
  assert.match(byId(tmdb, 'media-event-tmdb').textContent, /Fixture film/);
  assert.doesNotMatch(byId(tmdb, 'media-event-tmdb').textContent, /Fixture parça/);
  for (const [node, id] of [[music, 'media-event-musicbrainz']]) {
    assert.match(byId(node, id).textContent, /Fixture parça/);
    assert.doesNotMatch(byId(node, id).textContent, /Fixture film/);
  }
});

test('test always uses saved token with {}, never offers a candidate probe or saves', async t => {
  const f = await fixture(t), node = f.view.node;
  byId(node, 'media-token').value = 'unsaved-candidate';
  await click(node, 'Kaydedilmiş bağlantıyı dene');
  assert.deepEqual(f.writes().map(({ path, method, body }) => ({ path, method, body })), [{ path: '/v1/media/tmdb/test', method: 'POST', body: {} }]);
  assert.equal(byId(node, 'media-token').value, '');
  assert.match(node.textContent, /Kayıtlı TMDB token’ı çalışıyor/);
  f.state.hook = () => ({ ok: false, reason: '<script>upstream-secret</script>' });
  await click(node, 'Kaydedilmiş bağlantıyı dene');
  assert.match(node.textContent, /Kayıtlı TMDB token’ı doğrulanamadı/);
  assert.doesNotMatch(node.textContent, /upstream-secret/);
});

test('token deletion requires confirmation, cancel is inert and success refreshes saved state', async t => {
  const f = await fixture(t, { config: { tmdb_enabled: true, music_enabled: true, user_agent: 'kapi/1 (maintainer@example.org)', tmdb_token_set: true } }), node = f.view.node;
  byId(node, 'media-token').value = 'candidate';
  await click(node, 'TMDB token’ını sil');
  assert.equal(byId(node, 'media-token').value, '');
  assert.equal(f.writes().length, 0);
  assert.match(f.dialog().textContent, /Önbellekteki afişler ve metadata silinmez/);
  await click(f.dialog(), 'Vazgeç');
  assert.equal(f.dialog(), undefined);
  assert.equal(f.writes().length, 0);
  await click(node, 'TMDB token’ını sil');
  f.state.hook = () => { throw { status: 409 }; };
  await click(f.dialog(), 'Token’ı sil');
  assert.match(f.dialog().textContent, /İşlem başlatılamadı/);
  assert.equal(button(f.dialog(), 'Token’ı sil').disabled, false);
  f.state.hook = null;
  await click(f.dialog(), 'Token’ı sil');
  assert.equal(f.writes().at(-1).path, '/v1/media/tmdb/token');
  assert.equal(f.writes().at(-1).method, 'DELETE');
  assert.equal(f.dialog(), undefined);
  assert.equal(byId(node, 'media-tmdb').checked, false);
  assert.equal(byId(f.view.nodes[1], 'media-music').checked, true);
  assert.match(node.textContent, /Kayıtlı TMDB token’ı yok/);
});

test('listing and selection do not enrich; explicit click POSTs actual event, GETs metadata, then authenticated JPEG', async t => {
  const f = await fixture(t), node = f.view.node;
  await select(f);
  assert.deepEqual(f.calls.map(call => call.path), ['/v1/media/config', '/v1/timeline?limit=10&type=watch']);
  assert.equal(f.writes().length, 0);
  assert.equal(f.images.length, 0);
  await enrich(f);
  assert.deepEqual(f.calls.slice(2).map(({ method, path, body }) => ({ method, path, body })), [
    { method: 'POST', path: `${pathFor(movie)}/enrich`, body: {} },
    { method: 'GET', path: pathFor(movie), body: undefined },
  ]);
  assert.equal(f.images[0].path, `${pathFor(movie)}/image`);
  assert.equal(f.images[0].request.credentials, 'same-origin');
  assert.equal(f.images[0].request.redirect, 'error');
  assert.equal(f.images[0].request.cache, 'no-store');
  assert.equal(f.images[0].request.headers.Accept, 'image/jpeg');
  assert.equal(f.images[0].request.headers.Authorization, undefined);
  const img = descendants(node).find(item => item.tag === 'img');
  assert.equal(img.attrs.src, f.created[0]);
  assert.equal(img.attrs.alt, 'Seçili izlemenin afişi');
  assert.match(node.textContent, /This product uses the TMDB API/);
  assert.equal(f.view.onLive, undefined);
});

test('no supported events has a clear empty state and no unsupported books/games option', async t => {
  const f = await fixture(t, { items: [{ ...movie, source: 'hardcover', type: 'read' }, { ...listen, source: 'steam', type: 'play' }] });
  await click(f.view.node, 'Son izlemeleri listele');
  assert.match(f.view.node.textContent, /Trakt film\/dizi izlemesi yok/);
  assert.equal(byId(f.view.node, 'media-event-tmdb').disabled, true);
  assert.equal(button(f.view.node, 'Seçili olayı zenginleştir').disabled, true);
  assert.equal(f.images.length, 0);
  assert.equal(f.writes().length, 0);
});

test('music preview labels album cover honestly; attribution and event text never become HTML', async t => {
  const sentinel = '<img src="https://invalid.example" onerror="x()">';
  const f = await fixture(t, { items: [{ ...listen, title: sentinel }], metadata: { ...ready(listen), attribution: sentinel } });
  await select(f, listen);
  assert.match(byId(f.view.node, 'media-event-musicbrainz').textContent, /<img/);
  await enrich(f);
  assert.match(f.view.node.textContent, /albüm kapağıdır; sanatçı fotoğrafı değildir/);
  assert.match(f.view.node.textContent, /<img/);
  const imgs = descendants(f.view.node).filter(item => item.tag === 'img');
  assert.equal(imgs.length, 1);
  assert.equal(imgs[0].attrs.alt, 'Seçili dinlemenin albüm kapağı');
  assert.match(imgs[0].attrs.src, /^blob:/);
});

for (const [status, expected] of [['not_found', /Eşleşme bulunamadı/], ['unavailable', /Metadata şu anda kullanılamıyor/]]) test(`HTTP 200 ${status} is a result state, never metadata success or an automatic retry`, async t => {
  const f = await fixture(t, { metadata: { status, reason: 'rate_limited' } });
  await select(f);
  await enrich(f);
  assert.match(f.view.node.textContent, expected);
  if (status === 'unavailable') assert.match(f.view.node.textContent, /15 dakika/);
  assert.doesNotMatch(f.view.node.textContent, /metadata hazır/);
  assert.equal(f.images.length, 0);
  assert.equal(f.writes().length, 1);
  assert.equal(descendants(f.view.node).find(item => item.attrs.role === 'alert').hidden, true);
});

test('a fresh rate-limited result names the host, status and wait', async t => {
  const f = await fixture(t, { metadata: { status: 'unavailable', reason: 'rate_limited', limited_host: 'coverartarchive.org', limited_status: '429', retry_in: 3600 } });
  await select(f);
  await enrich(f);
  assert.match(f.view.node.textContent, /Hız sınırı: coverartarchive\.org \(429\), yaklaşık 60 dk sonra yeniden denenebilir\./);
  assert.doesNotMatch(f.view.node.textContent, /önbellekten/);
  assert.doesNotMatch(f.view.node.textContent, /15 dakika/, 'the window is longer than the default hold');
});

test('a held result says it comes from the cache, that nothing was sent and when to retry', async t => {
  const f = await fixture(t, { metadata: { status: 'unavailable', reason: 'rate_limited', cached: true, limited_host: 'ws.audioscrobbler.com', limited_status: 'lastfm_29', retry_in: 61 } });
  await select(f);
  await enrich(f);
  assert.match(f.view.node.textContent, /Hız sınırı: ws\.audioscrobbler\.com \(lastfm_29\), yaklaşık 2 dk sonra yeniden denenebilir\./);
  assert.match(f.view.node.textContent, /Bu sonuç önbellekten gösteriliyor; yeni istek atılmadı\./);
  const g = await fixture(t, { metadata: { status: 'unavailable', reason: 'upstream_error', cached: true, retry_in: 300 } });
  await select(g);
  await enrich(g);
  assert.match(g.view.node.textContent, /önbellekten gösteriliyor; yeni istek atılmadı\. Yaklaşık 5 dk sonra yeniden denenebilir\./);
});

test('rate-limit fields are shown only as plain host and known status codes', async t => {
  const f = await fixture(t, { metadata: { status: 'unavailable', reason: 'rate_limited', limited_host: 'evil.example/<b>', limited_status: 'x', retry_in: 'soon' } });
  await select(f);
  await enrich(f);
  assert.doesNotMatch(f.view.node.textContent, /evil|Hız sınırı:/);
});

test('the automatic card shows the last rate limit with the time left, or that the wait is over', async t => {
  const f = await fixture(t), auto = f.view.nodes[3], input = byId(auto, 'media-auto');
  const now = Date.now() / 1000;
  f.state.config = { ...f.state.config, tmdb_enabled: true, music_enabled: true, user_agent: 'kapi/1 (maintainer@example.org)', auto: { last_round_at: now, last_round_processed: 1, total_processed: 1, last_error: 'rate_limited', last_limited: { host: 'archive.org', status: '503', wait_seconds: 3600, at: now } } };
  input.checked = false; await input.handlers.change();
  input.checked = true; await input.handlers.change();
  assert.match(auto.textContent, /Hız sınırı: archive\.org \(503\), yaklaşık 60 dk sonra yeniden denenebilir\./);
  f.state.config = { ...f.state.config, auto: { ...f.state.config.auto, last_limited: { host: 'archive.org', status: '503', wait_seconds: 60, at: now - 7200 } } };
  input.checked = false; await input.handlers.change();
  input.checked = true; await input.handlers.change();
  assert.match(auto.textContent, /Son hız sınırı: archive\.org \(503\).*bekleme süresi doldu\./);
});

test('ready metadata without image is still useful and says there is no cover', async t => {
  const f = await fixture(t, { metadata: { status: 'ready', kind: 'music', genres: ['Rock'] } });
  await select(f, listen);
  await enrich(f);
  assert.match(f.view.node.textContent, /Rock/);
  assert.match(f.view.node.textContent, /afiş veya albüm kapağı yok/);
  assert.equal(f.images.length, 0);
});

test('only the authoritative GET result is displayed after POST', async t => {
  const f = await fixture(t, { metadata: { status: 'not_found' } });
  await select(f);
  f.state.hook = call => call.method === 'POST' ? ready() : undefined;
  await enrich(f);
  assert.match(f.view.node.textContent, /Eşleşme bulunamadı/);
  assert.equal(f.images.length, 0);
});

for (const badPath of ['https://evil.invalid/a.jpg', '//evil.invalid/a.jpg', '/public/media/events/x/image', `${pathFor(listen)}/image`, `${pathFor(movie)}/image?token=secret`, `${pathFor(movie)}/image#x`, `${pathFor(movie)}/../image`, '/v1/media/events/%2e%2e/image', 'data:image/jpeg;base64,AA', 'blob:foreign', `${pathFor(movie)}/image/`, `${pathFor(movie)}%2fimage`]) test(`image allowlist rejects ${badPath}`, async t => {
  const f = await fixture(t, { metadata: { ...ready(), image: { url: badPath } } });
  await select(f);
  await enrich(f);
  assert.equal(f.images.length, 0);
  assert.equal(f.created.length, 0);
  assert.match(f.view.node.textContent, /İşlem tamamlanamadı/);
  assert.doesNotMatch(f.view.node.textContent, /evil.invalid|token=secret/);
});

for (const id of ['../secret', '..', 'x/y', 'x?query', 'x#fragment', 'x%2fsecret', '//host', 'a\\b', '', 'a'.repeat(201)]) test(`unsafe event ID cannot become a request: ${id.slice(0, 30)}`, async t => {
  const f = await fixture(t, { items: [{ ...movie, id }] });
  await click(f.view.node, 'Son izlemeleri listele');
  const selection = byId(f.view.node, 'media-event-tmdb');
  assert.equal(selection.disabled, true);
  selection.value = id;
  await enrich(f);
  assert.equal(f.writes().length, 0);
  assert.equal(f.images.length, 0);
});

test('tampered selection not present in returned events cannot enrich', async t => {
  const f = await fixture(t);
  await select(f);
  byId(f.view.node, 'media-event-tmdb').value = 'not-in-timeline';
  await enrich(f);
  assert.equal(f.writes().length, 0);
});

for (const rerender of ['select', 'list', 'save', 'test', 'enrich', 'dispose', 'abort']) test(`blob URL is revoked on ${rerender}`, async t => {
  const f = await fixture(t);
  await select(f);
  await enrich(f);
  const first = f.created[0];
  if (rerender === 'select') {
    const input = byId(f.view.node, 'media-event-tmdb'); input.value = ''; input.handlers.change();
  } else if (rerender === 'list') await click(f.view.node, 'Son izlemeleri listele');
  else if (rerender === 'save') await submit(f.view.node);
  else if (rerender === 'test') await click(f.view.node, 'Kaydedilmiş bağlantıyı dene');
  else if (rerender === 'enrich') await enrich(f);
  else if (rerender === 'dispose') f.view.dispose();
  else f.controller.abort();
  assert.equal(f.revoked.filter(url => url === first).length, 1);
  if (rerender !== 'enrich') assert.equal(descendants(f.view.node).some(item => item.tag === 'img'), false);
  f.view.dispose();
  assert.deepEqual([...f.revoked].sort(), [...f.created].sort());
});

for (const [status, message] of [[400, /Ayarlar geçersiz/], [401, /Oturum sona erdi/], [403, /İşlem doğrulanamadı/], [404, /bulunamadı ya da bu görünümde/], [409, /cache kotasını/], [413, /boyutu sınırı/], [422, /kaynak sınırına/], [429, /İstek kotasına/], [503, /kapi kilitli/], [500, /İşlem tamamlanamadı/]]) test(`HTTP ${status} is localized, retryable, secret-safe and never auto-retried`, async t => {
  const f = await fixture(t), node = f.view.node;
  f.state.hook = call => { if (call.method === 'PUT') throw Object.assign(new Error('upstream fixture-private-token https://private.invalid'), { status }); };
  byId(node, 'media-token').value = 'fixture-private-token';
  await submit(node);
  assert.match(node.textContent, message);
  assert.doesNotMatch(node.textContent, /fixture-private-token|private.invalid/);
  assert.equal(byId(node, 'media-token').value, '');
  assert.equal(f.writes()[0].ref.tmdb_token, undefined);
  assert.equal(button(node, 'TMDB ayarlarını kaydet').disabled, false);
  assert.equal(node.attrs['aria-busy'], 'false');
  assert.equal(f.writes().length, 1);
  f.state.hook = null;
  await submit(node);
  assert.match(node.textContent, /TMDB ayarları kaydedildi/);
});

for (const code of ['unsafe_url', 'unsafe_dns', 'dns_busy', 'dns_timeout', 'fetch_budget', 'response_limit', 'invalid_response', 'invalid_image', 'upstream_error', '__proto__', 'toString', '<script>private-token</script>']) test(`unavailable reason ${code} uses fixed text`, async t => {
  const f = await fixture(t, { metadata: { status: 'unavailable', reason: code } });
  await select(f); await enrich(f);
  assert.match(f.view.node.textContent, /Metadata şu anda kullanılamıyor/);
  assert.doesNotMatch(f.view.node.textContent, /private-token|\[object Object\]|function /);
});

for (const operation of ['save', 'test', 'list', 'enrich', 'delete']) for (const outcome of ['resolve', 'reject']) test(`pending ${operation}/${outcome}: loading, duplicate guard, secret wipe, dispose and late-response guard`, async t => {
  const f = await fixture(t), node = f.view.node;
  if (operation === 'enrich') await select(f);
  const response = deferred();
  f.state.hook = () => response.promise;
  byId(node, 'media-token').value = 'inflight-secret';
  let pending;
  if (operation === 'save') pending = submit(node);
  else if (operation === 'test') pending = click(node, 'Kaydedilmiş bağlantıyı dene');
  else if (operation === 'list') pending = click(node, 'Son izlemeleri listele');
  else if (operation === 'enrich') pending = enrich(f);
  else { await click(node, 'TMDB token’ını sil'); pending = click(f.dialog(), 'Token’ı sil'); }
  assert.equal(node.attrs['aria-busy'], 'true');
  assert.match(node.textContent, /İşlem sürüyor/);
  assert.equal(button(node, 'TMDB ayarlarını kaydet').disabled, true);
  assert.equal(byId(node, 'media-token').value, '');
  await Promise.resolve();
  const count = f.calls.length;
  await submit(node); await enrich(f); await click(node, 'Son izlemeleri listele');
  assert.equal(f.calls.length, count);
  f.view.dispose();
  assert.equal(f.calls.at(-1).ref?.tmdb_token, undefined);
  assert.equal(f.calls.at(-1).signal.aborted, true);
  const before = node.textContent;
  if (outcome === 'resolve') response.resolve({ ...f.state.config, status: 'ready', ok: true, items: [movie] });
  else response.reject(new Error('late-secret'));
  await pending;
  assert.equal(node.textContent, before);
  assert.equal(f.calls.length, count);
  assert.equal(f.dialog(), undefined);
  await submit(node); await enrich(f);
  assert.equal(f.calls.length, count);
});

test('route abort clears body reference and disables card immediately', async t => {
  const f = await fixture(t), response = deferred();
  f.state.hook = call => call.method === 'PUT' ? response.promise : undefined;
  byId(f.view.node, 'media-token').value = 'abort-secret';
  const pending = submit(f.view.node);
  for (let i = 0; i < 10 && !f.writes().length; i++) await Promise.resolve();
  f.controller.abort();
  assert.equal(f.writes()[0].ref.tmdb_token, undefined);
  assert.equal(button(f.view.node, 'TMDB ayarlarını kaydet').disabled, true);
  const before = f.view.node.textContent;
  response.resolve(f.state.config);
  await pending;
  assert.equal(f.view.node.textContent, before);
});

for (const phase of ['fetch', 'blob']) test(`late image ${phase} after disposal creates no blob URL and aborts fetch`, async t => {
  const f = await fixture(t), response = deferred();
  let imageSignal;
  const ok = { ok: true, redirected: false, headers: new Headers({ 'Content-Type': 'image/jpeg' }), blob: async () => phase === 'blob' ? response.promise : new Blob(['x'], { type: 'image/jpeg' }) };
  f.state.imageHook = (_, request) => { imageSignal = request.signal; return phase === 'fetch' ? response.promise : ok; };
  await select(f);
  const pending = enrich(f);
  // Flush the bounded JSON -> image chain without timers or real network.
  for (let i = 0; i < 20; i++) await Promise.resolve();
  assert.ok(imageSignal);
  f.view.dispose();
  assert.equal(imageSignal.aborted, true);
  const before = f.view.node.textContent;
  response.resolve(phase === 'fetch' ? ok : new Blob(['x'], { type: 'image/jpeg' }));
  await pending;
  assert.equal(f.created.length, 0);
  assert.equal(f.view.node.textContent, before);
});

for (const mode of ['http404', 'http429', 'redirect', 'html', 'wrongBlob', 'tooBig', 'network']) test(`invalid image ${mode} does not create or retain a blob URL`, async t => {
  const f = await fixture(t);
  f.state.imageHook = () => {
    if (mode === 'network') throw new Error('https://private.invalid secret');
    return { ok: !mode.startsWith('http'), status: mode === 'http404' ? 404 : 429, redirected: mode === 'redirect', headers: new Headers({ 'Content-Type': mode === 'html' ? 'text/html' : 'image/jpeg' }), blob: async () => new Blob([mode === 'tooBig' ? new Uint8Array(512 * 1024 + 1) : 'x'], { type: mode === 'wrongBlob' ? 'text/html' : 'image/jpeg' }) };
  };
  await select(f); await enrich(f);
  assert.equal(f.created.length, 0);
  assert.ok(descendants(f.view.node).some(item => item.attrs.role === 'alert' && item.hidden === false));
  assert.doesNotMatch(f.view.node.textContent, /private.invalid| secret/);
});

test('aborted initial load yields inert card and initial API failures propagate', async t => {
  fixtureDOM(t);
  const controller = new AbortController(), response = deferred();
  const pending = mediaCards({ signal: controller.signal, api: () => response.promise });
  controller.abort(); response.resolve({});
  const view = await pending;
  assert.equal(button(view.nodes[0], 'TMDB ayarlarını kaydet').disabled, true);
  await submit(view.nodes[0]);
  view.dispose();
  await assert.rejects(mediaCards({ api: async () => { throw new Error('fixture load'); } }), /fixture load/);
});

test('the automatic-enrichment card shows the state, toggles only its own flag and keeps the other settings', async t => {
  const f = await fixture(t), auto = f.view.nodes[3], input = byId(auto, 'media-auto');
  assert.equal(input.checked, true);
  assert.match(auto.textContent, /Henüz çalışmıyor/);
  assert.equal(f.writes().length, 0, 'opening the page writes nothing');
  f.state.config = { ...f.state.config, tmdb_enabled: true, music_enabled: true, user_agent: 'kapi/1 (maintainer@example.org)', auto: { last_round_at: 1_790_000_000, last_round_processed: 4, total_processed: 12, last_error: 'rate_limited' } };
  input.checked = false;
  await input.handlers.change();
  assert.deepEqual(f.writes()[0].body, { tmdb_enabled: true, music_enabled: true, igdb_enabled: false, user_agent: 'kapi/1 (maintainer@example.org)', auto_enabled: false });
  assert.equal(f.state.config.auto_enabled, false);
  assert.match(auto.textContent, /Kapalı/);
  assert.equal(auto.attrs['data-enabled'], 'false');
  input.checked = true;
  await input.handlers.change();
  assert.equal(f.writes()[1].body.auto_enabled, true);
  assert.match(auto.textContent, /bu turda 4 kayıt/);
  assert.match(auto.textContent, /toplam 12/);
  assert.match(auto.textContent, /Son hata: Sağlayıcı istek sınırında/);
  assert.equal(input.disabled, false);
});

test('provider saves never send the automatic-enrichment flag, and its own failure restores the switch', async t => {
  const f = await fixture(t), [tmdb, music, , auto] = f.view.nodes;
  byId(music, 'media-music').checked = true;
  byId(music, 'media-user-agent').value = 'kapi/1 (maintainer@example.org)';
  await submit(music);
  assert.equal('auto_enabled' in f.writes()[0].body, false);
  assert.match(auto.textContent, /Henüz çalışmıyor|Açık/);
  f.state.hook = call => { if (call.method === 'PUT') throw { status: 409 }; };
  const input = byId(auto, 'media-auto');
  input.checked = false;
  await input.handlers.change();
  assert.equal(input.checked, true, 'the switch goes back to the stored value');
  assert.equal(descendants(auto).find(item => item.tag === 'p' && item.attrs.role === 'alert').hidden, false);
  assert.equal(input.disabled, false);
  assert.equal(byId(tmdb, 'media-tmdb').checked, false);
});

test('a rejected redirect host is shown (host name only) after a manual enrichment', async t => {
  const f = await fixture(t, { metadata: { status: 'unavailable', provider: 'musicbrainz', reason: 'unsafe_url', rejected_host: 'ia800204.us.archive.org' } });
  await select(f, listen); await enrich(f);
  assert.match(f.view.node.textContent, /görsel adresi güvenlik denetiminden geçmedi/);
  assert.match(f.view.node.textContent, /Reddedilen host: ia800204\.us\.archive\.org\./);
  for (const bad of ['ia1.us.archive.org/12/items/x', 'https://evil.example', '<b>x</b>', 'A B']) {
    const g = await fixture(t, { metadata: { status: 'unavailable', provider: 'musicbrainz', reason: 'unsafe_url', rejected_host: bad } });
    await select(g, listen); await enrich(g);
    assert.doesNotMatch(g.view.node.textContent, /Reddedilen host/, bad);
  }
});

test('the automatic-enrichment line shows the result distribution and the rejected host', async t => {
  const f = await fixture(t, { config: { tmdb_enabled: false, music_enabled: true, user_agent: '', tmdb_token_set: false, auto_enabled: true, auto: {
    last_round_at: 1_790_000_000, last_round_processed: 6, total_processed: 40, last_error: 'unsafe_url',
    last_results: { ready: 2, ready_no_cover: 1, not_found: 1, unavailable: { unsafe_url: 2 } },
    total_results: { ready: 30, ready_no_cover: 4, not_found: 3, unavailable: { unsafe_url: 2, upstream_error: 1 } },
    last_rejected_host: 'dn1.ca.archive.org' } } });
  const text = f.view.nodes[3].textContent;
  assert.match(text, /Son tur: 2 kapaklı, 1 kapaksız, 1 bulunamadı, 2 alınamadı \(Sağlayıcının görsel adresi güvenlik denetiminden geçmedi\. ×2\)\./);
  assert.doesNotMatch(text, /unsafe_url|upstream_error/);
  assert.match(text, /Toplam: 30 kapaklı, 4 kapaksız, 3 bulunamadı, 3 alınamadı \(Sağlayıcının görsel adresi güvenlik denetiminden geçmedi\. ×2, Sağlayıcıya şu anda ulaşılamıyor\. ×1\)\./);
  assert.match(text, /Reddedilen host: dn1\.ca\.archive\.org/);
});

test('an empty User-Agent is allowed (default shown as placeholder); a bad one gets an explicit message and is never sent', async t => {
  const f = await fixture(t, { config: { tmdb_enabled: false, music_enabled: false, user_agent: '', default_user_agent: 'kapi/0.1.0 (https://github.com/BnSirius/kapi)', tmdb_token_set: true } });
  const music = f.view.nodes[1], agent = byId(music, 'media-user-agent');
  assert.equal(agent.placeholder, 'kapi/0.1.0 (https://github.com/BnSirius/kapi)');
  byId(music, 'media-music').checked = true;
  await submit(music);
  assert.deepEqual(f.writes()[0].body, { tmdb_enabled: false, music_enabled: true, igdb_enabled: false, user_agent: '' });
  const before = f.writes().length;
  agent.value = 'kapi/1 (iki bosluk var)';
  await submit(music);
  assert.equal(f.writes().length, before);
  assert.match(music.textContent, /User-Agent biçimi geçersiz: kapi\/<sürüm> \(https:\/\/adres\) veya kapi\/<sürüm> \(e-posta\), parantez içinde boşluk yok/);
});

test('the header switch names the invalid stored User-Agent instead of the generic message', async t => {
  const f = await fixture(t, { config: { tmdb_enabled: false, music_enabled: false, user_agent: 'nope', tmdb_token_set: true } });
  const music = f.view.nodes[1];
  await providerSwitch(music).handlers.click();
  assert.equal(f.writes().length, 0);
  assert.match(music.textContent, /User-Agent biçimi geçersiz/);
  assert.doesNotMatch(music.textContent, /Değişiklik doğrulanamadı/);
});

test('IGDB card validates/wipes secrets, saves without revealing, tests saved credentials and deletes with confirmation', async t => {
  const game = { id: '019abc12-3333-7777-8888-123456789abc', source: 'retroachievements', type: 'game', title: 'Chrono Trigger', subtitle: 'SNES' };
  const f = await fixture(t, {
    config: { tmdb_enabled: true, music_enabled: false, user_agent: '', tmdb_token_set: true, igdb_enabled: false, igdb_configured: false, auto_enabled: true, auto: {} },
    items: [movie, listen, game],
    metadata: { status: 'ready', provider: 'igdb', kind: 'game', genres: ['RPG'], release_year: 1995, developer: 'Square', attribution: 'Data provided by IGDB.', image: { url: `${pathFor(game)}/image` } },
  });
  const igdb = f.view.nodes[2];
  const auto = f.view.nodes[3];
  const idInput = byId(igdb, 'media-igdb-client-id');
  const secretInput = byId(igdb, 'media-igdb-client-secret');
  assert.equal(idInput.attrs.type, 'password');
  assert.equal(secretInput.attrs.type, 'password');
  assert.equal(idInput.attrs.autocomplete, 'new-password');
  assert.equal(secretInput.attrs.autocomplete, 'new-password');
  assert.match(igdb.textContent, /Kayıtlı IGDB kimlik bilgisi yok/);

  // Invalid character rejected before sending
  idInput.value = 'bad id!';
  secretInput.value = 'valid_secret-1';
  await submit(igdb);
  assert.equal(f.writes().length, 0);
  assert.match(igdb.textContent, /yalnız harf, rakam, alt çizgi veya tire/);

  // Valid save sends credentials, wipes inputs and updates configured state
  byId(igdb, 'media-igdb').checked = true;
  idInput.value = 'client_id_123';
  secretInput.value = 'client_secret-456';
  await submit(igdb);
  assert.deepEqual(f.writes()[0].body, {
    tmdb_enabled: true,
    music_enabled: false,
    user_agent: '',
    igdb_enabled: true,
    igdb_client_id: 'client_id_123',
    igdb_client_secret: 'client_secret-456',
  });
  assert.equal(f.writes()[0].ref.igdb_client_id, undefined);
  assert.equal(f.writes()[0].ref.igdb_client_secret, undefined);
  assert.equal(idInput.value, '');
  assert.equal(secretInput.value, '');
  assert.doesNotMatch(igdb.textContent, /client_id_123|client_secret-456/);
  assert.match(igdb.textContent, /IGDB kimlik bilgileri kayıtlı/);
  assert.match(auto.textContent, /Açık; ilk tur kısa süre içinde çalışır/);

  // Test always sends {} to /v1/media/igdb/test and wipes draft inputs
  idInput.value = 'unsaved-id';
  secretInput.value = 'unsaved-secret';
  await click(igdb, 'Kaydedilmiş bağlantıyı dene');
  assert.deepEqual(f.writes().at(-1).path, '/v1/media/igdb/test');
  assert.deepEqual(f.writes().at(-1).body, {});
  assert.equal(idInput.value, '');
  assert.equal(secretInput.value, '');
  assert.match(igdb.textContent, /Kayıtlı IGDB kimlik bilgileri çalışıyor/);

  // Unauthorized test reason yields explicit message
  f.state.hook = () => ({ ok: false, reason: 'unauthorized' });
  await click(igdb, 'Kaydedilmiş bağlantıyı dene');
  assert.match(igdb.textContent, /IGDB kimlik bilgileri reddedildi/);
  f.state.hook = null;

  // Manual game preview lists only games and renders metadata + cover
  await click(igdb, 'Son oyunları listele');
  const sel = byId(igdb, 'media-event-igdb');
  assert.match(sel.textContent, /Chrono Trigger/);
  assert.doesNotMatch(sel.textContent, /Fixture film|Fixture parça/);
  sel.value = game.id;
  sel.handlers.change();
  await click(igdb, 'Seçili olayı zenginleştir');
  assert.match(igdb.textContent, /Oyun metadata hazır/);
  assert.match(igdb.textContent, /1995 · Square/);
  assert.match(igdb.textContent, /RPG/);
  assert.match(igdb.textContent, /Data provided by IGDB\./);
  const img = descendants(igdb).find(item => item.tag === 'img');
  assert.equal(img.attrs.alt, 'Seçili oyunun kapağı');

  // Delete credentials requires confirmation and leaves cached covers untouched
  await click(igdb, 'IGDB kimlik bilgilerini sil');
  assert.match(f.dialog().textContent, /Önbellekteki oyun kapakları ve metadata silinmez/);
  await click(f.dialog(), 'Vazgeç');
  assert.equal(f.writes().filter(c => c.method === 'DELETE').length, 0);
  await click(igdb, 'IGDB kimlik bilgilerini sil');
  await click(f.dialog(), 'Kimlik bilgilerini sil');
  assert.equal(f.writes().at(-1).path, '/v1/media/igdb/credentials');
  assert.equal(f.writes().at(-1).method, 'DELETE');
  assert.equal(byId(igdb, 'media-igdb').checked, false);
  assert.match(igdb.textContent, /Kayıtlı IGDB kimlik bilgisi yok/);
});
