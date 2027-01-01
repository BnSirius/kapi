import assert from 'node:assert/strict';
import test from 'node:test';
import { syncView, syncHealth, syncPipeline, QUEUE_LIMIT } from '../assets/views/sync.js';
import { accountView } from '../assets/views/account.js';
import { explain, groupFingerprint } from '../assets/views/sync-text.js';
import { ApiError, publicUsageText } from '../assets/api.js';

const walk = node => [node, ...node.children.flatMap(walk)];
const byId = (node, id) => walk(node).find(item => item.id === id);
const buttons = (node, label) => walk(node).filter(item => item.tag === 'button' && item.textContent === label);
const click = (node, label) => buttons(node, label)[0].handlers.click();
const tick = async () => { for (let i = 0; i < 12; i++) await Promise.resolve(); };
const FP = 'ab'.repeat(32);

function setGlobal(t, name, value) {
  const old = Object.getOwnPropertyDescriptor(globalThis, name);
  Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
  t.after(() => { if (old) Object.defineProperty(globalThis, name, old); else delete globalThis[name]; });
}

function setup(t, handler) {
  class Element {
    constructor(tag) { this.tag = tag; this.children = []; this.attrs = {}; this.handlers = {}; this.value = ''; this.checked = false; this.isConnected = true; }
    setAttribute(name, value) { this.attrs[name] = value; if (['id', 'value'].includes(name)) this[name] = value; }
    removeAttribute(name) { delete this.attrs[name]; }
    addEventListener(name, fn) { this.handlers[name] = fn; }
    append(...nodes) { this.children.push(...nodes); }
    replaceChildren(...nodes) { this.children = []; this.append(...nodes); }
    remove() { this.removed = true; }
    focus() {}
    select() {}
    scrollIntoView() {}
    showModal() { this.open = true; }
    close() { this.open = false; this.handlers.close?.(); }
    set textContent(value) { this.children = []; this.content = String(value); }
    get textContent() { return this.content ?? this.children.map(child => child.textContent).join(''); }
    set innerHTML(_) { throw new Error('unsafe DOM'); }
  }
  const doc = { hidden: false, createElement: tag => new Element(tag), createTextNode: value => Object.assign(new Element('#text'), { textContent: value }), body: new Element('body') };
  setGlobal(t, 'Node', Element);
  setGlobal(t, 'document', doc);
  const clipboard = [];
  setGlobal(t, 'navigator', { clipboard: { writeText: async value => { clipboard.push(value); } } });
  // Nothing may ever be persisted: any storage access fails the test.
  const forbidden = new Proxy({}, { get() { throw new Error('storage used'); }, set() { throw new Error('storage used'); } });
  setGlobal(t, 'localStorage', forbidden);
  setGlobal(t, 'sessionStorage', forbidden);
  setGlobal(t, 'window', { addEventListener() {}, removeEventListener() {} });
  const calls = [], route = new AbortController(), notes = [];
  const ctx = {
    signal: route.signal, refreshOverview() {}, notify: (message, failed) => notes.push({ message, failed }),
    api: (path, options = {}) => { calls.push({ path, method: options.method || 'GET', body: options.body && { ...options.body } }); return handler(path, options); },
  };
  return { ctx, calls, doc, notes, clipboard, route };
}

const device = (id, extra = {}) => ({ device_id: id, name: `Cihaz ${id}`, role: 'desktop', status: 'active', is_self: false, fingerprint: FP, ...extra });
const ownerStatus = (extra = {}) => ({
  enabled: true, worker_on: true, folder: '/srv/kapi', fingerprint: FP, device_id: 'own', owner: true, control_revision: 3, key_epoch: 1,
  devices: [device('own', { is_self: true, name: 'Masaüstü' }), device('dev2')], queue: { head: 5, sealed_through: 4, published_through: 4, records: 2, bytes: 100, privacy_blocked: false },
  worker: { scan_at: 1763500000, applied_total: 3, error: null }, waits: { gap: 2 }, halted: [], fork_revision: null, baseline: [], activitywatch_missing: 0, pairing: null, join: null, ...extra,
});

test('grouping and fixed code texts', () => {
  assert.equal(groupFingerprint('abcdef0123456789'), 'ABCDEF01 23456789');
  assert.match(explain(new ApiError('x', 400)), /x/);
  assert.match(explain(Object.assign(new Error('geçersiz istek'), { code: 'PAIR_FINGERPRINT' })), /Parmak izi eşleşmedi/);
  assert.match(explain(Object.assign(new Error('x'), { code: 'PAIR_UPGRADE_REQUIRED' })), /Diğer cihaz eski sürümde/);
  assert.match(explain(Object.assign(new Error('x'), { code: 'UPGRADE_REQUIRED' })), /eski biçimde/);
  assert.match(publicUsageText(422, 'VALIDATION'), /aralık çok büyük/);
  assert.match(publicUsageText(400, 'QUERY_INVALID', 'hour'), /31 gün/);
  assert.equal(publicUsageText(400, 'QUERY_INVALID', 'total'), '');
  assert.equal(publicUsageText(422, 'OTHER'), '');
  assert.match(explain(Object.assign(new Error('geçersiz istek'), { code: 'PAIR_SOMETHING_NEW' })), /Senkron işlemi tamamlanamadı/);
  assert.equal(explain(Object.assign(new Error('geçersiz istek'), { code: 'RECOVERY_WRONG' })), 'Kurtarma anahtarı yanlış.');
});

test('sync off: enable sends the key only in the body, wipes it, shows folder note and maps codes', async t => {
  let enabled = false, fail = true;
  const f = setup(t, async (path, options) => {
    if (path === '/v1/sync/enable') {
      if (fail) throw Object.assign(new Error('geçersiz istek'), { code: 'RECOVERY_WRONG' });
      enabled = true; return ownerStatus();
    }
    return enabled ? ownerStatus() : { enabled: false, folder: null, pairing: null, join: null };
  });
  const view = await syncView(f.ctx);
  const text = view.node.textContent;
  assert.match(text, /kapi’yi çalıştıran bilgisayardadır/);
  assert.match(text, /Başka bir cihazın grubuna katıl/);
  const recovery = byId(view.node, 'enable-recovery-field');
  assert.equal(recovery.attrs.type, 'password'); assert.equal(recovery.attrs.autocomplete, 'new-password');
  byId(view.node, 'enable-folder-field').value = '/srv/kapi'; recovery.value = 'sentetik-kurtarma-anahtari';
  const form = walk(view.node).find(x => x.tag === 'form' && walk(x).includes(recovery));
  form.handlers.submit({ preventDefault() {} }); await tick();
  const call = f.calls.find(c => c.path === '/v1/sync/enable');
  assert.deepEqual(call.body, { folder: '/srv/kapi', recovery_key: 'sentetik-kurtarma-anahtari' });
  assert.equal(recovery.value, '');
  assert.match(view.node.textContent, /Kurtarma anahtarı yanlış\./);
  assert.doesNotMatch(view.node.textContent, /sentetik-kurtarma-anahtari/);
  fail = false; recovery.value = 'baska'; byId(view.node, 'enable-folder-field').value = '/srv/kapi';
  form.handlers.submit({ preventDefault() {} }); await tick();
  assert.match(view.node.textContent, /Bu cihaz grubun sahibi/);
  assert.match(view.node.textContent, /Grup parmak izi/);
  assert.match(view.node.textContent, /AB{1}AB{1}ABAB|ABABABAB ABABABAB/);
  view.dispose();
});

test('sync clears recovery and capsule values on pagehide and after refilling on dispose', async t => {
  for (const [status, fieldId] of [[{ enabled: false }, 'enable-recovery-field'], [ownerStatus(), 'capsule-text']]) {
    const f = setup(t, async () => status);
    const listeners = new Set();
    t.mock.method(window, 'addEventListener', (name, listener) => { if (name === 'pagehide') listeners.add(listener); });
    t.mock.method(window, 'removeEventListener', (name, listener) => { if (name === 'pagehide') listeners.delete(listener); });
    const view = await syncView(f.ctx);
    const field = byId(view.node, fieldId);
    field.setAttribute('value', 'fixture-before-hide');
    assert.equal(listeners.size, 1);
    for (const hide of listeners) hide();
    assert.equal(field.value, '');
    assert.equal(field.attrs.value, undefined);
    field.setAttribute('value', 'fixture-after-hide');
    view.dispose();
    assert.equal(field.value, '');
    assert.equal(field.attrs.value, undefined);
    assert.equal(listeners.size, 0);
  }
});

test('sync clears the capsule field before sending and clears the request payload on failure', async t => {
  let capsule, sent, fail;
  const f = setup(t, async (path, options) => {
    if (path !== '/v1/sync/capsule-install') return ownerStatus();
    sent = options.body;
    await new Promise((_, reject) => { fail = reject; });
  });
  const view = await syncView(f.ctx);
  t.after(view.dispose);
  capsule = byId(view.node, 'capsule-text');
  capsule.setAttribute('value', 'synthetic-capsule');
  const submitted = click(view.node, 'Kapsülü kur');
  assert.equal(sent.capsule, 'synthetic-capsule');
  assert.equal(capsule.value, '');
  assert.equal(capsule.attrs.value, undefined);
  fail(new Error('fixture'));
  await submitted;
  assert.equal(sent.capsule, null);
  assert.equal(capsule.value, '');
  assert.equal(capsule.attrs.value, undefined);
});

test('owner wizard: invite, request, approve, finalize, with copy buttons and typed fingerprints', async t => {
  const f = setup(t, async (path, options) => ({
    '/v1/sync/status': ownerStatus(),
    '/v1/sync/invite': { invite: 'KAPI-INVITE-SENTETIK', owner_fingerprint: FP, expires_at: 1763500600 },
    '/v1/sync/request': { pair_id: 'p1', device_id: 'dev9', device_name: 'Dizüstü', sign_fingerprint: 'cd'.repeat(32), kx_fingerprint: 'ef'.repeat(32) },
    '/v1/sync/approve': { offer: 'OFFER-1' },
    '/v1/sync/finalize': { device_id: 'dev9', revision: 4, complete: 'COMPLETE-1' },
  }[path]));
  const view = await syncView(f.ctx);
  click(view.node, 'Davet oluştur'); await tick();
  assert.match(view.node.textContent, /KAPI-INVITE-SENTETIK|Sahip parmak izi/);
  const invite = walk(view.node).find(x => x.tag === 'textarea' && x.value === 'KAPI-INVITE-SENTETIK');
  assert.ok(invite && invite.attrs.autocomplete === 'off');
  assert.match(view.node.textContent, /AB(AB){3} (AB){4}/);
  for (const copy of buttons(view.node, 'Kopyala')) copy.handlers.click(); await tick();
  assert.ok(f.clipboard.includes('KAPI-INVITE-SENTETIK'));
  const request = byId(view.node, 'pair-request'); assert.equal(request.attrs.autocomplete, 'off');
  request.value = 'REQUEST-1'; click(view.node, 'İsteği aç'); await tick();
  assert.deepEqual(f.calls.find(c => c.path === '/v1/sync/request').body, { request: 'REQUEST-1' });
  assert.match(view.node.textContent, /Dizüstü/); assert.match(view.node.textContent, /CDCDCDCD CDCDCDCD/);
  byId(view.node, 'pair-typed-field').value = 'CDCDCDCD CDCDCDCD';
  click(view.node, 'Parmak izi aynı: onayla'); await tick();
  assert.deepEqual(f.calls.find(c => c.path === '/v1/sync/approve').body, { pair_id: 'p1', fingerprint: 'CDCDCDCD CDCDCDCD' });
  assert.equal(byId(view.node, 'pair-typed-field').value, ''); assert.equal(request.value, '');
  assert.ok(walk(view.node).some(x => x.tag === 'textarea' && x.value === 'OFFER-1'));
  byId(view.node, 'pair-confirm').value = 'CONFIRM-1'; click(view.node, 'Cihazı gruba ekle'); await tick();
  assert.deepEqual(f.calls.find(c => c.path === '/v1/sync/finalize').body, { confirm: 'CONFIRM-1' });
  assert.ok(walk(view.node).some(x => x.tag === 'textarea' && x.value === 'COMPLETE-1'));
  view.dispose();
  assert.ok(walk(view.node).every(x => x.tag !== 'textarea' || x.id === 'pair-request' || x.id === 'pair-confirm' || x.id === 'capsule-text' || x.value === ''), 'messages wiped on dispose');
});

test('wrong typed fingerprint shows the fixed text, nothing leaks', async t => {
  const f = setup(t, async path => {
    if (path === '/v1/sync/request') return { pair_id: 'p1', device_id: 'd', device_name: 'Y', sign_fingerprint: 'cd'.repeat(32), kx_fingerprint: 'ef'.repeat(32) };
    if (path === '/v1/sync/approve') throw Object.assign(new Error('geçersiz istek'), { code: 'PAIR_FINGERPRINT' });
    return ownerStatus();
  });
  const view = await syncView(f.ctx);
  byId(view.node, 'pair-request').value = 'R'; click(view.node, 'İsteği aç'); await tick();
  byId(view.node, 'pair-typed-field').value = 'yanlis-sentinel'; click(view.node, 'Parmak izi aynı: onayla'); await tick();
  assert.match(view.node.textContent, /Parmak izi eşleşmedi/);
  assert.doesNotMatch(view.node.textContent, /yanlis-sentinel/);
  view.dispose();
});

test('revoke needs the confirmation dialog and then shows capsules for the remaining devices', async t => {
  const f = setup(t, async (path, options) => path === '/v1/sync/revoke'
    ? { revoked_device_id: 'dev2', revision: 5, new_epoch: 2, capsules: [{ device_id: 'dev3', name: 'Telefon', capsule: 'CAPSULE-3' }] }
    : ownerStatus({ devices: [device('own', { is_self: true }), device('dev2'), device('dev3', { name: 'Telefon' })] }));
  const view = await syncView(f.ctx);
  buttons(view.node, 'Cihazı iptal et')[0].handlers.click();
  assert.equal(f.calls.filter(c => c.path === '/v1/sync/revoke').length, 0, 'no call before confirmation');
  const dialog = f.doc.body.children.at(-1); assert.match(dialog.textContent, /yeniden eklenemez/);
  click(dialog, 'Cihazı iptal et'); await tick();
  assert.deepEqual(f.calls.find(c => c.path === '/v1/sync/revoke').body, { device_id: 'dev2' });
  assert.ok(walk(view.node).some(x => x.tag === 'textarea' && x.value === 'CAPSULE-3'));
  assert.match(view.node.textContent, /Anahtar dönemi 2 başladı/);
  view.dispose();
});

test('member view has no owner wizard; joiner wizard posts folder, invite and typed fingerprint', async t => {
  let state = { enabled: false, folder: null, pairing: null, join: null };
  const f = setup(t, async path => ({
    '/v1/sync/status': state,
    '/v1/sync/join': { request: 'REQ-J', owner_fingerprint: FP, sign_fingerprint: 'cd'.repeat(32), kx_fingerprint: 'ef'.repeat(32) },
    '/v1/sync/join-confirm': { confirm: 'CONF-J' },
    '/v1/sync/join-finish': { head_revision: 4, key_epoch: 1, reconciled_sources: [] },
  }[path]));
  const view = await syncView(f.ctx);
  byId(view.node, 'join-folder-field').value = '/srv/j'; byId(view.node, 'join-invite').value = 'INV'; byId(view.node, 'join-owner-fp-field').value = 'ABAB'; byId(view.node, 'join-name-field').value = 'Dizüstü';
  click(view.node, 'İsteği oluştur'); await tick();
  assert.deepEqual(f.calls.find(c => c.path === '/v1/sync/join').body, { folder: '/srv/j', invite: 'INV', fingerprint: 'ABAB', name: 'Dizüstü' });
  assert.equal(byId(view.node, 'join-invite').value, ''); assert.equal(byId(view.node, 'join-owner-fp-field').value, '');
  assert.ok(walk(view.node).some(x => x.tag === 'textarea' && x.value === 'REQ-J')); assert.match(view.node.textContent, /CDCDCDCD/);
  byId(view.node, 'join-offer').value = 'OFF'; click(view.node, 'Doğrulamayı üret'); await tick();
  assert.deepEqual(f.calls.find(c => c.path === '/v1/sync/join-confirm').body, { offer: 'OFF' });
  state = ownerStatus({ owner: false, devices: [device('own', { is_self: true }), device('dev2')] });
  byId(view.node, 'join-complete').value = 'COMP'; click(view.node, 'Katılımı tamamla'); await tick();
  assert.deepEqual(f.calls.find(c => c.path === '/v1/sync/join-finish').body, { complete: 'COMP' });
  assert.match(view.node.textContent, /Bu cihaz üye/);
  assert.equal(buttons(view.node, 'Davet oluştur').length, 0, 'members cannot invite');
  assert.equal(buttons(view.node, 'Cihazı iptal et').length, 0, 'members cannot revoke');
  assert.ok(byId(view.node, 'capsule-text'));
  view.dispose();
});

test('joiner: a pending request is re-shown from the status after leaving the page (nothing stored)', async t => {
  const state = { enabled: false, folder: null, pairing: null, join: { state: 'requested', attempts: 0, request: 'REQ-AGAIN', owner_fingerprint: FP, sign_fingerprint: 'cd'.repeat(32), kx_fingerprint: 'ef'.repeat(32) } };
  const f = setup(t, async () => state);
  const view = await syncView(f.ctx);
  assert.ok(walk(view.node).some(x => x.tag === 'textarea' && x.value === 'REQ-AGAIN'));
  assert.match(view.node.textContent, /CDCDCDCD/);
  assert.ok(f.calls.every(c => c.method === 'GET'), 'only reads');
  view.dispose();
});

// K36: the Account page also asks `GET /v1/panel/grants` (the one-click sign-in card); these tests count the others
const mine = f => f.calls.filter(c => c.path !== '/v1/panel/grants');

test('account: password rules run before the API, success wipes the fields, wrong password is mapped', async t => {
  let wrong = true;
  const f = setup(t, async (path, options) => {
    if (path === '/v1/account/password' && wrong) throw Object.assign(new Error('geçersiz istek'), { code: 'ACCOUNT_PASSWORD_WRONG' });
    if (path === '/v1/account/recovery-key') return { recovery_key: 'YENI-KURTARMA-ANAHTARI' };
    return null;
  });
  const view = await accountView(f.ctx);
  assert.match(view.node.textContent, /kapi device/); assert.match(view.node.textContent, /kapi autostart/);
  const form = walk(view.node).find(x => x.tag === 'form');
  const set = (cur, next, again) => { byId(view.node, 'account-current-field').value = cur; byId(view.node, 'account-new-field').value = next; byId(view.node, 'account-again-field').value = again; };
  set('eski', 'kisa', 'kisa'); form.handlers.submit({ preventDefault() {} }); await tick();
  assert.equal(mine(f).length, 0); assert.match(view.node.textContent, /en az 8/);
  set('eski-parola-12345', 'yeni-parola-12345', 'baska-parola-12345'); form.handlers.submit({ preventDefault() {} }); await tick();
  assert.equal(mine(f).length, 0); assert.match(view.node.textContent, /eşleşmiyor/);
  set('eski-parola-12345', 'yeni-parola-12345', 'yeni-parola-12345'); form.handlers.submit({ preventDefault() {} }); await tick();
  assert.deepEqual(mine(f)[0].body, { current: 'eski-parola-12345', new: 'yeni-parola-12345' });
  assert.equal(byId(view.node, 'account-new-field').value, ''); assert.match(view.node.textContent, /Parola yanlış\./);
  assert.doesNotMatch(view.node.textContent, /yeni-parola-12345/);
  wrong = false; set('eski-parola-12345', 'yeni-parola-12345', 'yeni-parola-12345'); form.handlers.submit({ preventDefault() {} }); await tick();
  assert.match(f.notes.at(-1).message, /Parola değiştirildi/);
  assert.equal(byId(view.node, 'account-current-field').attrs.autocomplete, 'current-password');
  view.dispose();
});

test('account: recovery rotation confirms, shows the key once and wipes it after "saved"', async t => {
  const f = setup(t, async () => ({ recovery_key: 'YENI-KURTARMA-ANAHTARI' }));
  const view = await accountView(f.ctx);
  click(view.node, 'Yeni kurtarma anahtarı üret'); await tick();
  assert.equal(mine(f).length, 0, 'empty password stops before the dialog');
  byId(view.node, 'rotate-password-field').value = 'parolam-12345';
  click(view.node, 'Yeni kurtarma anahtarı üret');
  assert.equal(mine(f).length, 0, 'confirmation first');
  const dialog = f.doc.body.children.at(-1); assert.match(dialog.textContent, /Eski anahtar hemen çalışmaz/);
  click(dialog, 'Yenile'); await tick();
  assert.deepEqual(mine(f)[0], { path: '/v1/account/recovery-key', method: 'POST', body: { password: 'parolam-12345' } });
  assert.equal(byId(view.node, 'rotate-password-field').value, '');
  const box = byId(view.node, 'new-recovery-key'); assert.equal(box.value, 'YENI-KURTARMA-ANAHTARI');
  const hide = buttons(view.node, 'Tamam, anahtarı gizle')[0]; assert.equal(hide.disabled, true);
  const saved = byId(view.node, 'recovery-saved'); saved.checked = true; saved.handlers.change(); assert.equal(hide.disabled, false);
  hide.handlers.click(); assert.equal(box.value, '');
  box.value = 'again'; view.dispose(); assert.equal(box.value, '', 'wiped on dispose');
});

const memberStatus = (extra = {}) => ownerStatus({ owner: false, devices: [device('own', { is_self: true, name: 'Dizüstü' }), device('srv', { name: 'Sunucu', role: 'server' }), device('dev3', { name: 'Telefon' })], leave: null, leave_options: { blocker: null, sources: ['lastfm', 'trakt'], targets: [{ device_id: 'srv', name: 'Sunucu', role: 'server' }, { device_id: 'dev3', name: 'Telefon', role: 'mobile' }] }, leave_requests: [], left_group: false, push: null, ...extra });
const pick = (view, id, value) => { byId(view.node, id).value = value; };

test('error texts for leave, push and input codes; unknown code shows detail', () => {
  const code = c => explain(Object.assign(new Error('sunucu ayrıntısı'), { code: c }));
  assert.match(code('LEAVE_OWNER'), /sahibi.*ayrılamaz/);
  assert.match(code('LEAVE_SOURCE_PLAN'), /tam olarak bir karar/);
  assert.match(code('LEAVE_TARGET'), /etkin, başka bir cihaz/);
  assert.match(code('LEAVE_HANDOFF_PENDING'), /Yarım kalmış/);
  assert.match(code('DEVICE_LEFT'), /ayrıldığını/);
  assert.match(code('SYNC_PUSH_URL'), /yalnız https/);
  assert.match(code('SYNC_PUSH_SERVER'), /sunucu üye/);
  assert.match(code('FIELD_UNKNOWN'), /Bilinmeyen/); assert.match(code('BAD_JSON'), /JSON/);
  assert.equal(code('LEAVE_YENI'), 'sunucu ayrıntısı');
});

test('member leave form sends a per-source plan, needs typed confirmation and a dialog', async t => {
  const f = setup(t, async path => path === '/v1/sync/leave' ? { handed_off: [], released: [], leave: {} } : memberStatus());
  const view = await syncView(f.ctx);
  assert.ok(buttons(view.node, 'Gruptan ayrıl').length === 1);
  assert.equal(byId(view.node, 'leave-force').tag, 'input');
  click(view.node, 'Gruptan ayrıl');
  assert.match(view.node.textContent, /Last\.fm” kaynağı için devret ya da bırak seç/);
  pick(view, 'leave-plan-lastfm', 'srv'); pick(view, 'leave-plan-trakt', '__release');
  click(view.node, 'Gruptan ayrıl');
  assert.match(view.node.textContent, /“ayrıl” yaz/); assert.equal(f.calls.filter(c => c.path === '/v1/sync/leave').length, 0);
  pick(view, 'leave-typed', 'ayrıl');
  click(view.node, 'Gruptan ayrıl');
  assert.equal(f.calls.filter(c => c.path === '/v1/sync/leave').length, 0, 'dialog first');
  const dialog = f.doc.body.children.at(-1); assert.match(dialog.textContent, /geri alınamaz/);
  click(dialog, 'Gruptan ayrıl'); await tick();
  const call = f.calls.find(c => c.path === '/v1/sync/leave');
  assert.equal(call.method, 'POST'); assert.deepEqual(call.body, { handoff: { lastfm: 'srv' }, release: ['trakt'] });
  view.dispose();
});

test('force is a separate, warned option and is sent as force:true', async t => {
  const f = setup(t, async path => path === '/v1/sync/leave' ? {} : memberStatus());
  const view = await syncView(f.ctx);
  assert.match(view.node.textContent, /Gönderilmemiş veri diğer cihazlara ulaşmayabilir/);
  pick(view, 'leave-plan-lastfm', 'dev3'); pick(view, 'leave-plan-trakt', 'dev3'); pick(view, 'leave-typed', 'AYRIL');
  byId(view.node, 'leave-force').checked = true;
  click(view.node, 'Gruptan ayrıl');
  const dialog = f.doc.body.children.at(-1); assert.match(dialog.textContent, /ulaşmayabilir/);
  click(dialog, 'Gruptan ayrıl'); await tick();
  assert.deepEqual(f.calls.find(c => c.path === '/v1/sync/leave').body, { handoff: { lastfm: 'dev3', trakt: 'dev3' }, release: [], force: true });
  view.dispose();
});

test('leave errors map to Turkish; a blocker disables the button; owner has no leave section', async t => {
  const f = setup(t, async path => { if (path === '/v1/sync/leave') throw Object.assign(new Error('x'), { code: 'LEAVE_SOURCE_PLAN' }); return memberStatus(); });
  const view = await syncView(f.ctx);
  pick(view, 'leave-plan-lastfm', 'srv'); pick(view, 'leave-plan-trakt', 'srv'); pick(view, 'leave-typed', 'ayrıl');
  click(view.node, 'Gruptan ayrıl'); click(f.doc.body.children.at(-1), 'Gruptan ayrıl'); await tick();
  assert.match(f.doc.body.children.at(-1).textContent, /tam olarak bir karar/);
  view.dispose();
  const b = setup(t, async () => memberStatus({ leave_options: { blocker: 'LEAVE_BASELINE', sources: [], targets: [] } }));
  const blocked = await syncView(b.ctx);
  assert.equal(buttons(blocked.node, 'Gruptan ayrıl')[0].disabled, true); assert.match(blocked.node.textContent, /dışa aktarımı bitmeden/);
  blocked.dispose();
  const o = setup(t, async () => ownerStatus({ leave: null, leave_options: null, leave_requests: [], left_group: false, push: null }));
  const owner = await syncView(o.ctx);
  assert.equal(buttons(owner.node, 'Gruptan ayrıl').length, 0); assert.equal(byId(owner.node, 'leave-force'), undefined);
  owner.dispose();
});

test('leave in progress shows its state; after leaving the page shows the left state', async t => {
  const draining = { state: 'draining', queue_records: 7, baseline_pending: false, force: false, seq: null, handoffs: [{ source: 'lastfm', to_device_id: 'srv' }], released: ['trakt'] };
  const f = setup(t, async () => memberStatus({ leave: draining, leave_options: null }));
  const view = await syncView(f.ctx);
  assert.match(view.node.textContent, /Kuyruk boşalıyor: 7 kayıt/); assert.match(view.node.textContent, /Last\.fm → Sunucu/); assert.match(view.node.textContent, /Trakt bırakıldı/);
  assert.equal(buttons(view.node, 'Gruptan ayrıl').length, 0);
  view.dispose();
  const g = setup(t, async () => ({ enabled: false, folder: null, join: null, pairing: null, push: null, left_group: true }));
  const left = await syncView(g.ctx);
  assert.match(left.node.textContent, /Bu cihaz gruptan ayrıldı/);
  left.dispose();
});

test('owner sees departures completing automatically; "complete now" is the recovery call', async t => {
  let stage = 0;
  const req = { device_id: 'dev2', name: 'Telefon', left_seq: 9, state: 'announced', sources: ['lastfm'], pending_handoffs: [] };
  const auto = { events: [{ device_id: 'dev2', name: 'Telefon', at: 1, granted: [{ source: 'lastfm', to_device_id: 'own' }], taken_over: [], revoked: null }], error: null };
  const f = setup(t, async path => {
    if (path === '/v1/sync/leave-approve') return stage === 0 ? { device_id: 'dev2', granted: [], taken_over: ['lastfm'], revoked: { revoked_device_id: 'dev2', revision: 6, new_epoch: 2, capsules: [{ device_id: 'dev3', name: 'Tablet', capsule: 'CAP-L' }] } } : { device_id: 'dev2', granted: [], taken_over: [], revoked: null, already_done: true };
    return ownerStatus({ leave_requests: stage === 0 ? [req] : [], leave_auto: auto, devices: [device('own', { is_self: true }), device('dev2', { left: true })], leave: null, leave_options: null, left_group: false, push: null });
  });
  const view = await syncView(f.ctx);
  assert.match(view.node.textContent, /Ayrılmalar/); assert.match(view.node.textContent, /otomatik tamamlanıyor/); assert.match(view.node.textContent, /Ayrıldı/);
  assert.match(view.node.textContent, /1 kaynak devri otomatik onaylandı/);
  assert.equal(buttons(view.node, 'Devirleri onayla').length, 0, 'no two-stage approval UI any more');
  assert.equal(buttons(view.node, 'Ayrılmayı onayla').length, 0);
  assert.equal(f.calls.filter(c => c.path === '/v1/sync/leave-approve').length, 0, 'nothing is sent by itself');
  click(view.node, 'Şimdi tamamla'); await tick();
  assert.deepEqual(f.calls.find(c => c.path === '/v1/sync/leave-approve').body, { device_id: 'dev2' });
  assert.ok(walk(view.node).some(x => x.tag === 'textarea' && x.value === 'CAP-L'));
  assert.match(view.node.textContent, /Anahtar dönemi 2 başladı/);
  // The worker finished first: the request is gone, the log tells what happened.
  stage = 1; await view.onLive(); await tick();
  assert.equal(buttons(view.node, 'Şimdi tamamla').length, 0);
  view.dispose();
});

test('owner status shows a failed automatic round as a warning', async t => {
  const f = setup(t, async () => ownerStatus({ leave_requests: [], leave_auto: { events: [], error: { device_id: 'dev2', code: 'SYNC_STORE', at: 1 } }, leave: null, leave_options: null, left_group: false, push: null }));
  const view = await syncView(f.ctx);
  assert.match(view.node.textContent, /otomatik tamamlanamadı/);
  view.dispose();
  const health = syncHealth(ownerStatus({ waits: {}, leave_auto: { events: [], error: { code: 'X' } } }), Math.floor(Date.now() / 1000));
  assert.ok(health.items.some(i => i.action === 'requests' && i.level === 'warn'));
});

test('push target: shows state, validates https client-side, sets, clears and maps codes', async t => {
  let push = null, fail = null;
  const f = setup(t, async (path, options) => {
    if (path === '/v1/sync/push-target') {
      if (options.method === 'DELETE') { push = null; return null; }
      if (fail) throw Object.assign(new Error('x'), { code: fail });
      push = { url: options.body.url, server_device_id: 'srv', server_status: 'ok', acked_through: 12 }; return push;
    }
    return ownerStatus({ push, leave: null, leave_options: null, leave_requests: [], left_group: false });
  });
  const view = await syncView(f.ctx);
  assert.match(view.node.textContent, /Push hedefi ayarlı değil/);
  const submit = () => walk(view.node).find(x => x.tag === 'form' && walk(x).includes(byId(view.node, 'push-url'))).handlers.submit({ preventDefault() {} });
  pick(view, 'push-url', 'http://sunucu.example'); submit(); await tick();
  assert.equal(f.calls.filter(c => c.path === '/v1/sync/push-target').length, 0); assert.match(view.node.textContent, /yalnız https/);
  pick(view, 'push-url', 'https://vds.example:8443'); pick(view, 'push-server', 'srv'); fail = 'SYNC_PUSH_SERVER'; submit(); await tick();
  assert.match(view.node.textContent, /Sunucu cihaz belirlenemedi/);
  fail = null; submit(); await tick();
  const put = f.calls.filter(c => c.path === '/v1/sync/push-target' && c.method === 'PUT').at(-1);
  assert.deepEqual(put.body, { url: 'https://vds.example:8443', server_device_id: 'srv' });
  assert.match(view.node.textContent, /https:\/\/vds.example:8443/); assert.match(view.node.textContent, /12/);
  click(view.node, 'Hedefi temizle'); click(f.doc.body.children.at(-1), 'Temizle'); await tick();
  assert.ok(f.calls.some(c => c.path === '/v1/sync/push-target' && c.method === 'DELETE'));
  assert.match(view.node.textContent, /Push hedefi ayarlı değil/);
  view.dispose();
});

test('mutating panel calls carry the CSRF header', async t => {
  const { api } = await import('../assets/api.js');
  const seen = [];
  setGlobal(t, 'document', { cookie: 'kapi_csrf=tok123' });
  setGlobal(t, 'fetch', async (path, init) => { seen.push({ path, ...init }); return { ok: true, status: 204, json: async () => null, headers: new Map() }; });
  await api('/v1/sync/push-target', { method: 'DELETE' });
  await api('/v1/sync/leave', { method: 'POST', body: { handoff: {}, release: [] } });
  assert.ok(seen.every(r => r.headers['X-Kapi-CSRF'] === 'tok123' && r.cache === 'no-store'));
});

test('sync health: healthy, then each problem raises the level with a readable reason and an action', () => {
  const now = 1763500000 + 60;
  const ok = syncHealth(ownerStatus({ waits: {} }), now);
  assert.equal(ok.level, 'ok');
  assert.deepEqual(ok.items, []);
  assert.equal(syncHealth({ enabled: false }, now).level, 'off');
  const stopped = syncHealth(ownerStatus({ worker_on: false, waits: {} }), now);
  assert.equal(stopped.level, 'warn');
  assert.equal(stopped.items[0].action, 'resume');
  assert.match(stopped.items[0].message, /Eşitleme durduruldu/);
  const stale = syncHealth(ownerStatus({ waits: {} }), 1763500000 + 3600);
  assert.match(stale.items[0].message, /Son tarama .*kapi çalışıyor mu/);
  const waiting = syncHealth(ownerStatus({ waits: { gap: 2, epoch: 1 } }), now);
  assert.match(waiting.items[0].message, /^3 paket sırasını bekliyor/);
  const bad = syncHealth(ownerStatus({ waits: {}, fork_revision: 9, worker: { scan_at: 1763500000, applied_total: 0, error: 'FOLDER_UNREADABLE' }, halted: [{ author: 'dev2', code: 'SIGNATURE' }] }), now);
  assert.equal(bad.level, 'bad');
  assert.equal(bad.items.filter(i => i.level === 'bad').length, 3);
  const full = syncHealth(ownerStatus({ waits: {}, queue: { head: 9, sealed_through: 9, published_through: 9, records: QUEUE_LIMIT * 0.9, bytes: 1 } }), now);
  assert.match(full.items[0].message, /Kuyruk dolmak üzere/);
  const owner = syncHealth(ownerStatus({ waits: {}, leave_requests: [{ device_id: 'dev2' }], activitywatch_missing: 2 }), now);
  assert.deepEqual(owner.items.map(i => i.action), ['requests', 'activitywatch']);
  // Üye cihazda owner işleri gösterilmez.
  assert.equal(syncHealth(ownerStatus({ owner: false, waits: {}, leave_requests: [{ device_id: 'x' }], activitywatch_missing: 2 }), now).items.length, 0);
  const baseline = syncHealth(ownerStatus({ waits: {}, baseline: [{ source: 'lastfm', phase: 'exporting' }] }), now);
  assert.equal(baseline.level, 'ok');
  assert.equal(baseline.items[0].level, 'info');
});

test('sync pipeline: steps behind the head; the server step only with a push target', () => {
  const steps = syncPipeline(ownerStatus());
  assert.deepEqual(steps.map(s => [s.key, s.seq, s.behind]), [['written', 5, 0], ['sealed', 4, 1], ['published', 4, 1]]);
  const withPush = syncPipeline(ownerStatus({ push: { url: 'https://x', server_device_id: 'srv', server_status: 'active', acked_through: 2 } }));
  assert.deepEqual(withPush.at(-1), { key: 'server', label: 'Sunucu aldı', seq: 2, behind: 3 });
});

test('status shows the health band, the device map and the record journey; resume from the band', async t => {
  let st = ownerStatus({ worker_on: false, waits: {}, worker: { scan_at: Math.floor(Date.now() / 1000), applied_total: 3, error: null }, devices: [device('own', { is_self: true, name: 'Masaüstü' }), device('dev2', { name: 'Dizüstü' }), device('dev3', { name: 'Eski', status: 'revoked' })] });
  const f = setup(t, (path, options) => {
    if (path === '/v1/sync/resume') { st = { ...st, worker_on: true }; return Promise.resolve({}); }
    return Promise.resolve(st);
  });
  const view = await syncView(f.ctx);
  t.after(view.dispose);
  const all = walk(view.node);
  const band = all.find(n => n.className === 'card sync-health');
  assert.equal(band.attrs['data-level'], 'warn');
  assert.match(band.textContent, /Dikkat gerekiyor/);
  assert.match(band.textContent, /Eşitleme durduruldu/);
  const map = all.find(n => n.className === 'sync-map');
  assert.match(map.textContent, /Masaüstü.*Ortak klasör.*\/srv\/kapi.*Dizüstü.*Eski/);
  assert.deepEqual(walk(map).filter(n => n.className === 'sync-node').map(n => n.attrs['data-state']), ['active', 'active', 'revoked']);
  const flow = all.find(n => n.className === 'sync-flow');
  assert.match(flow.textContent, /Kaydedildi#5.*Şifrelendi#4.*1 kayıt geride/);
  assert.ok(walk(view.node).some(n => n.tag === 'meter' && n.attrs['aria-label'] === 'Kuyruk doluluğu'));
  // Şeritteki "Sürdür" çalıştırıcıyı sürdürür.
  click(band, 'Sürdür');
  await tick();
  assert.ok(f.calls.some(c => c.path === '/v1/sync/resume' && c.method === 'POST'));
  await tick();
  const band2 = walk(view.node).find(n => n.className === 'card sync-health');
  assert.equal(band2.attrs['data-level'], 'ok');
  assert.match(band2.textContent, /Senkron sağlıklı/);
});

test('server role: role-based lead, order connect → requests → relay → status, technical details disclosure, no UUIDs', async t => {
  const f = setup(t, async () => ownerStatus({ instance_role: 'server', relay: { bytes: 10, packets: 1 }, devices: [device('own', { is_self: true, name: 'Sunucu' }), device('3f1c9a52-0000-4000-8000-000000000002', { name: 'Dizüstü' })] }));
  const view = await syncView(f.ctx);
  const nodes = walk(view.node);
  assert.match(view.node.textContent, /Bilgisayarlarını bu sunucuya bağla; onlardan gelen veri burada şifreli saklanır\./);
  assert.doesNotMatch(view.node.textContent, /kapi sync/);
  const body = nodes.find(n => n.className === 'stack' && n.children.some(c => c.className === 'card'));
  const at = pred => body.children.findIndex(c => walk(c).some(pred));
  const connect = at(n => n.tag === 'h2' && n.textContent === 'Bilgisayarını bağla'), relay = at(n => n.attrs?.['data-slot'] === 'relay'), status = at(n => n.className === 'card sync-technical');
  assert.ok(connect === 0 && connect < relay && relay < status, `sıra: ${connect},${relay},${status}`);
  const technical = nodes.find(n => n.className === 'card sync-technical');
  assert.ok(technical, 'teknik ayrıntılar kartı');
  assert.ok(walk(technical).some(n => n.tag === 'summary' && n.textContent === 'Teknik ayrıntılar'));
  assert.ok(walk(technical).includes(byId(view.node, 'sync-folder-field')), 'klasör alanı teknik ayrıntılar altında');
  assert.doesNotMatch(view.node.textContent, /3f1c9a52-0000|\bown\b/);
  assert.doesNotMatch(view.node.textContent, /Çalıştırıcı|mühür|owner|\(desktop\)|\(server\)|\(force\)/i);
  view.dispose();
});

test('desktop role keeps the folder form visible and the command-line lead as real <code> elements', async t => {
  const f = setup(t, async () => ownerStatus());
  const view = await syncView(f.ctx);
  const lead = walk(view.node).find(n => n.className === 'lede');
  assert.ok(lead.children.some(c => c.tag === 'code' && c.textContent === 'kapi sync'));
  assert.doesNotMatch(lead.textContent, /`/);
  assert.ok(!walk(view.node).some(n => n.className === 'card sync-technical'));
  view.dispose();
});

test('leave handover targets show Turkish role names, not raw (desktop)/(server)', async t => {
  const f = setup(t, async () => memberStatus());
  const view = await syncView(f.ctx);
  const options = walk(view.node).filter(n => n.tag === 'option').map(n => n.textContent);
  assert.ok(options.includes('Devret: Sunucu (sunucu)'), options.join('|'));
  assert.doesNotMatch(options.join('|'), /\((desktop|server)\)/);
  view.dispose();
});

test('server role: the Departures card shows names only, never device UUIDs (desktop role still shows the ID)', async t => {
  const UUID = '3f1c9a52-0000-4000-8000-000000000002';
  const req = { device_id: UUID, name: 'Dizüstü', state: 'requested', sources: ['lastfm'], pending_handoffs: [] };
  const nameless = { device_id: '3f1c9a52-0000-4000-8000-000000000009', state: 'announced', sources: [], pending_handoffs: [] };
  const state = role => ownerStatus({ instance_role: role, leave_requests: [req, nameless], leave_auto: { events: [{ device_id: nameless.device_id, granted: [] }], error: null }, devices: [device('own', { is_self: true }), device(UUID, { name: 'Dizüstü' })], leave: null, leave_options: null, left_group: false, push: null });
  const server = await syncView(setup(t, async () => state('server')).ctx);
  assert.match(server.node.textContent, /Dizüstü/);
  assert.match(server.node.textContent, /Adsız cihaz/);
  assert.doesNotMatch(server.node.textContent, /3f1c9a52-0000/);
  server.dispose();
  const desktop = await syncView(setup(t, async () => state('desktop')).ctx);
  assert.match(desktop.node.textContent, /3f1c9a52-0000-4000-8000-000000000002/);
  desktop.dispose();
});

test('ui.submit and confirmAction format errors via optional explain and sync-text no longer exports run', async t => {
  const ui = await import('../assets/views/ui.js');
  const syncText = await import('../assets/views/sync-text.js');
  assert.equal('run' in syncText, false);
  assert.equal(syncText.explain, ui.explain);

  const f = setup(t, async () => { throw Object.assign(new Error('ham detay'), { code: 'ACCOUNT_PASSWORD_WRONG' }); });
  const view = await accountView(f.ctx);
  byId(view.node, 'rotate-password-field').value = 'yanlis-parola';
  click(view.node, 'Yeni kurtarma anahtarı üret');
  const dialog = f.doc.body.children.at(-1);
  click(dialog, 'Yenile'); await tick();
  assert.equal(dialog.open, true);
  assert.match(dialog.textContent, /Parola yanlış\./);
  assert.doesNotMatch(dialog.textContent, /ham detay/);
  view.dispose();

  const btn = ui.el('button', { type: 'button' }, 'Gönder');
  const err = ui.errorBox();
  err.isConnected = true;
  await ui.submit(btn, err, async () => {
    assert.equal(btn.disabled, true);
    throw Object.assign(new Error('ham'), { code: 'PAIR_FINGERPRINT' });
  }, { explain: ui.explain });
  assert.equal(btn.disabled, false);
  assert.equal(err.hidden, false);
  assert.match(err.textContent, /Parmak izi eşleşmedi/);

  err.hidden = true;
  await ui.submit(btn, err, async () => {
    throw Object.assign(new Error('aborted'), { name: 'AbortError', code: 'PAIR_FINGERPRINT' });
  }, { explain: ui.explain });
  assert.equal(err.hidden, true);
});

test('owner waiting card offers explicit cancel with pair_id and ignores stale cancel response', async t => {
  let inviteNo = 0;
  let releaseFirstReject;
  const firstReject = new Promise(resolve => { releaseFirstReject = resolve; });
  const f = setup(t, async (path, options) => {
    if (path === '/v1/sync/status') return ownerStatus({ pairing: { pair_id: 'p-old', state: 'open', attempts: 0, owner_fingerprint: FP } });
    if (path === '/v1/sync/invite') {
      inviteNo++;
      return { pair_id: inviteNo === 1 ? 'p-new' : 'p-next', invite: `INV-${inviteNo}`, owner_fingerprint: FP, expires_at: 1763500600 };
    }
    if (path === '/v1/sync/reject') {
      if (options.body?.pair_id === 'p-old') {
        await firstReject;
        throw Object.assign(new Error('conflict'), { code: 'PAIR_STATE' });
      }
      return null;
    }
    return ownerStatus();
  });
  const view = await syncView(f.ctx);
  t.after(view.dispose);
  assert.equal(buttons(view.node, 'Eşleştirmeyi iptal et').length, 1);

  // Start cancel for p-old (in flight), then start a new invite p-new before p-old resolves.
  click(view.node, 'Eşleştirmeyi iptal et');
  await Promise.resolve();
  const rejectCall = f.calls.find(c => c.path === '/v1/sync/reject');
  assert.deepEqual(rejectCall.body, { pair_id: 'p-old' });

  click(view.node, 'Davet oluştur');
  await tick();
  assert.ok(walk(view.node).some(x => x.tag === 'textarea' && x.value === 'INV-1'));

  // Release the stale reject failure for p-old: it must NOT touch p-new's UI or show an error.
  releaseFirstReject();
  await tick();
  assert.ok(walk(view.node).some(x => x.tag === 'textarea' && x.value === 'INV-1'));
  assert.doesNotMatch(view.node.textContent, /adım sırasını kontrol et/);

  // Cancelling p-new sends pair_id: 'p-new'.
  click(view.node, 'Eşleştirmeyi iptal et');
  await tick();
  const rejectNew = f.calls.filter(c => c.path === '/v1/sync/reject').at(-1);
  assert.deepEqual(rejectNew.body, { pair_id: 'p-new' });
  assert.match(f.notes.at(-1).message, /Eşleştirme iptal edildi/);
});

test('joiner waiting card offers explicit cancel in requested/confirmed and ignores stale cancel response', async t => {
  let joinNo = 0;
  let releaseOldCancel;
  const oldCancel = new Promise(resolve => { releaseOldCancel = resolve; });
  const f = setup(t, async (path, options) => {
    if (path === '/v1/sync/status') return { enabled: false, folder: null, pairing: null, join: { pair_id: 'j-old', state: 'requested', attempts: 0, request: 'REQ-OLD', owner_fingerprint: FP, sign_fingerprint: 'cd'.repeat(32), kx_fingerprint: 'ef'.repeat(32) } };
    if (path === '/v1/sync/join') {
      joinNo++;
      return { pair_id: `j-${joinNo}`, request: `REQ-${joinNo}`, owner_fingerprint: FP, sign_fingerprint: 'cd'.repeat(32), kx_fingerprint: 'ef'.repeat(32) };
    }
    if (path === '/v1/sync/join-confirm') return { confirm: 'CONF-1' };
    if (path === '/v1/sync/join-cancel') {
      if (options.body?.pair_id === 'j-old') {
        await oldCancel;
        throw Object.assign(new Error('conflict'), { code: 'PAIR_UNKNOWN' });
      }
      return null;
    }
    return null;
  });
  const view = await syncView(f.ctx);
  t.after(view.dispose);
  assert.equal(buttons(view.node, 'Eşleştirmeyi iptal et').length, 1);

  // Start cancel for j-old, start new join j-1 while cancel is in flight.
  click(view.node, 'Eşleştirmeyi iptal et');
  await Promise.resolve();
  assert.deepEqual(f.calls.find(c => c.path === '/v1/sync/join-cancel').body, { pair_id: 'j-old' });

  byId(view.node, 'join-folder-field').value = '/srv/j';
  byId(view.node, 'join-invite').value = 'INV-NEW';
  byId(view.node, 'join-owner-fp-field').value = 'ABAB';
  click(view.node, 'İsteği oluştur');
  await tick();
  assert.ok(walk(view.node).some(x => x.tag === 'textarea' && x.value === 'REQ-1'));

  // Release stale cancel for j-old: j-1 must stay untouched.
  releaseOldCancel();
  await tick();
  assert.ok(walk(view.node).some(x => x.tag === 'textarea' && x.value === 'REQ-1'));
  assert.doesNotMatch(view.node.textContent, /açık bir eşleştirme yok/);

  // Advance to confirmed, verify cancel button still works and sends pair_id: 'j-1'.
  byId(view.node, 'join-offer').value = 'OFF-1';
  click(view.node, 'Doğrulamayı üret');
  await tick();
  assert.equal(buttons(view.node, 'Eşleştirmeyi iptal et').length, 1);
  click(view.node, 'Eşleştirmeyi iptal et');
  await tick();
  const lastCancel = f.calls.filter(c => c.path === '/v1/sync/join-cancel').at(-1);
  assert.deepEqual(lastCancel.body, { pair_id: 'j-1' });
  assert.match(f.notes.at(-1).message, /Eşleştirme iptal edildi/);
});
