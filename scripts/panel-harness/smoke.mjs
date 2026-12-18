
// ---- DUMAN TESTİ (mock.js'in ardına eklenip stdin ile çalıştırılır; bkz. README.txt) ----
const ROOT = `${process.cwd()}/panel/assets`; // run from the repo root
class Element {
  constructor(tag) { this.tag = tag; this.children = []; this.attrs = {}; this.handlers = {}; this.value = ''; this.checked = false; this.disabled = false; this.isConnected = true; this.className = ''; }
  setAttribute(n, v) { this.attrs[n] = v; if (['id', 'value', 'placeholder'].includes(n)) this[n] = v; }
  getAttribute(n) { return this.attrs[n] ?? null; }
  removeAttribute(n) { delete this.attrs[n]; }
  addEventListener(n, f) { this.handlers[n] = f; }
  removeEventListener() {}
  append(...c) { this.children.push(...c); }
  prepend(...c) { this.children.unshift(...c); }
  replaceChildren(...c) { this.children = []; this.append(...c); }
  remove() { this.isConnected = false; }
  focus() {} select() {} scrollIntoView() {} click() {} dispatchEvent() {}
  showModal() { this.open = true; }
  close() { this.open = false; }
  get textContent() { return this.content ?? this.children.map(c => c.textContent).join(''); }
  set textContent(v) { this.children = []; this.content = String(v); }
}
const walk = n => [n, ...(n.children || []).flatMap(walk)];
globalThis.Node = Element;
globalThis.document = { hidden: false, cookie: 'kapi_csrf=deneme', body: new Element('body'), createElement: t => new Element(t), createTextNode: v => Object.assign(new Element('#text'), { content: String(v) }), addEventListener() {} };
globalThis.window = { addEventListener() {}, removeEventListener() {} };
globalThis.location = { search: '', hash: '' };

let warnings = [];
const origWarn = console.warn;
console.warn = (...a) => { warnings.push(a.join(' ')); };

const results = [];
const checks = [];
const check = (name, cond) => checks.push([name, Boolean(cond)]);

async function runScenario(senaryo, extra = {}) {
  const mock = globalThis.__kapiMockFactory({ senaryo, ...extra });
  globalThis.fetch = async (path, init = {}) => {
    const url = new URL(path, 'http://kapi.deneme');
    const headers = new Headers(init.headers || {});
    const r = await mock.handle(String(init.method || 'GET').toUpperCase(), url.pathname + url.search, { body: init.body ? JSON.parse(init.body) : undefined, headers });
    if (r.raw) return new Response(r.raw.text, { status: r.raw.status, headers: r.raw.headers });
    if (r.status === 204) return new Response(null, { status: 204 });
    return new Response(JSON.stringify(r.body), { status: r.status, headers: { 'Content-Type': 'application/json', ...(r.headers || {}) } });
  };
  const { api, scopedApi } = await import(`${ROOT}/api.js?${senaryo}${Math.random()}`);
  const session = await api('/v1/panel/session');
  if (!session.authenticated) { results.push([senaryo, 'oturum', 'giriş ekranı (beklenen)']); return mock; }
  const overview = await api('/v1/panel/overview');
  const names = { genel: 'general', kaynaklar: 'sources', gizlilik: 'privacy', tokenlar: 'tokens', bugun: 'today', gorunumler: 'appearances', ozetler: 'summaries', senkron: 'sync', hesap: 'account', veri: 'data' };
  const fns = { genel: 'generalView', kaynaklar: 'sourcesView', gizlilik: 'privacyView', tokenlar: 'tokensView', bugun: 'todayView', gorunumler: 'appearancesView', ozetler: 'summariesView', senkron: 'syncView', hesap: 'accountView', veri: 'dataView' };
  const texts = {};
  for (const route of Object.keys(names)) {
    const before = warnings.length;
    const controller = new AbortController();
    const notes = [];
    const ctx = { state: { status: overview.status, now: overview.now, today: overview.today }, signal: controller.signal, notify: (m, f) => notes.push([m, f]), refreshOverview: async () => {}, locked() {}, api: scopedApi(controller.signal) };
    let status = 'ok';
    try {
      const mod = await import(`${ROOT}/views/${names[route]}.js`);
      const view = await mod[fns[route]](ctx);
      if (route === 'ozetler') await new Promise(r => setTimeout(r, 400));
      texts[route] = walk(view.node).map(n => n.content ?? '').join(' | ');
      texts[route + ':nodes'] = walk(view.node);
      view.dispose?.();
    } catch (error) { status = `HATA: ${error.message}`; }
    controller.abort();
    const w = warnings.slice(before);
    results.push([senaryo, route, status + (w.length ? ` · uyarı: ${[...new Set(w)].join('; ')}` : '')]);
  }
  return { mock, texts };
}

const out = {};
for (const s of ['owner', 'uye', 'uye-ayriliyor', 'ayrildi', 'senkronsuz', 'hatalar', 'sunucu']) out[s] = await runScenario(s);
await runScenario('giris');

const has = (s, route, needle) => (out[s].texts[route] || '').includes(needle);
check('owner/senkron: Ayrılmalar kartı (otomatik tamamlama)', has('owner', 'senkron', 'Ayrılmalar') && has('owner', 'senkron', 'Devirler otomatik onaylanıyor'));
check('owner/senkron: Şimdi tamamla düğmesi', has('owner', 'senkron', 'Şimdi tamamla') && !has('owner', 'senkron', 'Devirleri onayla'));
check('owner/senkron: push hedefi dolu', has('owner', 'senkron', 'https://sunucu.example/kapi') && has('owner', 'senkron', 'Hedefi güncelle'));
check('owner/senkron: left cihaz listede', has('owner', 'senkron', 'Eski telefon'));
check('owner/senkron: SELF Masaüstü ve devir hedefi Masaüstü', has('owner', 'senkron', 'Masaüstü') && has('owner', 'senkron', 'Steam → Masaüstü'));
check('sunucu/senkron: SELF Sunucu ve devir hedefi Sunucu', has('sunucu', 'senkron', 'Steam → Sunucu') && has('sunucu', 'senkron', 'Hardcover → Sunucu') && !has('sunucu', 'senkron', 'Masaüstü'));
check('uye/senkron: Gruptan ayrıl formu', has('uye', 'senkron', 'Gruptan ayrıl') && has('uye', 'senkron', 'Kaynak: Last.fm'));
check('uye/senkron: push hedefi yok', has('uye', 'senkron', 'Push hedefi ayarlı değil'));
check('uye-ayriliyor/senkron: ilerleme kartı', has('uye-ayriliyor', 'senkron', 'Gruptan ayrılma sürüyor') && has('uye-ayriliyor', 'senkron', 'Kuyruk boşalıyor'));
check('ayrildi/senkron: ayrıldı kartı', has('ayrildi', 'senkron', 'Bu cihaz gruptan ayrıldı'));
check('senkronsuz/senkron: enable kartı', has('senkronsuz', 'senkron', 'Bu cihaz sahip olsun'));
const visible = (s, cls) => walk({ children: out[s].texts['kaynaklar:nodes'] }).filter(n => String(n.className).includes(cls));
const reconnect = visible('owner', 'source-card-alert').filter(n => /yeniden bağlaman/.test(n.textContent));
check('owner/kaynaklar: yeniden bağlan uyarısı görünür (en az 1)', reconnect.some(n => n.hidden !== true));
check('owner/kaynaklar: başka cihazda toplanan kaynak notu', visible('owner', 'source-card-collector').some(n => n.hidden === false && /topluyor/.test(n.textContent)));
check('sunucu/kaynaklar: kilitli açılır bilgi kutusu (6.3)', visible('sunucu', 'info-box').some(n => /kilitli açılır/.test(n.textContent)));
check('owner/kaynaklar: sunucu bilgi kutusu yok', visible('owner', 'info-box').length === 0);
check('veri: saat dilimi ve dışa aktarma', has('owner', 'veri', 'Europe/Istanbul') || has('owner', 'veri', 'Verimi indir'));

// API düzeyi akışlar
const { mock } = out.owner;
const H = { get: () => 'deneme' };
const call = async (m, method, path, body) => m.handle(method, path, { body, headers: H });
let r = await call(mock, 'POST', '/v1/sync/leave-approve', { device_id: '3f1c9a52-0000-4000-8000-000000000002' });
check('owner leave-approve 1. aşama: granted dolu, revoked null', r.status === 200 && r.body.granted.length === 1 && r.body.revoked === null);
r = await call(mock, 'POST', '/v1/sync/leave-approve', { device_id: '3f1c9a52-0000-4000-8000-000000000002' });
check('owner leave-approve 2. aşama: revoked dolu', r.status === 200 && r.body.revoked && r.body.revoked.new_epoch === 3);
r = await call(mock, 'GET', '/v1/sync/status');
check('onay sonrası leave_requests boş', r.body.leave_requests.length === 0);
r = await call(mock, 'PUT', '/v1/sync/push-target', { url: 'https://yeni.example/x' });
check('push-target PUT', r.status === 200 && r.body.url === 'https://yeni.example/x');
r = await call(mock, 'DELETE', '/v1/sync/push-target');
check('push-target DELETE 204 ve status.push null', r.status === 204 && (await call(mock, 'GET', '/v1/sync/status')).body.push === null);
r = await call(mock, 'PUT', '/v1/settings', { timezone: 'Europe/Berlin' });
check('settings PUT kaydeder', r.status === 200 && (await call(mock, 'GET', '/v1/settings')).body.timezone === 'Europe/Berlin');
r = await call(mock, 'PUT', '/v1/settings', { timezone: 'Yok/Boyle' });
check('settings PUT geçersiz → 400 TIMEZONE_INVALID', r.status === 400 && r.body.code === 'TIMEZONE_INVALID');
r = await call(mock, 'GET', '/v1/export?format=csv&kind=event');
check('export CSV Content-Disposition', r.raw && /filename=/.test(r.raw.headers['Content-Disposition']));
r = await mock.handle('POST', '/v1/pause', { body: { minutes: 15 }, headers: { get: () => 'yok' } });
check('CSRF yoksa 403', r.status === 403);
r = await call(mock, 'GET', '/v1/bilinmeyen');
check('bilinmeyen uç 404 NOT_FOUND', r.status === 404 && r.body.code === 'NOT_FOUND');

const m2 = out.uye.mock;
r = await call(m2, 'POST', '/v1/sync/leave', { handoff: { lastfm: '3f1c9a52-0000-4000-8000-000000000002' }, release: ['hardcover'] });
check('uye leave POST → leave durumu', r.status === 200 && r.body.leave.state === 'draining' && (await call(m2, 'GET', '/v1/sync/status')).body.leave.state === 'draining');
r = await call(m2, 'POST', '/v1/sync/leave', { handoff: {}, release: [] });
check('uye leave tekrar → LEAVE_ACTIVE', r.status === 409 && r.body.code === 'LEAVE_ACTIVE');

const m3 = out.hatalar.mock;
r = await call(m3, 'PUT', '/v1/settings', { timezone: 'UTC' });
check('hatalar: settings → TIMEZONE_INVALID', r.status === 400 && r.body.code === 'TIMEZONE_INVALID');
r = await call(m3, 'GET', '/v1/export');
check('hatalar: export → 409 EXPORT_BUSY', r.status === 409 && r.body.code === 'EXPORT_BUSY');

console.warn = origWarn;
console.log('--- Rota x senaryo ---');
for (const [s, route, status] of results) console.log(`${s.padEnd(14)} ${route.padEnd(12)} ${status}`);
console.log('--- Kontroller ---');
for (const [name, okk] of checks) console.log(`${okk ? 'GEÇTİ' : 'KALDI'}  ${name}`);
const failed = checks.filter(c => !c[1]).length + results.filter(r => /HATA/.test(r[2])).length;
console.log(`--- Sonuç: ${failed ? failed + ' sorun' : 'sorun yok'} ---`);
process.exit(failed ? 1 : 0);
