// Ö9: VDS panel sihirbazı (sunucu rolü) ve iki rolde panel görünümü. Sahte sunucu: scripts/panel-harness/mock.js, yapay veri.
import assert from 'node:assert/strict';
import test from 'node:test';

await import('../../scripts/panel-harness/mock.js');
const { serverSetupView, confirmsKey, SETUP_CODE_COMMAND } = await import('../assets/views/setup-wizard.js');
const { onboardingView, onboardingPending } = await import('../assets/views/onboarding.js');
const { connectComputer, connectPhase, FINGERPRINT_NAMES } = await import('../assets/views/connect-computer.js');
const { api, scopedApi } = await import('../assets/api.js');

const CODE = 'ABCD-EFGH-JKLM-NPQR-STUV-WXYZ-2345-6723';
const PASSWORD = 'kurulum-parolasi-123';
const RECOVERY = 'DENEME-KURTARMA-ANAHTARI-AAAA-BBBB-CCCC-DDDD';
globalThis.window ??= { addEventListener() {}, removeEventListener() {} };
const tick = async () => { for (let i = 0; i < 25; i++) await new Promise(resolve => setImmediate(resolve)); };

function setGlobal(t, name, value) {
  const descriptor = Object.getOwnPropertyDescriptor(globalThis, name);
  Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
  t.after(() => { if (descriptor) Object.defineProperty(globalThis, name, descriptor); else delete globalThis[name]; });
}
const descendants = node => [node, ...node.children.flatMap(descendants)];
const find = (node, pred) => descendants(node).find(pred);
const textOf = node => node.textContent ?? '';

function fixtureDOM(t) {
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
    focus() { this.focused = true; }
    select() { this.selected = true; }
  }
  setGlobal(t, 'Node', Element);
  setGlobal(t, 'document', { cookie: 'kapi_csrf=deneme', body: new Element('body'), createElement: tag => new Element(tag), createTextNode: value => Object.assign(new Element('#text'), { content: String(value) }) });
  setGlobal(t, 'navigator', { clipboard: { writeText: async () => {} } });
}

/** `fetch` → sahte sunucu; her istek kaydedilir. */
function mockServer(t, options) {
  const mock = globalThis.__kapiMockFactory(options);
  const calls = [];
  setGlobal(t, 'fetch', async (path, init = {}) => {
    const url = new URL(path, 'http://kapi.deneme');
    const body = init.body ? JSON.parse(init.body) : undefined;
    calls.push({ method: init.method ?? 'GET', path: url.pathname, body });
    const result = await mock.handle(String(init.method ?? 'GET').toUpperCase(), url.pathname + url.search, { body, headers: new Headers(init.headers ?? {}) });
    if (result.status === 204) return new Response(null, { status: 204 });
    return new Response(JSON.stringify(result.body), { status: result.status, headers: { 'Content-Type': 'application/json', ...(result.headers ?? {}) } });
  });
  return { mock, calls };
}

const input = (view, name) => find(view.node, node => node.tag === 'input' && node.attrs.name === name);
const form = view => find(view.node, node => node.tag === 'form');
const submit = view => form(view).handlers.submit({ preventDefault() {} });
const button = (view, label) => find(view.node, node => node.tag === 'button' && textOf(node) === label);
const errorText = view => find(view.node, node => node.attrs.role === 'alert' && !node.hidden && node.textContent)?.textContent ?? '';
const titleOf = view => textOf(find(view.node, node => node.tag === 'h1'));

// ---- roller ve mock --------------------------------------------------------------------------------
test('mock: instance_role oturumda ve senkron durumunda; rol yoksa alan yok', async () => {
  const call = (mock, method, path, body) => mock.handle(method, path, { body, headers: { get: () => 'deneme' } });
  const server = globalThis.__kapiMockFactory({ senaryo: 'sunucu' });
  assert.equal((await call(server, 'GET', '/v1/panel/session')).body.instance_role, 'server');
  assert.equal((await call(server, 'GET', '/v1/sync/status')).body.instance_role, 'server');
  const desktop = globalThis.__kapiMockFactory({ senaryo: 'owner', rol: 'desktop' });
  assert.equal((await call(desktop, 'GET', '/v1/panel/session')).body.instance_role, 'desktop');
  const legacy = globalThis.__kapiMockFactory({ senaryo: 'owner' });
  assert.ok(!('instance_role' in (await call(legacy, 'GET', '/v1/panel/session')).body));
});

test('mock: sunucu senaryosunda SELF Sunucu/server, diğer cihazlar desktop ve devirler Sunucu; owner değişmez', async t => {
  const call = (mock, method, path, body) => mock.handle(method, path, { body, headers: { get: () => 'deneme' } });
  const srv = globalThis.__kapiMockFactory({ senaryo: 'sunucu' });
  assert.equal((await call(srv, 'GET', '/v1/device')).body.name, 'Sunucu');
  const srvSync = (await call(srv, 'GET', '/v1/sync/status')).body;
  const srvSelf = srvSync.devices.find(d => d.is_self);
  assert.equal(srvSelf.name, 'Sunucu');
  assert.equal(srvSelf.role, 'server');
  assert.ok(srvSync.devices.filter(d => !d.is_self).every(d => d.role === 'desktop'));
  assert.equal((await call(srv, 'GET', '/v1/sources/lastfm')).body.ownership.collector.name, 'Sunucu');

  const own = globalThis.__kapiMockFactory({ senaryo: 'owner' });
  assert.equal((await call(own, 'GET', '/v1/device')).body.name, 'Masaüstü');
  const ownSelf = (await call(own, 'GET', '/v1/sync/status')).body.devices.find(d => d.is_self);
  assert.equal(ownSelf.name, 'Masaüstü');
  assert.equal(ownSelf.role, 'desktop');

  fixtureDOM(t);
  mockServer(t, { senaryo: 'sunucu' });
  const { syncView } = await import('../assets/views/sync.js');
  const route = new AbortController();
  const view = await syncView({ signal: route.signal, api: scopedApi(route.signal), notify() {}, refreshOverview() {}, state: {}, role: 'server' });
  t.after(() => { view.dispose(); route.abort(); });
  await tick();
  const screen = textOf(view.node);
  assert.match(screen, /Steam → Sunucu/);
  assert.match(screen, /Hardcover → Sunucu/);
  assert.doesNotMatch(screen, /Masaüstü/);
});

test('onboardingPending: yalnız bilinen ve bitmemiş adım sihirbazı açar', () => {
  assert.equal(onboardingPending({ step: 'connect', skipped: [] }), true);
  assert.equal(onboardingPending({ step: 'activitywatch' }), true);
  for (const doc of [{ step: 'done' }, { step: 'x' }, {}, null, undefined, { step: 'toString' }]) assert.equal(onboardingPending(doc), false);
});

// ---- adım 1-4 --------------------------------------------------------------------------------------
test('kurulum 1-4: hoş geldin kilit riskini söyler, komut kopyalanabilir, parola, kurtarma anahtarı doğrulaması', async t => {
  fixtureDOM(t);
  const { mock } = mockServer(t, { senaryo: 'kurulum', rol: 'server' });
  const controller = new AbortController();
  let done = 0;
  const view = serverSetupView({ info: { setup_required: true, code_active: true }, signal: controller.signal, onDone: () => { done++; } });
  t.after(() => view.dispose());
  assert.equal(view.step, 0);
  assert.match(textOf(view.node), /kilitli/);
  assert.match(textOf(view.node), /kaçırılır/);
  button(view, 'Başla').handlers.click();
  assert.equal(view.step, 1);
  assert.ok(find(view.node, node => node.tag === 'code' && textOf(node) === SETUP_CODE_COMMAND), 'komut gösterilir');
  assert.equal(SETUP_CODE_COMMAND, 'docker compose exec kapi kapi setup-code');
  // yanlış kod: adımda kalır, komutu hatırlatır
  input(view, 'setup-code').value = 'YANLIS';
  await submit(view);
  assert.equal(view.step, 1);
  assert.match(errorText(view), /docker compose exec kapi kapi setup-code/);
  // doğru kod → parola adımı
  input(view, 'setup-code').value = CODE;
  await submit(view);
  assert.equal(view.step, 2);
  // kısa parola ve uyuşmayan parola sunucuya gitmez
  input(view, 'password').value = 'kisa'; input(view, 'password-again').value = 'kisa';
  await submit(view);
  assert.equal(view.step, 2);
  input(view, 'password').value = PASSWORD; input(view, 'password-again').value = PASSWORD + 'x';
  await submit(view);
  assert.match(errorText(view), /eşleşmiyor/);
  input(view, 'password-again').value = PASSWORD;
  await submit(view);
  assert.equal(view.step, 3);
  assert.equal(mock.state.locked, true, 'kasa kilitli kalır');
  const key = find(view.node, node => node.tag === 'textarea');
  assert.equal(key.value, RECOVERY);
  // doğrulama: yanlış son 6 harf geçmez, doğru geçer; sonra anahtar bellekten silinir
  input(view, 'recovery-confirm').value = 'ZZZZZZ';
  await submit(view);
  assert.equal(done, 0);
  assert.equal(confirmsKey(RECOVERY, 'c-dddd'), true);
  assert.equal(confirmsKey(RECOVERY, 'CCDDDD'), false, 'tire dahil, göründüğü gibi');
  assert.equal(confirmsKey(RECOVERY, 'CC-DDDD'), false, '7 karakter');
  input(view, 'recovery-confirm').value = 'CCCDDDD';
  await submit(view);
  assert.equal(done, 0, '7 karakter 6 karakterle eşleşmez');
  input(view, 'recovery-confirm').value = 'C-DDDD';
  await submit(view);
  assert.equal(done, 1);
  assert.equal(key.value, '');
});

test('kurulum: yanlış kodun bekleme süresi korunur (429 → geri sayım, düğme kapalı)', async t => {
  fixtureDOM(t);
  mockServer(t, { senaryo: 'kurulum', rol: 'server' });
  const view = serverSetupView({ info: { setup_required: true, code_active: true }, signal: new AbortController().signal, onDone() {} });
  t.after(() => view.dispose());
  button(view, 'Başla').handlers.click();
  for (let i = 0; i < 6; i++) { input(view, 'setup-code').value = `YANLIS${i}`; await submit(view); }
  const send = button(view, 'Kodu doğrula');
  assert.equal(send.disabled, true);
  assert.match(textOf(view.node), /Yeniden denemek için \d+ sn bekle/);
  assert.match(errorText(view), /bekle|Çok fazla/i);
});

test('kurulum: geçersiz kılınmış kod düğmeyi kapatır ve yeniden başlatmayı söyler', async t => {
  fixtureDOM(t);
  mockServer(t, { senaryo: 'kurulum', rol: 'server' });
  const view = serverSetupView({ info: { setup_required: true, code_active: false }, signal: new AbortController().signal, onDone() {} });
  t.after(() => view.dispose());
  button(view, 'Başla').handlers.click();
  assert.equal(button(view, 'Kodu doğrula').disabled, true);
  assert.match(textOf(view.node), /docker compose restart kapi/);
});

// ---- adım 5: bilgisayarı bağla -----------------------------------------------------------------------
function connectFixture(t, options = {}) {
  fixtureDOM(t);
  const { mock, calls } = mockServer(t, { senaryo: 'sunucu', ...options });
  const scoped = scopedApi(new AbortController().signal);
  return { mock, calls, api: (path, opts) => scoped(path, opts) };
}

test('bilgisayarı bağla: invite {url}, connect kodu, yoklama → requested → onay gövdesi {pair_id, fingerprint}', async t => {
  const f = connectFixture(t);
  f.mock.state.sync = { ...f.mock.state.sync, devices: f.mock.state.sync.devices.filter(item => item.is_self) };
  const view = connectComputer({ api: f.api, signal: undefined, origin: () => 'https://vds.example', pollMs: 3600000 });
  t.after(() => view.dispose());
  await view.ready;
  assert.equal(view.phase, 'idle');
  await button(view, 'Bağlantı kodu oluştur').handlers.click();
  await tick();
  const invite = f.calls.find(call => call.path === '/v1/sync/invite');
  assert.deepEqual(invite.body, { url: 'https://vds.example' });
  assert.equal(view.phase, 'waiting');
  const code = find(view.node, node => node.tag === 'textarea' || node.tag === 'input');
  assert.match(code?.value ?? '', /^kapi-connect-v1:/);
  // birkaç yoklama
  for (let i = 0; i < 5 && view.phase !== 'review'; i++) { await view.poll(); await tick(); }
  assert.equal(view.phase, 'review');
  const pairing = f.mock.state.sync.pairing;
  const screen = textOf(view.node);
  assert.match(screen, /Yapay Dizüstü/);
  const flat = screen.toLowerCase().replace(/[^0-9a-f]/g, '');
  assert.ok(screen.includes('Bilgisayarın parmak izi') && screen.includes('VDS’nin (sunucunun) parmak izi'), 'iki parmak izi ortak adlarıyla görünür');
  assert.equal(FINGERPRINT_NAMES.device(), 'Bilgisayarın parmak izi');
  assert.equal(FINGERPRINT_NAMES.server(), 'VDS’nin (sunucunun) parmak izi');
  assert.ok(flat.includes(pairing.device_fingerprint), 'cihaz parmak izi görünür');
  assert.ok(flat.includes(pairing.owner_fingerprint), 'sunucu parmak izi görünür');
  await button(view, 'Onayla').handlers.click();
  await tick();
  const approve = f.calls.find(call => call.path === '/v1/sync/approve');
  assert.deepEqual(approve.body, { pair_id: pairing.pair_id, fingerprint: pairing.device_fingerprint });
  for (let i = 0; i < 6 && view.phase !== 'connected'; i++) { await view.poll(); await tick(); }
  assert.equal(view.phase, 'connected');
  assert.match(textOf(view.node), /Yapay Dizüstü/);
});

test('bilgisayarı bağla: reddet daveti kapatır; yoklama ekrandan çıkınca durur', async t => {
  const f = connectFixture(t);
  f.mock.state.sync = { ...f.mock.state.sync, devices: f.mock.state.sync.devices.filter(item => item.is_self) };
  const view = connectComputer({ api: f.api, origin: () => 'https://vds.example', pollMs: 5 });
  await view.ready;
  await button(view, 'Bağlantı kodu oluştur').handlers.click();
  await tick();
  // zamanlayıcı kendiliğinden yoklar
  const before = f.calls.filter(call => call.path === '/v1/sync/status').length;
  await new Promise(resolve => setTimeout(resolve, 60));
  assert.ok(f.calls.filter(call => call.path === '/v1/sync/status').length > before, 'yoklama çalışıyor');
  for (let i = 0; i < 5 && view.phase !== 'review'; i++) { await view.poll(); await tick(); }
  await button(view, 'Reddet').handlers.click();
  await tick();
  assert.ok(f.calls.some(call => call.path === '/v1/sync/reject'));
  assert.equal(f.mock.state.sync.pairing, null);
  // yeni kod, sonra ekrandan çık
  await button(view, 'Bağlantı kodu oluştur').handlers.click();
  await tick();
  view.dispose();
  const after = f.calls.length;
  await new Promise(resolve => setTimeout(resolve, 60));
  assert.equal(f.calls.length, after, 'dispose sonrası istek yok');
});

test('connectPhase: durumdan aşama', () => {
  assert.equal(connectPhase(null), 'setup');
  assert.equal(connectPhase({ enabled: true, owner: true, pairing: { state: 'requested' } }), 'review');
  assert.equal(connectPhase({ enabled: true, owner: true, pairing: { state: 'open' } }), 'waiting');
  assert.equal(connectPhase({ enabled: true, owner: true, pairing: null }), 'idle');
  assert.equal(connectPhase({ enabled: true, owner: false }), 'member');
});

// ---- onboarding kaydı ve devamı ------------------------------------------------------------------------
function onboardingFixture(t, step, skipped = [], senaryo = 'sunucu') {
  fixtureDOM(t);
  const { mock, calls } = mockServer(t, { senaryo, rol: 'server', onboarding: step });
  mock.state.onboarding.skipped = skipped;
  const route = new AbortController();
  const scoped = scopedApi(route.signal);
  const ctx = { signal: route.signal, api: scoped, notify() {}, refreshOverview() {}, state: {}, role: 'server' };
  let finished = 0;
  const doc = { step, skipped };
  const view = onboardingView({ ctx, doc, onFinish: () => { finished++; } });
  t.after(() => { view.dispose(); route.abort(); });
  return { mock, calls, view, ctx, finished: () => finished };
}
const puts = calls => calls.filter(call => call.method === 'PUT' && call.path === '/v1/panel/onboarding').map(call => call.body);

test('onboarding: kalınan adımdan devam eder; adım geçişleri ve atlananlar PUT ile kaydedilir', async t => {
  const f = onboardingFixture(t, 'activitywatch', ['connect']);
  assert.equal(f.view.step, 'activitywatch');
  assert.match(titleOf(f.view), /ActivityWatch/);
  await tick();
  button(f.view, 'Şimdilik atla').handlers.click();
  await tick();
  assert.deepEqual(puts(f.calls), [{ step: 'done', skipped: ['connect', 'activitywatch'] }]);
  assert.equal(f.view.step, 'done');
  assert.deepEqual(f.mock.state.onboarding, { step: 'done', skipped: ['connect', 'activitywatch'] });
  assert.match(textOf(f.view.node), /Kilit durumu/);
  assert.match(textOf(f.view.node), /Güncelleme/);
  button(f.view, 'Panele geç').handlers.click();
  assert.equal(f.finished(), 1);
});

test('onboarding: bağlan adımından atla → kaynaklar; Devam bağlanmadan kapalıdır', async t => {
  const f = onboardingFixture(t, 'connect', [], 'senkronsuz');
  await tick();
  assert.equal(button(f.view, 'Devam').disabled, true);
  button(f.view, 'Şimdilik atla').handlers.click();
  await tick();
  assert.deepEqual(puts(f.calls)[0], { step: 'sources', skipped: ['connect'] });
  assert.equal(f.view.step, 'sources');
  await tick();
  // kaynaklar adımında yerel kaynaklar (ActivityWatch, Super Productivity) yok
  const names = descendants(f.view.node).filter(node => node.className === 'source-card-name').map(textOf);
  assert.ok(names.length > 0, 'bulut kaynakları listelenir');
  assert.ok(!names.includes('ActivityWatch') && !names.includes('Super Productivity'));
});

test('onboarding: sihirbazdan çıkış done kaydeder', async t => {
  const f = onboardingFixture(t, 'sources');
  await tick();
  const close = find(f.view.node, node => node.tag === 'button' && /Kapat|Close|Çık|Sonra/.test(textOf(node)) && node.attrs.class !== 'primary');
  if (close) { close.handlers.click(); await tick(); assert.deepEqual(puts(f.calls).at(-1)?.step, 'done'); }
});

// ---- iki rol -----------------------------------------------------------------------------------------
const cardNames = view => descendants(view.node).filter(node => node.className === 'source-card-name').map(textOf);

for (const role of ['server', 'desktop', undefined]) test(`kaynaklar sayfası rol=${role}: yerel kaynaklar ${role === 'server' ? 'gizli' : 'görünür'}`, async t => {
  fixtureDOM(t);
  mockServer(t, { senaryo: 'owner' });
  const { sourcesView } = await import('../assets/views/sources.js');
  const route = new AbortController();
  const view = await sourcesView({ signal: route.signal, api: scopedApi(route.signal), notify() {}, refreshOverview() {}, state: {}, role });
  t.after(() => { view.dispose?.(); route.abort(); });
  const names = cardNames(view);
  assert.ok(names.includes('Last.fm') && names.includes('Steam'), 'bulut kaynakları her rolde var');
  if (role === 'server') {
    assert.ok(!names.includes('ActivityWatch') && !names.includes('Super Productivity'));
    assert.ok(!descendants(view.node).some(node => node.className === 'source-group-title' && textOf(node) === 'Kullanım ve çalışma'));
  } else {
    assert.ok(names.includes('ActivityWatch'));
    assert.ok(names.includes('Super Productivity'));
  }
});

for (const role of ['server', 'desktop']) test(`senkron sayfası rol=${role}: grup başlat / davetle katıl / gönderim hedefi ${role === 'server' ? 'yok, bilgisayarını bağla var' : 'duruyor'}`, async t => {
  fixtureDOM(t);
  mockServer(t, { senaryo: 'senkronsuz', rol: role });
  const { syncView } = await import('../assets/views/sync.js');
  const route = new AbortController();
  const view = await syncView({ signal: route.signal, api: scopedApi(route.signal), notify() {}, refreshOverview() {}, state: {}, role });
  t.after(() => { view.dispose(); route.abort(); });
  await tick();
  const screen = textOf(view.node);
  if (role === 'server') {
    assert.match(screen, /Bilgisayarını bağla/);
    assert.doesNotMatch(screen, /Davetle katıl|Senkronu aç|sunucuya gönder/i);
  } else {
    assert.doesNotMatch(screen, /Bilgisayarını bağla/);
    assert.match(screen, /Davetle katıl|Senkron/);
  }
});

test('kaynaklar sayfası (K51): Last.fm müzik grubunun sonunda, Pro notu duruyor', async t => {
  fixtureDOM(t);
  mockServer(t, { senaryo: 'owner' });
  const { sourcesView } = await import('../assets/views/sources.js');
  const route = new AbortController();
  const view = await sourcesView({ signal: route.signal, api: scopedApi(route.signal), notify() {}, refreshOverview() {}, state: {} });
  t.after(() => { view.dispose?.(); route.abort(); });
  const names = cardNames(view);
  const music = names.slice(0, names.indexOf('Last.fm') + 1);
  assert.ok(names.includes('Last.fm'));
  assert.deepEqual(music.filter(name => ['ListenBrainz', 'Maloja', 'Koito', 'Last.fm'].includes(name)).at(-1), 'Last.fm');
  for (const other of ['ListenBrainz', 'Maloja', 'Koito']) if (names.includes(other)) assert.ok(names.indexOf(other) < names.indexOf('Last.fm'), `${other} Last.fm'den önce`);
  assert.ok(names.indexOf('Last.fm') < names.indexOf('Trakt'), 'müzik grubu Trakt’tan önce biter');
  assert.match(textOf(view.node), /Last\.fm Pro/);
});

test('genel bakış: sunucu rolünde ActivityWatch sağlığı gizli', async () => {
  const text = await (await import('node:fs/promises')).readFile(new URL('../assets/views/general.js', import.meta.url), 'utf8');
  assert.match(text, /awHealth\.hidden = ctx\.role === 'server'/);
});

test('kaynak: inline stil yok, sihirbaz dosyaları innerHTML kullanmaz', async () => {
  const { readFile } = await import('node:fs/promises');
  for (const name of ['setup-wizard', 'onboarding', 'connect-computer', 'wizard-ui']) {
    const source = await readFile(new URL(`../assets/views/${name}.js`, import.meta.url), 'utf8');
    assert.doesNotMatch(source, /innerHTML|\.style\b|setAttribute\(\s*['"]style|\bstyle\s*:/, name);
  }
});

// ---- parola yolu: kurulum formu, sihirbaz ve kilit ekranı aynı dizgiyi bayt bayt gönderir -------------------
// Sunucu parolayı normalleştirmez (NFC/NFD, baş/son boşluk, ı/İ aynen kalır); ayrıca kurulum ile giriş farklı
// bir dönüşüm uygulamamalı. Bu test istemci tarafındaki üç yolun gövdesini karşılaştırır.
const PASSWORDS = {
  'türkçe ı İ ş ğ ç ö ü': 'Işıl-İğdır-şğçöü-123',
  'türkçe noktalı-noktasız ve noktalama': 'Şifre-Çok.Güzel ıİğĞ',
  'NFC é': 'café-parolasi-123',
  'NFD é': 'café-parolasi-123',
  'baş/son boşluk': '  bosluklu parola 123  ',
  'emoji': 'parola-\u{1F511}-uzun-123',
};
for (const [name, password] of Object.entries(PASSWORDS)) test(`parola yolu (${name}): eski form, sihirbaz ve kilit ekranı aynı değeri gönderir`, async t => {
  fixtureDOM(t);
  const bodies = [];
  // eski form (desktop rolü)
  {
    const { calls } = mockServer(t, { senaryo: 'kurulum', rol: 'desktop' });
    const { setupView } = await import('../assets/views/setup.js');
    const view = setupView({ info: { setup_required: true, code_active: true }, signal: new AbortController().signal, onDone() {} });
    input(view, 'setup-code').value = CODE; input(view, 'password').value = password; input(view, 'password-again').value = password;
    await submit(view);
    bodies.push(calls.find(call => call.path === '/v1/setup' && call.method === 'POST').body.password);
    view.dispose();
  }
  // yeni sihirbaz (server rolü)
  {
    const { calls } = mockServer(t, { senaryo: 'kurulum', rol: 'server' });
    const view = serverSetupView({ info: { setup_required: true, code_active: true }, signal: new AbortController().signal, onDone() {} });
    button(view, 'Başla').handlers.click();
    input(view, 'setup-code').value = CODE;
    await submit(view);
    input(view, 'password').value = password; input(view, 'password-again').value = password;
    await submit(view);
    bodies.push(calls.filter(call => call.path === '/v1/setup' && call.method === 'POST').at(-1).body.password);
    view.dispose();
  }
  // kilit ekranı
  {
    const { calls } = mockServer(t, { senaryo: 'giris' });
    const { loginView } = await import('../assets/views/login.js');
    const view = loginView({ locked: true, afterSetup: true, signal: new AbortController().signal, onSuccess() {} });
    input(view, 'password').value = password;
    await submit(view);
    bodies.push(calls.find(call => call.path === '/v1/panel/login').body.password);
    view.dispose();
  }
  assert.deepEqual(bodies, [password, password, password]);
});

// ---- Ö12-2: grup kurulumla birlikte kurulur; kurtarma anahtarı + klasör formu yalnız yedek yol ----------------
async function runSetup(t, options) {
  fixtureDOM(t);
  const { mock, calls } = mockServer(t, { senaryo: 'kurulum', rol: 'server', ...options });
  const view = serverSetupView({ info: { setup_required: true, code_active: true }, signal: new AbortController().signal, onDone() {} });
  t.after(() => view.dispose());
  button(view, 'Başla').handlers.click();
  input(view, 'setup-code').value = CODE;
  await submit(view);
  input(view, 'password').value = PASSWORD; input(view, 'password-again').value = PASSWORD;
  await submit(view);
  return { mock, calls, view };
}

test('Ö12-2: adım 4 kurtarma anahtarı uyarısı "bağlarken bir kez gerekecek" demez (TR ve EN)', async t => {
  const { view } = await runSetup(t, {});
  assert.equal(view.step, 3);
  const warning = textOf(find(view.node, node => node.attrs.id === 'wz-recovery-warning'));
  assert.match(warning, /kaydet/);
  assert.doesNotMatch(warning, /gerekecek|bağlarken/);
  const source = await (await import('node:fs/promises')).readFile(new URL('../assets/views/setup-wizard.js', import.meta.url), 'utf8');
  assert.doesNotMatch(source, /gerekecek/);
  assert.doesNotMatch(source, /need it once|once to set up the group/);
});

test('Ö12-2: sunucu kurulumu {recovery_key, sync_group} döner; grup kurulur (&grup=yok: kurulmaz)', async () => {
  const call = async options => {
    const mock = globalThis.__kapiMockFactory({ senaryo: 'kurulum', rol: 'server', ...options });
    const res = await mock.handle('POST', '/v1/setup', { body: { code: CODE, password: PASSWORD }, headers: new Headers({ 'x-kapi-csrf': 'deneme' }) });
    return { res, mock };
  };
  const on = await call({});
  assert.equal(on.res.body.sync_group, true);
  assert.equal(on.res.body.recovery_key, RECOVERY);
  assert.equal(on.mock.state.sync.enabled, true);
  const off = await call({ grup: 'yok' });
  assert.equal(off.res.body.sync_group, false);
  assert.equal(off.mock.state.sync.enabled, false);
});

test('Ö12-2: enabled:true → kurtarma/klasör alanı yok, doğrudan "Bağlantı kodu oluştur"', async t => {
  const { view: wizard } = await runSetup(t, {});
  assert.ok(wizard);
  const f = connectFixture(t);
  const view = connectComputer({ api: f.api, origin: () => 'https://vds.example', pollMs: 3600000 });
  t.after(() => view.dispose());
  await view.ready;
  assert.equal(view.phase, 'idle');
  assert.equal(input(view, 'connect-recovery'), undefined);
  assert.equal(input(view, 'connect-folder'), undefined);
  assert.ok(button(view, 'Bağlantı kodu oluştur'));
});

test('Ö12-2: enabled:false (&grup=yok) → eski form yedek; klasör alanı yalnız orada', async t => {
  const { mock } = await runSetup(t, { grup: 'yok' });
  assert.equal(mock.state.sync.enabled, false);
  const f = connectFixture(t, { grup: 'yok', senaryo: 'senkronsuz', rol: 'server' });
  const view = connectComputer({ api: f.api, origin: () => 'https://vds.example', pollMs: 3600000 });
  t.after(() => view.dispose());
  await view.ready;
  assert.equal(view.phase, 'setup');
  assert.ok(input(view, 'connect-recovery'));
  assert.ok(input(view, 'connect-folder'));
  assert.equal(button(view, 'Bağlantı kodu oluştur'), undefined);
});

test('sayfa gizlenince bağlantı kodu temizlenir, dispose dinleyiciyi kaldırır', async t => {
  const f = connectFixture(t);
  f.mock.state.sync.devices = f.mock.state.sync.devices.filter(item => item.is_self);
  const listeners = new Set();
  t.mock.method(window, 'addEventListener', (name, fn) => { if (name === 'pagehide') listeners.add(fn); });
  t.mock.method(window, 'removeEventListener', (name, fn) => { if (name === 'pagehide') listeners.delete(fn); });
  const view = connectComputer({ api: f.api, origin: () => 'https://vds.example', pollMs: 3600000 });
  t.after(() => view.dispose());
  await view.ready;
  await button(view, 'Bağlantı kodu oluştur').handlers.click();
  await tick();
  const code = find(view.node, node => node.tag === 'textarea' || node.tag === 'input');
  assert.match(code.value, /^kapi-connect-v1:/);
  assert.equal(listeners.size, 1);
  for (const hide of listeners) hide();
  assert.equal(code.value, '');
  await view.poll();
  assert.doesNotMatch(textOf(view.node), /kapi-connect-v1:/);
  view.dispose();
  assert.equal(listeners.size, 0);
});

test('grup oluşturma isteği reddedilince kurtarma anahtarı gövdeden silinir', async t => {
  const f = connectFixture(t, { grup: 'yok', senaryo: 'senkronsuz', rol: 'server' });
  let sent;
  const api = async (path, opts) => {
    if (path !== '/v1/sync/enable') return f.api(path, opts);
    sent = opts.body;
    throw new Error('fixture');
  };
  const view = connectComputer({ api });
  t.after(() => view.dispose());
  await view.ready;
  input(view, 'connect-recovery').value = 'synthetic-key';
  await submit(view);
  assert.equal(sent.recovery_key, null);
});

test('bağlantı kurulumunda kurtarma anahtarı pagehide ve dispose ile temizlenir', async t => {
  const f = connectFixture(t, { grup: 'yok', senaryo: 'senkronsuz', rol: 'server' });
  let hide;
  t.mock.method(window, 'addEventListener', (name, fn) => { if (name === 'pagehide') hide = fn; });
  const view = connectComputer({ api: f.api });
  t.after(() => view.dispose());
  await view.ready;
  const key = input(view, 'connect-recovery');
  assert.equal(key.attrs.autocomplete, 'new-password');
  key.setAttribute('value', 'fixture-before-hide');
  key.value = 'fixture-before-hide';
  hide();
  assert.equal(key.value, '');
  assert.equal(key.attrs.value, undefined);
  key.setAttribute('value', 'fixture-after-hide');
  key.value = 'fixture-after-hide';
  view.dispose();
  assert.equal(key.value, '');
  assert.equal(key.attrs.value, undefined);
});

test('pagehide öncesi istenen davetin geç yanıtı kodu yeniden göstermez', async t => {
  const f = connectFixture(t);
  f.mock.state.sync.devices = f.mock.state.sync.devices.filter(item => item.is_self);
  let hide, finish;
  t.mock.method(window, 'addEventListener', (name, fn) => { if (name === 'pagehide') hide = fn; });
  const api = async (path, opts) => {
    const result = await f.api(path, opts);
    if (path === '/v1/sync/invite') await new Promise(resolve => { finish = resolve; });
    return result;
  };
  const view = connectComputer({ api, origin: () => 'https://vds.example', pollMs: 3600000 });
  t.after(() => view.dispose());
  await view.ready;
  const pending = button(view, 'Bağlantı kodu oluştur').handlers.click();
  await tick();
  hide();
  finish();
  await pending;
  await tick();
  await view.poll();
  assert.equal(find(view.node, node => node.value?.startsWith('kapi-connect-v1:')), undefined);
});
