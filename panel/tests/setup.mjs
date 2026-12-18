// İlk kurulum ekranı (6.9): sahte /v1/setup (scripts/panel-harness/mock.js, senaryo `kurulum`), yapay veri.
import assert from 'node:assert/strict';
import test from 'node:test';
import { readFile } from 'node:fs/promises';

await import('../../scripts/panel-harness/mock.js');
const { setupView } = await import('../assets/views/setup.js');
const { api, onSetupRequired } = await import('../assets/api.js');

const CODE = 'ABCD-EFGH-JKLM-NPQR-STUV-WXYZ-2345-6723';
const PASSWORD = 'kurulum-parolasi-123';
const headers = { get: () => 'deneme' };

function setGlobal(t, name, value) {
  const descriptor = Object.getOwnPropertyDescriptor(globalThis, name);
  Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
  t.after(() => {
    if (descriptor) Object.defineProperty(globalThis, name, descriptor);
    else delete globalThis[name];
  });
}

const descendants = node => [node, ...node.children.flatMap(descendants)];
const find = (node, test) => descendants(node).find(test);

function fixtureDOM(t) {
  class Element {
    constructor(tag) { this.tag = tag; this.children = []; this.attrs = {}; this.handlers = {}; this.value = ''; this.checked = false; this.hidden = false; this.disabled = false; this.isConnected = true; }
    setAttribute(name, value) { this.attrs[name] = value; if (['id', 'value', 'placeholder'].includes(name)) this[name] = value; }
    removeAttribute(name) { delete this.attrs[name]; }
    addEventListener(name, handler) { this.handlers[name] = handler; }
    append(...children) { for (const child of children) { child.parent = this; this.children.push(child); } }
    replaceChildren(...children) { this.children = []; this.append(...children); }
    get textContent() { return this.content ?? this.children.map(child => child.textContent).join(''); }
    set textContent(value) { this.children = []; this.content = value; }
    focus() { this.focused = true; }
    select() { this.selected = true; }
  }
  setGlobal(t, 'Node', Element);
  setGlobal(t, 'document', { cookie: 'kapi_csrf=deneme', body: new Element('body'), createElement: tag => new Element(tag), createTextNode: value => Object.assign(new Element('#text'), { content: String(value) }) });
}

/** `fetch` → sahte sunucu; her istek kaydedilir. */
function mockServer(t, scenario = 'kurulum') {
  const mock = globalThis.__kapiMockFactory({ senaryo: scenario });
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
const submit = view => find(view.node, node => node.tag === 'form').handlers.submit({ preventDefault() {} });
const button = (view, label) => find(view.node, node => node.tag === 'button' && node.textContent === label);
const errorText = view => find(view.node, node => node.attrs.role === 'alert' && node.className === 'form-error' && !node.hidden && node.textContent)?.textContent ?? '';

function fill(view, values) {
  input(view, 'setup-code').value = values.code ?? CODE;
  input(view, 'password').value = values.password ?? PASSWORD;
  input(view, 'password-again').value = values.again ?? values.password ?? PASSWORD;
  input(view, 'device-name').value = values.device ?? '';
  input(view, 'timezone').value = values.zone ?? 'Europe/Istanbul';
}

test('mock: kurulum gerekli, diğer uçlar 503 SETUP_REQUIRED, başarıdan sonra kurulum yolu yok', async () => {
  const mock = globalThis.__kapiMockFactory({ senaryo: 'kurulum' });
  const call = (method, path, body) => mock.handle(method, path, { body, headers });
  let reply = await call('GET', '/v1/setup');
  assert.deepEqual(reply.body, { setup_required: true, code_active: true });
  reply = await call('GET', '/v1/panel/session');
  assert.equal(reply.status, 503);
  assert.equal(reply.body.code, 'SETUP_REQUIRED');
  assert.equal((await call('GET', '/health')).status, 200);
  reply = await call('POST', '/v1/setup', { code: 'yanlis', password: PASSWORD });
  assert.equal(reply.status, 403);
  assert.equal(reply.body.code, 'SETUP_CODE_WRONG');
  reply = await call('POST', '/v1/setup', { code: CODE.toLowerCase().replaceAll('-', ' '), password: 'kisa' });
  assert.equal(reply.body.code, 'ACCOUNT_PASSWORD_SHORT');
  reply = await call('POST', '/v1/setup', { code: CODE, password: PASSWORD });
  assert.equal(reply.status, 200);
  assert.match(reply.body.recovery_key, /^[A-Z0-9-]{20,}$/);
  assert.equal((await call('GET', '/v1/setup')).status, 404);
  assert.deepEqual((await call('GET', '/v1/panel/session')).body, { authenticated: false, locked: true });
  // kasa varken (diğer senaryolar) yol hiç yok
  const owner = globalThis.__kapiMockFactory({ senaryo: 'owner' });
  assert.equal((await owner.handle('GET', '/v1/setup', { headers })).status, 404);
});

test('mock: 5 yanlıştan sonra bekleme (429 Retry-After), 20 yanlışta kod geçersiz', async t => {
  let now = 1_000_000;
  t.mock.method(Date, 'now', () => now);
  const mock = globalThis.__kapiMockFactory({ senaryo: 'kurulum' });
  const wrong = () => mock.handle('POST', '/v1/setup', { body: { code: 'x', password: PASSWORD }, headers });
  for (let n = 0; n < 5; n++) assert.equal((await wrong()).status, 403);
  const waiting = await wrong();
  assert.equal(waiting.status, 429);
  assert.equal(waiting.headers['Retry-After'], '5');
  for (let n = 5; n < 20; n++) { now += 400_000; await wrong(); }
  assert.deepEqual((await mock.handle('GET', '/v1/setup', { headers })).body, { setup_required: true, code_active: false });
});

test('ekran: yanlış kod hatası, başarıda kurtarma anahtarı, onay kutusu olmadan devam yok', async t => {
  fixtureDOM(t);
  const { calls } = mockServer(t);
  const listeners = [];
  setGlobal(t, 'addEventListener', (name, handler) => listeners.push(['add', name, handler]));
  setGlobal(t, 'removeEventListener', (name, handler) => listeners.push(['remove', name, handler]));
  const copied = [];
  setGlobal(t, 'navigator', { clipboard: { writeText: async value => copied.push(value) } });
  let done = 0;
  const view = setupView({ info: { setup_required: true, code_active: true }, signal: new AbortController().signal, onDone: () => { done++; } });
  t.after(() => view.dispose());
  // tarayıcı saat dilimi önerilir; kurtarma bölümü gizli
  assert.ok(input(view, 'timezone').value.length > 0);
  const recovery = find(view.node, node => node.className === 'token-secret');
  assert.equal(recovery.hidden, true);

  // boş kod / kısa parola / eşleşmeyen parola istek atmaz
  fill(view, { code: '' });
  await submit(view);
  assert.match(errorText(view), /kurulum kodunu yaz/);
  fill(view, { password: 'kisa' });
  await submit(view);
  assert.match(errorText(view), /en az 12 karakter/);
  fill(view, { again: 'baska-bir-parola-1' });
  await submit(view);
  assert.match(errorText(view), /eşleşmiyor/);
  assert.equal(calls.filter(call => call.method === 'POST').length, 0);

  // yanlış kod
  fill(view, { code: 'YANLIS-KOD' });
  await submit(view);
  assert.match(errorText(view), /Kurulum kodu yanlış/);
  assert.equal(recovery.hidden, true);

  // doğru kod
  fill(view, { device: 'Sunucu' });
  await submit(view);
  const post = calls.filter(call => call.method === 'POST').at(-1);
  assert.deepEqual(post.body, { code: CODE, password: PASSWORD, device_name: 'Sunucu', timezone: 'Europe/Istanbul' });
  assert.equal(recovery.hidden, false);
  assert.equal(find(view.node, node => node.tag === 'form').hidden, true);
  const key = find(view.node, node => node.tag === 'textarea');
  assert.match(key.value, /^DENEME-KURTARMA/);
  // parola ve kod alanları temizlendi
  assert.equal(input(view, 'password').value, '');
  assert.equal(input(view, 'setup-code').value, '');
  // sayfadan ayrılma uyarısı kuruldu
  assert.ok(listeners.some(([kind, name]) => kind === 'add' && name === 'beforeunload'));

  // kopyala
  await button(view, 'Kopyala').handlers.click();
  assert.deepEqual(copied, [key.value]);

  // kaydettim onayı olmadan devam edilemez
  const proceed = button(view, 'Devam et');
  assert.equal(proceed.disabled, true);
  proceed.handlers.click();
  assert.equal(done, 0);
  const saved = find(view.node, node => node.tag === 'input' && node.attrs.type === 'checkbox');
  saved.checked = true;
  saved.handlers.change();
  assert.equal(proceed.disabled, false);
  proceed.handlers.click();
  assert.equal(done, 1);
  assert.equal(key.value, '', 'anahtar ekrandan silinir');
  assert.ok(listeners.some(([kind, name]) => kind === 'remove' && name === 'beforeunload'));
});

test('ekran: 5 yanlıştan sonra 429 geri sayımı gösterilir ve düğme kapanır; tavandan sonra form kapalıdır', async t => {
  fixtureDOM(t);
  mockServer(t);
  const view = setupView({ info: { setup_required: true, code_active: true }, signal: new AbortController().signal, onDone() {} });
  t.after(() => view.dispose());
  for (let n = 0; n < 5; n++) { fill(view, { code: 'YANLIS' }); await submit(view); }
  fill(view, { code: CODE });
  await submit(view);
  assert.match(errorText(view), /Çok fazla deneme/);
  const send = find(view.node, node => node.tag === 'button' && node.attrs.type === 'submit');
  assert.equal(send.disabled, true);
  assert.match(find(view.node, node => node.attrs.role === 'status' && /sn bekle/.test(node.textContent)).textContent, /5 sn bekle/);
  view.dispose();

  const voided = setupView({ info: { setup_required: true, code_active: false }, signal: new AbortController().signal, onDone() {} });
  t.after(() => voided.dispose());
  assert.equal(find(voided.node, node => node.tag === 'button' && node.attrs.type === 'submit').disabled, true);
  assert.match(errorText(voided), /sunucuyu yeniden başlat|Sunucuyu yeniden başlat/);
});

test('api: 503 SETUP_REQUIRED kurulum ekranına yönlendirir, kilit ekranına değil', async t => {
  fixtureDOM(t);
  mockServer(t);
  let setup = 0;
  onSetupRequired(() => { setup++; });
  await assert.rejects(api('/v1/panel/session'), error => error.status === 503 && error.code === 'SETUP_REQUIRED');
  assert.equal(setup, 1);
  onSetupRequired(() => {});
});

test('kaynak: kullanıcı verisi innerHTML ile basılmaz, kurulum ekranı app.js’ten bağlanır', async () => {
  const [view, app] = await Promise.all(['assets/views/setup.js', 'assets/app.js'].map(name => readFile(new URL(`../${name}`, import.meta.url), 'utf8')));
  assert.doesNotMatch(view, /innerHTML|outerHTML|insertAdjacentHTML|document\.write/);
  assert.match(app, /api\('\/v1\/setup'/);
  assert.match(app, /setupView\(/);
});

test('ekran: kurtarma anahtarında Kopyala, dosyaya kaydet ve Yazdır; kod komutu paylaşılan sabitten; marka lang="en"', async t => {
  fixtureDOM(t);
  mockServer(t);
  const { SETUP_CODE_COMMAND } = await import('../assets/views/setup-wizard.js');
  const view = setupView({ info: { setup_required: true, code_active: true }, signal: new AbortController().signal, onDone() {} });
  t.after(() => view.dispose());
  const text = view.node.textContent;
  assert.ok(text.includes(SETUP_CODE_COMMAND), 'komut ipucunda');
  assert.doesNotMatch(text, /docker compose logs kapi/);
  const brand = find(view.node, node => node.tag === 'span' && node.attrs.lang === 'en');
  assert.equal(brand.textContent, 'kapi');
  const recovery = find(view.node, node => node.className === 'token-secret');
  for (const label of ['Kopyala', 'Metin dosyası olarak kaydet', 'Yazdır']) assert.ok(descendants(recovery).some(node => node.tag === 'button' && node.textContent === label), label);
  // Kaydet: anahtar bir metin dosyası olarak indirilir (yapay anahtar).
  const key = find(recovery, node => node.tag === 'textarea');
  key.value = 'DENEME-ANAHTAR-0000';
  const blobs = [], clicked = [];
  const originalCreate = URL.createObjectURL, originalRevoke = URL.revokeObjectURL;
  URL.createObjectURL = blob => { blobs.push(blob); return 'blob:deneme'; };
  URL.revokeObjectURL = () => {};
  t.after(() => { URL.createObjectURL = originalCreate; URL.revokeObjectURL = originalRevoke; });
  const body = globalThis.document.body, originalAppend = body.append.bind(body);
  body.append = link => { link.remove = () => {}; link.click = () => clicked.push(link.attrs.download); return originalAppend(link); };
  find(recovery, node => node.tag === 'button' && node.textContent === 'Metin dosyası olarak kaydet').handlers.click();
  assert.deepEqual(clicked, ['kapi-kurtarma-anahtari.txt']);
  assert.match(await blobs[0].text(), /DENEME-ANAHTAR-0000/);
});
