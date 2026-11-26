import assert from 'node:assert/strict';
import test from 'node:test';
import { sourceCardContext, historyField, historyPrompt, HISTORY_RULES } from '../assets/views/source-card.js';
import { el, card, check } from '../assets/views/ui.js';

// K17: kaynak açılırken "Eski geçmiş çekilsin mi?" sorusu, müzik geçişi ve "arka planda çekiliyor".
const all = node => [node, ...node.children.flatMap(all)];
const text = node => node.textContent;

function dom(t) {
  class Element {
    constructor(tag) { this.tag = tag; this.children = []; this.attrs = {}; this.handlers = {}; this.disabled = false; this.value = ''; this.style = {}; }
    setAttribute(name, value) { this.attrs[name] = value; if (['id', 'value'].includes(name)) this[name] = value; }
    getAttribute(name) { return this.attrs[name] ?? null; }
    removeAttribute(name) { delete this.attrs[name]; }
    addEventListener(name, handler) { this.handlers[name] = handler; }
    append(...children) { this.children.push(...children); }
    prepend(...children) { this.children.unshift(...children); }
    replaceChildren(...children) { this.children = []; this.append(...children); }
    remove() { this.removed = true; }
    focus() { this.focused = true; }
    showModal() { this.open = true; }
    close() { this.open = false; this.handlers.close?.(); }
    get textContent() { return this.content ?? this.children.map(item => item.textContent ?? '').join(''); }
    set textContent(value) { this.children = []; this.content = value; }
  }
  const body = new Element('body');
  for (const [name, value] of Object.entries({ Node: Element, document: { body, createElement: tag => new Element(tag), createTextNode: value => Object.assign(new Element('#text'), { content: value }) } })) {
    const old = Object.getOwnPropertyDescriptor(globalThis, name);
    Object.defineProperty(globalThis, name, { configurable: true, writable: true, value });
    t.after(() => { if (old) Object.defineProperty(globalThis, name, old); else delete globalThis[name]; });
  }
  return body;
}

const dialogOf = body => body.children.filter(item => item.tag === 'dialog' && item.open).at(-1);
const radios = dialog => all(dialog).filter(item => item.attrs.type === 'radio');
const pressed = (dialog, label) => all(dialog).find(item => item.tag === 'button' && text(item) === label).handlers.click();
const tick = () => new Promise(resolve => setImmediate(resolve));

function card_(t, { name, rules, enabled = false, list, onPut }) {
  const body = dom(t);
  const calls = [];
  const ctx = { signal: new AbortController().signal, notify() {}, refreshOverview() {}, api: async (path, options = {}) => {
    calls.push({ path, ...options });
    if (path === '/v1/sources') return list;
    if (options.method === 'PUT') return onPut ? onPut(path, options) : { settings: { enabled: options.body.enabled }, status: { state: 'ok', reason: null } };
    return { settings: { enabled: false }, status: { state: 'off' } };
  } };
  const shell = sourceCardContext(ctx, { name, history: rules });
  const setting = check(`${name}-enabled`, 'Veri al', enabled);
  const node = shell.wrap(card(name, el('form', {}, setting.node)), { title: name === 'listenbrainz' ? 'ListenBrainz' : name, enabledId: `${name}-enabled` });
  t.after(shell.dispose);
  return { body, calls, shell, node, toggle: all(node).find(item => item.attrs.role === 'switch'), indicator: all(node).find(item => item.className === 'source-card-backfill') };
}

test('switching music sources warns, defaults to the previous source and sends replace_music_source', async t => {
  const handover = { source: 'lastfm', last_event_at: '2026-11-20T10:00:00Z' };
  const list = [
    { name: 'lastfm', enabled: true, status: { state: 'ok', handover: null } },
    { name: 'listenbrainz', enabled: false, status: { state: 'off', last_sync: null, handover } },
  ];
  const f = card_(t, { name: 'listenbrainz', rules: HISTORY_RULES.music, list });
  const other = sourceCardContext({ signal: new AbortController().signal, refreshOverview() {}, api: async (path, options = {}) => { f.calls.push({ path, ...options }); return { settings: { enabled: false }, status: { state: 'off' } }; } }, { name: 'lastfm' });
  t.after(other.dispose);
  const pending = f.toggle.handlers.click();
  await tick();
  const dialog = dialogOf(f.body);
  assert.ok(dialog, 'the history question opens');
  assert.match(text(dialog), /Eski geçmiş çekilsin mi\?/);
  assert.match(text(dialog), /Last\.fm kapanacak; “Hepsi” seçersen örtüşen dinlemeler iki kez sayılabilir\./);
  assert.deepEqual(radios(dialog).map(item => item.value), ['all', 'previous_source', 'days', 'none']);
  assert.equal(radios(dialog).find(item => item.checked).value, 'previous_source');
  assert.equal(f.toggle.disabled, true, 'no second request while the question is open');
  pressed(dialog, 'Geçişi yap');
  await pending;
  const put = f.calls.find(call => call.method === 'PUT');
  assert.deepEqual(put.body, { enabled: true, backfill_on_first_enable: 'previous_source', replace_music_source: true });
  assert.equal(f.toggle.attrs['aria-checked'], 'true');
  assert.ok(f.calls.some(call => call.path === '/v1/sources/lastfm' && !call.method), 'the replaced source card re-reads its state');
});

test('first enable without another music source defaults to “All”; days are validated; cancel changes nothing', async t => {
  const list = [{ name: 'lastfm', enabled: false, status: { state: 'off', last_sync: null, handover: null } }];
  const f = card_(t, { name: 'lastfm', rules: HISTORY_RULES.music, list });
  let pending = f.toggle.handlers.click();
  await tick();
  let dialog = dialogOf(f.body);
  assert.deepEqual(radios(dialog).map(item => item.value), ['all', 'days', 'none'], 'no “previous source” without a handover');
  assert.equal(radios(dialog).find(item => item.checked).value, 'all');
  assert.doesNotMatch(text(dialog), /kapanacak/);
  pressed(dialog, 'Vazgeç');
  await pending;
  assert.equal(f.calls.some(call => call.method === 'PUT'), false);
  assert.equal(f.toggle.attrs['aria-checked'], 'false');

  pending = f.toggle.handlers.click();
  await tick();
  dialog = dialogOf(f.body);
  radios(dialog).forEach(item => { item.checked = item.value === 'days'; });
  const days = all(dialog).find(item => item.attrs.type === 'number');
  days.value = '0';
  pressed(dialog, 'Aç');
  assert.equal(dialog.open, true, 'an invalid day count keeps the question open');
  assert.match(text(dialog), /1–36500/);
  days.value = '14';
  pressed(dialog, 'Aç');
  await pending;
  assert.deepEqual(f.calls.find(call => call.method === 'PUT').body, { enabled: true, backfill_on_first_enable: 'days', backfill_days: 14 });
});

test('ActivityWatch offers no “All” and Trakt no “previous source”; a source with history defaults to “Don’t fetch”', async t => {
  dom(t);
  const handover = { source: 'lastfm', last_event_at: '2026-11-20T10:00:00Z' };
  let result = historyPrompt({ name: 'activitywatch', title: 'ActivityWatch', rules: HISTORY_RULES.activitywatch, handover: null });
  let dialog = dialogOf(document.body);
  assert.deepEqual(radios(dialog).map(item => item.value), ['days', 'none']);
  assert.equal(radios(dialog).find(item => item.checked).value, 'days');
  pressed(dialog, 'Aç');
  assert.deepEqual(await result, { backfill_on_first_enable: 'days', backfill_days: 90 });
  result = historyPrompt({ name: 'trakt', title: 'Trakt', rules: HISTORY_RULES.trakt, handover });
  dialog = dialogOf(document.body);
  assert.deepEqual(radios(dialog).map(item => item.value), ['all', 'days', 'none']);
  pressed(dialog, 'Vazgeç');
  assert.equal(await result, null);
  result = historyPrompt({ name: 'lastfm', title: 'Last.fm', rules: HISTORY_RULES.music, handover, collected: true });
  dialog = dialogOf(document.body);
  assert.equal(radios(dialog).find(item => item.checked).value, 'none');
  assert.match(text(dialog), /iki kez sayılabilir/, '“All” warns about overlap when an earlier music source exists');
  pressed(dialog, 'Aç');
  assert.deepEqual(await result, { backfill_on_first_enable: 'none' });
});

test('the card shows “fetching in the background” only while a *_backfill_pending source runs', async t => {
  const f = card_(t, { name: 'lastfm', rules: HISTORY_RULES.music, enabled: true, list: [] });
  assert.equal(f.indicator.hidden, true);
  f.shell.update({ sources: { lastfm: { state: 'degraded', reason: 'lastfm_backfill_pending' } } });
  assert.equal(f.indicator.hidden, false);
  assert.match(text(f.indicator), /Geçmiş arka planda çekiliyor/);
  f.shell.update({ sources: { lastfm: { state: 'ok', reason: null } } });
  assert.equal(f.indicator.hidden, true);
  f.shell.update({ sources: { lastfm: { state: 'degraded', reason: 'lastfm_rate_limited' } } });
  assert.equal(f.indicator.hidden, true);
});

test('settings form field: previous source only with a handover, days validated, stored request reflected', t => {
  dom(t);
  const options = node => all(node).filter(item => item.tag === 'option');
  const field = historyField('lf-backfill', HISTORY_RULES.music, { settings: { backfill_on_first_enable: 'none', backfill_days: 0 } });
  const visible = () => options(field.node).filter(item => !item.hidden).map(item => item.value);
  assert.deepEqual(visible(), ['all', 'days', 'none']);
  assert.equal(field.select.value, 'none');
  assert.deepEqual(field.body(), { backfill_on_first_enable: 'none' });
  field.update({ settings: { backfill_on_first_enable: 'previous_source' }, handover: { source: 'maloja', last_event_at: '2026-11-01T00:00:00Z' } });
  assert.deepEqual(visible(), ['all', 'previous_source', 'days', 'none']);
  assert.equal(field.select.value, 'previous_source');
  field.select.value = 'days'; field.days.value = '36501';
  assert.throws(() => field.body(), /1–36500/);
  field.days.value = '365';
  assert.deepEqual(field.body(), { backfill_on_first_enable: 'days', backfill_days: 365 });
  const aw = historyField('aw-backfill', HISTORY_RULES.activitywatch, { settings: { backfill_on_first_enable: 'days', backfill_days: 7 } });
  assert.deepEqual(options(aw.node).filter(item => !item.hidden).map(item => item.value), ['days', 'none']);
  assert.equal(aw.select.value, 'days'); assert.equal(aw.days.value, 7);
});
