import assert from 'node:assert/strict';
import test from 'node:test';
import { api, ApiError, passwordRequiredText } from '../assets/api.js';
import { grantRows, grantsCard, isGrantSession, passwordRequired } from '../assets/views/panel-grants.js';

function setGlobal(t, name, value) {
  const old = Object.getOwnPropertyDescriptor(globalThis, name);
  Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
  t.after(() => { if (old) Object.defineProperty(globalThis, name, old); else delete globalThis[name]; });
}

const walk = node => [node, ...node.children.flatMap(walk)];

function dom(t) {
  class Element {
    constructor(tag) { this.tag = tag; this.children = []; this.attrs = {}; this.handlers = {}; this.value = ''; this.disabled = false; this.isConnected = true; }
    setAttribute(name, value) { this.attrs[name] = value; }
    addEventListener(name, fn) { this.handlers[name] = fn; }
    append(...nodes) { this.children.push(...nodes); }
    replaceChildren(...nodes) { this.children = []; this.append(...nodes); }
    remove() { this.isConnected = false; }
    showModal() { this.open = true; }
    close() { this.open = false; this.handlers.close?.(); }
    set textContent(value) { this.children = []; this.content = String(value); }
    get textContent() { return this.content ?? this.children.map(child => child.textContent).join(''); }
  }
  const body = new Element('body');
  setGlobal(t, 'Node', Element);
  setGlobal(t, 'document', { body, cookie: '', createElement: tag => new Element(tag), createTextNode: value => Object.assign(new Element('#text'), { textContent: value }) });
  return body;
}

const grant = (extra = {}) => ({
  id: 'g1', device_id: 'dev-1', device_name: 'Dizüstü', created_at: '2026-12-01T10:00:00Z',
  last_used_at: '2026-12-02T10:00:00Z', expires_at: '2027-03-02T10:00:00Z', ...extra,
});

test('only a session that says grant:true is a one-click session', () => {
  assert.equal(isGrantSession({ authenticated: true, locked: false, grant: true }), true);
  for (const session of [{ authenticated: true, locked: false }, { authenticated: false, grant: true }, { authenticated: true, grant: 'yes' }, null, undefined]) {
    assert.equal(isGrantSession(session), false);
  }
});

test('a PASSWORD_REQUIRED 403 reads "needs your password", other 403 stay the generic text', async t => {
  setGlobal(t, 'document', { cookie: '' });
  let payload = { code: 'PASSWORD_REQUIRED', detail: 'x' };
  t.mock.method(globalThis, 'fetch', async () => Response.json(payload, { status: 403 }));
  const failure = await api('/v1/tokens', { method: 'POST', body: {} }).catch(error => error);
  assert.ok(failure instanceof ApiError);
  assert.deepEqual([failure.status, failure.code], [403, 'PASSWORD_REQUIRED']);
  assert.equal(failure.message, passwordRequiredText());
  assert.match(failure.message, /parola ister/);
  assert.equal(passwordRequired(failure), true);
  payload = { code: 'FORBIDDEN' };
  const other = await api('/v1/tokens', { method: 'POST', body: {} }).catch(error => error);
  assert.notEqual(other.message, passwordRequiredText());
  assert.equal(passwordRequired(other), false);
});

test('rows keep only well-formed grants and never show a secret or a digest', () => {
  const rows = grantRows([grant({ secret: 'S', secret_hash: 'H' }), { id: 7 }, null, { id: '' }, grant({ id: 'g2', device_name: undefined })]);
  assert.deepEqual(rows.map(r => r.id), ['g1', 'g2']);
  assert.equal(rows[0].device, 'Dizüstü');
  assert.equal(rows[1].device, 'dev-1');
  assert.ok(!JSON.stringify(rows).includes('"S"') && !JSON.stringify(rows).includes('"H"'));
  assert.deepEqual(grantRows('x'), []);
});

test('the card lists device, created, last used and expiry, and revoking asks first', async t => {
  const body = dom(t);
  const calls = [];
  let list = [grant()];
  const ctx = { signal: new AbortController().signal, notify: () => {}, api: async (path, options = {}) => {
    calls.push([options.method ?? 'GET', path]);
    if (options.method === 'DELETE') { list = []; return null; }
    return list;
  } };
  const view = await grantsCard(ctx);
  const text = view.node.textContent;
  assert.match(text, /Tek tık girişleri/);
  assert.match(text, /Dizüstü/);
  assert.match(text, /Oluşturulma/);
  assert.match(text, /Son kullanım/);
  assert.match(text, /Süresi biter/);
  assert.match(text, /90 günde biter/);
  const revoke = walk(view.node).find(n => n.tag === 'button' && n.textContent === 'Girişi iptal et');
  revoke.handlers.click();
  assert.deepEqual(calls, [['GET', '/v1/panel/grants']], 'nothing is sent before the confirmation');
  const dialog = body.children.find(n => n.tag === 'dialog' && n.open);
  assert.match(dialog.textContent, /parolasız açamaz/);
  walk(dialog).find(n => n.tag === 'button' && n.textContent === 'İptal et').handlers.click();
  for (let i = 0; i < 20; i++) await Promise.resolve();
  assert.deepEqual(calls.at(-2), ['DELETE', '/v1/panel/grants/g1']);
  assert.deepEqual(calls.at(-1), ['GET', '/v1/panel/grants']);
  assert.match(view.node.textContent, /Tek tık girişi yok/);
  view.dispose();
});

test('no card where the route does not exist; a one-click session sees only the password note', async t => {
  dom(t);
  const signal = new AbortController().signal;
  const fail = (status, code = '') => Object.assign(new ApiError('x', status), { code });
  const notFound = await grantsCard({ signal, notify() {}, api: async () => { throw fail(404, 'NOT_FOUND'); } });
  assert.equal(notFound, null);
  const locked = await grantsCard({ signal, notify() {}, api: async () => { throw fail(403, 'PASSWORD_REQUIRED'); } });
  const text = locked.node.textContent;
  assert.match(text, /parola ister/);
  assert.equal(walk(locked.node).some(n => n.tag === 'button'), false);
  const broken = await grantsCard({ signal, notify() {}, api: async () => { throw fail(503, 'LOCKED'); } });
  assert.ok(broken.node);
});
