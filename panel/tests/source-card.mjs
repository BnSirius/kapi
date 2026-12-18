import assert from 'node:assert/strict';
import test from 'node:test';
import { sourceCardContext } from '../assets/views/source-card.js';
import { el, card, check } from '../assets/views/ui.js';

const all = node => [node, ...node.children.flatMap(all)];
const find = (node, className) => all(node).find(item => item.className === className);
const deferred = () => { let resolve, reject; const promise = new Promise((a, b) => { resolve = a; reject = b; }); return { promise, resolve, reject }; };

function fixture(t, enabled = true, defer = false) {
  class Element {
    constructor(tag) { this.tag = tag; this.children = []; this.attrs = {}; this.handlers = {}; this.disabled = false; this.value = ''; }
    setAttribute(name, value) { this.attrs[name] = value; if (name === 'id') this.id = value; }
    getAttribute(name) { return this.attrs[name] ?? null; }
    removeAttribute(name) { delete this.attrs[name]; }
    addEventListener(name, handler) { this.handlers[name] = handler; }
    append(...children) { this.children.push(...children); }
    prepend(...children) { this.children.unshift(...children); }
    replaceChildren(...children) { this.children = []; this.append(...children); }
    get textContent() { return this.content ?? this.children.map(item => item.textContent).join(''); }
    set textContent(value) { this.children = []; this.content = value; }
  }
  for (const [name, value] of Object.entries({ Node: Element, document: { createElement: tag => new Element(tag), createTextNode: text => Object.assign(new Element('#text'), { textContent: text }) } })) {
    const old = Object.getOwnPropertyDescriptor(globalThis, name);
    Object.defineProperty(globalThis, name, { configurable: true, writable: true, value });
    t.after(() => { if (old) Object.defineProperty(globalThis, name, old); else delete globalThis[name]; });
  }
  const calls = [], controller = new AbortController();
  let handler = async () => ({ settings: { enabled: !enabled } });
  let refreshes = 0;
  const shell = sourceCardContext({ signal: controller.signal, refreshOverview() { refreshes++; }, api: async (path, options = {}) => { calls.push({ path, ...options }); return handler(path, options); } }, { name: 'fixture' });
  const mount = () => {
    const setting = check('fixture-enabled', 'Veri al', enabled);
    const password = el('input', { type: 'password' });
    const poll = el('input', { type: 'number' }); poll.value = '77';
    const save = el('button', { type: 'submit' }, 'Kaydet');
    const node = shell.wrap(card('Fixture', el('form', {}, setting.node, password, poll, save)), { description: 'Yapay açıklama', enabledId: 'fixture-enabled' });
    const toggle = all(node).find(item => item.attrs.role === 'switch');
    t.after(shell.dispose);
    return { shell, node, toggle, password, poll, save, setting, controller, calls, handler: fn => { handler = fn; }, refreshes: () => refreshes, disclosure: find(node, 'source-card-disclosure'), body: find(node, 'source-card-body') };
  };
  return defer ? { shell, handler: fn => { handler = fn; }, calls, mount } : mount();
}

test('cards begin collapsed, retain enabled state, and use separate native buttons', t => {
  const f = fixture(t);
  assert.equal(f.body.hidden, true); assert.equal(f.body.inert, true);
  assert.equal(f.disclosure.tag, 'button'); assert.equal(f.disclosure.attrs['aria-expanded'], 'false');
  assert.equal(f.disclosure.attrs['aria-controls'], f.body.id);
  assert.equal(f.toggle.tag, 'button'); assert.equal(f.toggle.attrs['aria-checked'], 'true');
  assert.equal(f.toggle.attrs['aria-label'], 'Fixture etkin');
  assert.equal(f.setting.node.hidden, true);
  assert.equal(f.calls.length, 0);
  f.disclosure.handlers.click();
  assert.equal(f.body.hidden, false); assert.equal(f.body.inert, false);
  assert.equal(f.disclosure.attrs['aria-expanded'], 'true');
});

test('switch sends enabled only, preserves drafts, blocks duplicates and does not open settings', async t => {
  const f = fixture(t), response = deferred();
  f.handler(() => response.promise);
  f.password.value = 'synthetic-unsaved-token';
  const pending = f.toggle.handlers.click();
  assert.deepEqual(f.calls, [{ path: '/v1/sources/fixture', method: 'PUT', body: { enabled: false } }]);
  assert.equal(f.toggle.disabled, true); assert.equal(f.save.disabled, true);
  await f.toggle.handlers.click(); assert.equal(f.calls.length, 1);
  response.resolve({ settings: { enabled: false } }); await pending;
  assert.equal(f.toggle.attrs['aria-checked'], 'false'); assert.equal(f.setting.input.checked, false);
  assert.equal(f.password.value, 'synthetic-unsaved-token'); assert.equal(f.poll.value, '77');
  assert.equal(f.body.hidden, true); assert.equal(f.save.disabled, false); assert.equal(f.refreshes(), 1);
});

test('failed toggle keeps the last confirmed state and never displays remote messages', async t => {
  const f = fixture(t, false);
  f.handler(async () => { throw new Error('private-token <script>'); });
  await f.toggle.handlers.click();
  assert.equal(f.toggle.attrs['aria-checked'], 'false'); assert.equal(f.toggle.disabled, false);
  assert.equal(all(f.node).find(item => item.attrs.role === 'alert').hidden, false);
  assert.doesNotMatch(f.node.textContent, /private-token|<script>/); assert.equal(f.refreshes(), 0);
});

test('collapse erases password fields and makes settings unfocusable without changing other drafts', t => {
  const f = fixture(t);
  f.disclosure.handlers.click(); f.password.value = 'synthetic-secret'; f.password.setAttribute('value', 'synthetic-secret');
  f.disclosure.handlers.click();
  assert.equal(f.password.value, ''); assert.equal(f.password.getAttribute('value'), null);
  assert.equal(f.poll.value, '77'); assert.equal(f.body.hidden, true); assert.equal(f.body.inert, true);
  assert.equal(f.calls.length, 0);
});

test('a form request locks the switch and its confirmed response synchronizes it', async t => {
  const f = fixture(t, false), response = deferred(); f.handler(() => response.promise);
  const pending = f.shell.ctx.api('/v1/sources/fixture', { method: 'PUT', body: { enabled: true, poll_seconds: 30 } });
  assert.equal(f.toggle.disabled, true); await f.toggle.handlers.click(); assert.equal(f.calls.length, 1);
  response.resolve({ settings: { enabled: true } }); await pending;
  assert.equal(f.toggle.attrs['aria-checked'], 'true'); assert.equal(f.setting.input.checked, true);
});

for (const mode of ['dispose', 'abort']) test(`${mode} prevents queued changes and late DOM updates`, async t => {
  const f = fixture(t), response = deferred(); f.handler(() => response.promise);
  f.password.value = 'synthetic-secret';
  const pending = f.toggle.handlers.click();
  if (mode === 'dispose') f.shell.dispose(); else f.controller.abort();
  assert.equal(f.password.value, ''); assert.equal(f.toggle.disabled, true);
  const before = f.node.textContent;
  response.resolve({ settings: { enabled: false } }); await pending;
  assert.equal(f.node.textContent, before); assert.equal(f.calls.length, 1); assert.equal(f.refreshes(), 0);
  await f.toggle.handlers.click(); assert.equal(f.calls.length, 1);
  assert.equal(f.save.disabled, true);
});

async function owned(t, ownership, enabled = true) {
  const f = fixture(t, enabled, true);
  f.handler(async () => ({ settings: { enabled }, ownership }));
  await f.shell.ctx.api('/v1/sources/fixture');
  f.calls.length = 0;
  return f.mount();
}

test('a source collected by another device says so on the card and locks its actions', async t => {
  const f = await owned(t, { owner: 'peer', generation: 1, owner_label: 'Dizüstü cihazında', local: false, collector: { device_id: 'peer', name: 'Dizüstü', is_self: false } });
  const note = find(f.node, 'hint source-card-collector');
  assert.equal(note.hidden, false);
  assert.equal(note.textContent, 'Bu kaynağı şu an Dizüstü topluyor; bu cihaz toplamıyor.');
  assert.equal(find(f.node, 'source-card-state').textContent, 'Başka cihazda');
  assert.equal(f.node.getAttribute('data-collected-elsewhere'), 'true');
  assert.equal(f.node.getAttribute('data-enabled'), 'false');
  assert.equal(f.toggle.disabled, true); assert.equal(f.save.disabled, true); assert.equal(f.poll.disabled, true);
  await f.toggle.handlers.click(); assert.equal(f.calls.length, 0);
});

test('a handoff in flight is not shown as collecting, and a local source shows no note', async t => {
  const wait = await owned(t, { owner: null, generation: 1, owner_label: 'Devredilmeyi bekliyor', local: false });
  assert.equal(find(wait.node, 'hint source-card-collector').textContent, 'Kaynak devredilmeyi bekliyor; bu cihaz toplamıyor.');
  const mine = await owned(t, { owner: 'me', generation: 1, owner_label: 'Bu cihazda toplanıyor', local: true, collector: { device_id: 'me', name: 'Ben', is_self: true } });
  assert.equal(find(mine.node, 'hint source-card-collector').hidden, true);
  assert.equal(find(mine.node, 'source-card-state').textContent, 'Bağlı');
  assert.equal(mine.node.getAttribute('data-collected-elsewhere'), 'false');
  assert.equal(mine.save.disabled, false); assert.equal(mine.toggle.disabled, false);
});

test('needs_reconnect shows a prominent warning and the action opens the settings', async t => {
  const f = await owned(t, { owner: 'me', generation: 2, owner_label: 'Bu cihazda toplanıyor', local: true, needs_reconnect: true, collector: { device_id: 'me', name: 'Ben', is_self: true } });
  const warn = find(f.node, 'source-card-alert');
  assert.equal(warn.hidden, false);
  assert.match(warn.textContent, /sunucuya devredildi; hesap bilgileri taşınmaz, burada yeniden bağlaman gerekiyor/);
  assert.equal(f.body.hidden, true);
  const open = all(warn).find(item => item.tag === 'button');
  assert.equal(open.attrs.type, 'button');
  open.handlers.click();
  assert.equal(f.node.getAttribute('data-open'), 'true'); assert.equal(f.disclosure.attrs['aria-expanded'], 'true');
  const calm = await owned(t, { owner: 'me', generation: 2, owner_label: 'Bu cihazda toplanıyor', local: true, collector: { device_id: 'me', name: 'Ben', is_self: true } });
  assert.equal(find(calm.node, 'source-card-alert').hidden, true);
});

test('a failing source shows an alert strip inside the card, even while switched off; card titles are h3', t => {
  const f = fixture(t, false);
  const strip = find(f.node, 'source-card-alert');
  assert.equal(strip.hidden, true);
  f.shell.update({ sources: { [f.shell.name ?? 'fixture']: { state: 'error', reason: 'lastfm_invalid_key' } } });
  assert.equal(strip.hidden, false);
  assert.match(strip.textContent, /API anahtarı geçersiz/);
  assert.ok(all(strip).some(item => item.tag === 'button' && item.textContent === 'Bağlantı ayarlarını aç'));
  assert.ok(all(f.node).includes(strip), 'the strip lives inside the card node');
  assert.equal(find(f.node, 'source-card-header').children.find(item => item.tag === 'h3').tag, 'h3');
  f.shell.update({ sources: { fixture: { state: 'ok' } } });
  assert.equal(strip.hidden, true);
});

test('handover warning and a failing status share one strip (handover first); degraded shows a yellow Partly chip', async t => {
  const f = await owned(t, { owner: 'me', generation: 2, owner_label: 'Bu cihazda toplanıyor', local: true, needs_reconnect: true, collector: { device_id: 'me', name: 'Ben', is_self: true } });
  f.shell.update({ sources: { fixture: { state: 'degraded' } } });
  assert.equal(all(f.node).filter(item => item.className === 'source-card-alert').length, 1);
  assert.equal(all(f.node).filter(item => item.tag === 'button' && item.textContent === 'Bağlantı ayarlarını aç').length, 1);
  assert.match(find(f.node, 'source-card-alert').textContent, /sunucuya devredildi/);
  const calm = await owned(t, { owner: 'me', generation: 2, owner_label: 'Bu cihazda toplanıyor', local: true, collector: { device_id: 'me', name: 'Ben', is_self: true } });
  calm.shell.update({ sources: { fixture: { state: 'degraded' } } });
  const chip = find(calm.node, 'source-card-state');
  assert.equal(chip.textContent, 'Kısmen'); assert.equal(chip.attrs['data-tone'], 'warn');
  assert.match(find(calm.node, 'source-card-alert').textContent, /kısmen çalışıyor/);
});

test('handed-off source with a failing status shows a warning "Yeniden bağla", not a red "Hata"', async t => {
  const f = await owned(t, { owner: 'me', generation: 2, owner_label: 'Bu cihazda toplanıyor', local: true, needs_reconnect: true, collector: { device_id: 'me', name: 'Ben', is_self: true } });
  f.shell.update({ sources: { fixture: { state: 'error', reason: 'lastfm_invalid_key' } } });
  const chip = find(f.node, 'source-card-state');
  assert.equal(chip.textContent, 'Yeniden bağla'); assert.equal(chip.attrs['data-tone'], 'warn');
  assert.equal(find(f.node, 'source-card-alert').attrs['data-tone'], 'warn');
  const calm = await owned(t, { owner: 'me', generation: 2, owner_label: 'Bu cihazda toplanıyor', local: true, collector: { device_id: 'me', name: 'Ben', is_self: true } });
  calm.shell.update({ sources: { fixture: { state: 'error', reason: 'lastfm_invalid_key' } } });
  assert.equal(find(calm.node, 'source-card-state').textContent, 'Hata');
});
