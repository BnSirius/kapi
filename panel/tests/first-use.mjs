// İlk kullanım denetimi: kaynak reddinin nedeni, eksik ayarda kartı açma, ham kod göstermeme, boş genel bakış.
import assert from 'node:assert/strict';
import test from 'node:test';
import { api, ApiError } from '../assets/api.js';
import { reasonText, knownReason, fieldReasonText } from '../assets/views/reasons.js';
import { sourceCardContext, switchFailureText } from '../assets/views/source-card.js';
import { el, card, check, field } from '../assets/views/ui.js';

const all = node => [node, ...node.children.flatMap(all)];
const find = (node, className) => all(node).find(item => item.className === className);
const fail = (status, reason = '', message = 'ham') => Object.assign(new ApiError(message, status), { reason });

function dom(t) {
  class Element {
    constructor(tag) { this.tag = tag; this.children = []; this.attrs = {}; this.handlers = {}; this.disabled = false; this.value = ''; }
    setAttribute(name, value) { this.attrs[name] = value; if (name === 'id') this.id = value; }
    getAttribute(name) { return this.attrs[name] ?? null; }
    removeAttribute(name) { delete this.attrs[name]; }
    addEventListener(name, handler) { this.handlers[name] = handler; }
    append(...children) { for (const child of children) { child.parentElement = this; this.children.push(child); } }
    prepend(...children) { this.children.unshift(...children); }
    replaceChildren(...children) { this.children = []; this.append(...children); }
    get textContent() { return this.content ?? this.children.map(item => item.textContent).join(''); }
    set textContent(value) { this.children = []; this.content = value; }
  }
  for (const [name, value] of Object.entries({ Node: Element, document: { cookie: '', createElement: tag => new Element(tag), createTextNode: text => Object.assign(new Element('#text'), { textContent: text }) } })) {
    const old = Object.getOwnPropertyDescriptor(globalThis, name);
    Object.defineProperty(globalThis, name, { configurable: true, writable: true, value });
    t.after(() => { if (old) Object.defineProperty(globalThis, name, old); else delete globalThis[name]; });
  }
}

// ---- reasonText ------------------------------------------------------------------------------------
test('reasonText maps known codes and never prints an unknown raw code', () => {
  assert.match(reasonText('aw_unreachable'), /ActivityWatch/);
  assert.match(reasonText('superproductivity_auth_required'), /token/i);
  assert.equal(reasonText('card_specific', { card_specific: 'Kartın kendi metni.' }), 'Kartın kendi metni.');
  for (const raw of ['totally_unknown_code_xyz', '<b>x</b>', '__proto__', 'constructor', 'toString', '', null, undefined, 42]) {
    const text = reasonText(raw);
    assert.equal(typeof text, 'string');
    assert.ok(text.length > 10);
    if (typeof raw === 'string' && raw) assert.ok(!text.includes(raw), `raw code leaked: ${raw}`);
  }
  assert.equal(knownReason('totally_unknown_code_xyz'), null);
  assert.equal(fieldReasonText('toString'), null);
  assert.match(fieldReasonText('invalid_user_agent'), /Gelişmiş/);
});

// ---- ApiError.reason -------------------------------------------------------------------------------
test('api() exposes only a well-formed snake_case reason', async t => {
  dom(t);
  for (const [reason, expected] of [['lastfm_username_required', 'lastfm_username_required'], ['Bad Reason!', ''], ['A'.repeat(10), ''], ['x'.repeat(65), ''], [7, ''], [undefined, '']]) {
    t.mock.method(globalThis, 'fetch', async () => Response.json({ detail: 'Last.fm kullanıcı adı gerekli', code: 'FIELD_INVALID', reason }, { status: 400 }));
    await assert.rejects(api('/v1/sources/lastfm', { method: 'PUT', body: {} }), error => error.status === 400 && error.reason === expected && error.code === 'FIELD_INVALID' && error.message === 'Last.fm kullanıcı adı gerekli');
    t.mock.restoreAll();
  }
});

// ---- switchFailureText -----------------------------------------------------------------------------
test('switch failure text: userMessage, known reason, ApiError message, never foreign errors', () => {
  assert.equal(switchFailureText(Object.assign(new Error('x'), { userMessage: 'Bizim metin' })), 'Bizim metin');
  assert.match(switchFailureText(fail(400, 'invalid_user_agent')), /User-Agent/);
  assert.match(switchFailureText(fail(429, '', 'Çok fazla deneme. Biraz bekleyip yeniden dene.')), /Çok fazla deneme/);
  assert.match(switchFailureText(fail(403, '', 'Bu işlem parola ister.')), /parola/);
  assert.match(switchFailureText(fail(400, '', 'geçersiz istek')), /Değişiklik doğrulanamadı/);
  assert.match(switchFailureText(fail(400, 'unknown_future_reason', 'Sunucunun kendi metni')), /Sunucunun kendi metni/);
  assert.match(switchFailureText(new Error('private-token')), /Değişiklik doğrulanamadı/);
  assert.doesNotMatch(switchFailureText(new Error('private-token')), /private-token/);
});

// ---- card switch -----------------------------------------------------------------------------------
function cardFixture(t, { stored, required, history, handler }) {
  dom(t);
  const calls = [];
  const controller = new AbortController();
  const answer = handler ?? (async path => (path === '/v1/sources' ? [{ name: 'fixture', status: {} }] : { settings: stored, status: {} }));
  const shell = sourceCardContext({ signal: controller.signal, refreshOverview() {}, notify() {}, api: async (path, options = {}) => { calls.push({ path, ...options }); return answer(path, options); } }, { name: 'fixture', required, history });
  const setting = check('fixture-enabled', 'Veri al', false);
  const user = el('input', { type: 'text' });
  const focused = [];
  const userField = field('fixture-user', 'Kullanıcı adı', user);
  user.focus = () => focused.push('fixture-user');
  const node = shell.wrap(card('Fixture', el('form', {}, setting.node, userField)), { description: 'Yapay', enabledId: 'fixture-enabled' });
  t.after(shell.dispose);
  return { shell, node, calls, focused, toggle: all(node).find(item => item.attrs.role === 'switch'), alert: all(node).find(item => item.attrs.role === 'alert'), body: find(node, 'source-card-body') };
}
const REQUIRED = [{ key: 'username', focus: 'fixture-user', message: 'Önce kullanıcı adını gir.', reasons: ['fixture_username_required'] }];

test('the switch shows the text of a known server reason', async t => {
  const f = cardFixture(t, { stored: { enabled: false, username: 'ok' }, required: REQUIRED, handler: async (path, options) => {
    if (options.method === 'PUT') throw fail(400, 'invalid_user_agent');
    return { settings: { enabled: false, username: 'ok' }, status: {} };
  } });
  await f.shell.ctx.api('/v1/sources/fixture');
  await f.toggle.handlers.click();
  assert.equal(f.alert.hidden, false);
  assert.match(f.alert.textContent, /User-Agent\) biçimi geçersiz/);
  assert.equal(f.toggle.attrs['aria-checked'], 'false');
});

test('a missing stored username opens the card and focuses the field instead of asking for history', async t => {
  const f = cardFixture(t, { stored: { enabled: false, username: '' }, required: REQUIRED, history: { all: true, previous: true, max: 36500 } });
  await f.shell.ctx.api('/v1/sources/fixture');
  const before = f.calls.length;
  assert.equal(f.body.hidden, true);
  await f.toggle.handlers.click();
  assert.equal(f.calls.length, before, 'no request at all: neither the history question (/v1/sources) nor a PUT');
  assert.equal(f.body.hidden, false, 'card opened');
  assert.deepEqual(f.focused, ['fixture-user']);
  assert.equal(f.alert.hidden, false);
  assert.equal(f.alert.textContent, 'Önce kullanıcı adını gir.');
  assert.equal(f.toggle.attrs['aria-checked'], 'false');
});

test('a server *_required reason opens the card too; a filled setting goes on to the history question', async t => {
  const f = cardFixture(t, { stored: { enabled: false, username: 'dolu' }, required: REQUIRED, handler: async (path, options) => {
    if (options.method === 'PUT') throw fail(400, 'fixture_username_required');
    return { settings: { enabled: false, username: 'dolu' }, status: {} };
  } });
  await f.shell.ctx.api('/v1/sources/fixture');
  await f.toggle.handlers.click();
  assert.equal(f.body.hidden, false);
  assert.deepEqual(f.focused, ['fixture-user']);
  assert.equal(f.alert.textContent, 'Önce kullanıcı adını gir.');

  const g = cardFixture(t, { stored: { enabled: false, username: 'dolu' }, required: REQUIRED, history: { all: true, previous: true, max: 36500 } });
  await g.shell.ctx.api('/v1/sources/fixture');
  const asked = g.toggle.handlers.click();
  await new Promise(resolve => setImmediate(resolve));
  assert.ok(g.calls.some(call => call.path === '/v1/sources'), 'history question is reached once nothing is missing');
  g.shell.dispose();
  await asked.catch(() => {});
});

// ---- genel bakış boş durumu ------------------------------------------------------------------------
test('overview keeps activity, source health and device editing in the three-band layout', async t => {
  dom(t);
  const { generalView } = await import('../assets/views/general.js');
  const calls = [];
  const ctx = {
    signal: new AbortController().signal, notify() {}, locked() {},
    async api(path, options) {
      calls.push([path, options]);
      return { id: 'fixture-device-001', name: options?.body?.name ?? 'Deneme cihazı' };
    },
    state: { status: { kapi: { paused: false }, sources: { activitywatch: { state: 'off' }, lastfm: { state: 'off' } } }, today: { apps: [], domains: [] }, now: {} },
  };
  const view = generalView(ctx);
  t.after(() => view.dispose());
  const empty = find(view.node, 'card empty-sources');
  const health = all(view.node).find(item => item.tag === 'section' && item.textContent.startsWith('ActivityWatch sağlığı'));
  assert.equal(empty.hidden, false);
  assert.match(empty.textContent, /Henüz kaynak bağlamadın/);
  assert.equal(all(empty).find(item => item.tag === 'a').attrs.href, '#/kaynaklar');
  assert.equal(health.hidden, true);
  // A failing Last.fm says why (its reason) and links to the sources.
  view.update({
    ...ctx.state,
    now: { listening: { title: 'Deneme parçası' } },
    status: { kapi: { paused: false }, sources: { activitywatch: { state: 'ok' }, lastfm: { state: 'error', reason: 'lastfm_invalid_key' } } },
  });
  assert.equal(empty.hidden, true);
  assert.equal(health.hidden, false);
  const sub = all(view.node).find(item => item.className === 'stat-issues');
  assert.ok(sub, 'attention lines');
  const issue = all(sub).find(item => item.className === 'stat-issue');
  assert.match(issue.textContent, /^Last\.fm · Hata$/);
  assert.match(issue.attrs.title, /API anahtarı geçersiz/);
  assert.ok(!sub.textContent.includes('lastfm_invalid_key') && !sub.textContent.includes(';'));
  assert.ok(all(sub).some(item => item.tag === 'a' && item.attrs.href === '#/kaynaklar'));
  const [activity, sourceAndDevice] = find(view.node, 'split overview-primary').children;
  assert.deepEqual(find(activity, 'now-grid').children.map(item => [item.attrs['data-source'], item.className]),
    [['music', 'now-item is-active'], ['watch', 'now-item'], ['usage', 'now-item'], ['games', 'now-item']]);
  assert.deepEqual(find(sourceAndDevice, 'health-list source-health').children.map(item => item.textContent),
    ['ActivityWatchVeri geliyor', 'Last.fmUyarı']);
  await Promise.resolve();
  const device = find(sourceAndDevice, 'overview-device');
  const summary = all(device).find(item => item.tag === 'summary');
  assert.match(summary.textContent, /Deneme cihazıfixture-…$/);
  assert.ok(!summary.textContent.includes('fixture-device-001'));
  all(device).find(item => item.id === 'device-name').value = 'Yeni cihaz adı';
  await find(device, 'device-form').handlers.submit({ preventDefault() {} });
  assert.deepEqual(calls.at(-1), ['/v1/device', { method: 'PUT', body: { name: 'Yeni cihaz adı' } }]);
  assert.match(summary.textContent, /Yeni cihaz adı/);
});

// ---- vault open failures on login ------------------------------------------------------------------
test('login failure text: wrong password vs old key file vs vault open failure', async t => {
  dom(t);
  const run = (status, body) => {
    t.mock.method(globalThis, 'fetch', async () => Response.json(body, { status }));
    return assert.rejects(api('/v1/panel/login', { method: 'POST', body: { password: 'x' }, login: true }), error => { run.error = error; return true; }).finally(() => t.mock.restoreAll());
  };
  await run(401, { detail: 'yetkisiz', code: 'UNAUTHORIZED' });
  assert.match(run.error.message, /Parola yanlış|Wrong password/);
  await run(401, {});
  assert.match(run.error.message, /Parola yanlış|Wrong password/);
  await run(409, { detail: 'x', code: 'VAULT_KEYFILE_OLD' });
  assert.equal(run.error.code, 'VAULT_KEYFILE_OLD');
  assert.match(run.error.message, /eski bir kapi sürümüyle oluşturulmuş.*Parolan doğru olabilir\.|older kapi version.*may be correct/);
  assert.doesNotMatch(run.error.message, /Parola yanlış|Wrong password/);
  await run(503, { detail: 'x', code: 'VAULT_OPEN_FAILED' });
  assert.equal(run.error.code, 'VAULT_OPEN_FAILED');
  assert.match(run.error.message, /parolada değil|not a password problem/);
});
