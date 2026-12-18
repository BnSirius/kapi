// Parola alanı yardımcıları: Caps Lock uyarısı ve göster/gizle (views/ui.js passwordField). Yapay DOM, gerçek servis yok.
import assert from 'node:assert/strict';
import test from 'node:test';

await import('../../scripts/panel-harness/mock.js');
globalThis.window ??= { addEventListener() {}, removeEventListener() {} };

class Element {
  constructor(tag) { this.tag = tag; this.children = []; this.attrs = {}; this.handlers = {}; this.value = ''; this.hidden = false; }
  setAttribute(name, value) { this.attrs[name] = String(value); }
  getAttribute(name) { return this.attrs[name] ?? null; }
  addEventListener(name, handler) { this.handlers[name] = handler; }
  append(...children) { this.children.push(...children); }
  focus() { this.focused = true; }
  get textContent() { return this.content ?? this.children.map(child => child.textContent).join(''); }
  set textContent(value) { this.children = []; this.content = value; }
}
const walk = node => [node, ...node.children.flatMap(walk)];
const find = (node, pred) => walk(node).find(pred);

test('login: Caps Lock uyarısı, göster/gizle ve kurulum sonrası ipucu', async t => {
  const saved = { Node: globalThis.Node, document: globalThis.document };
  globalThis.Node = Element;
  globalThis.document = { createElement: tag => new Element(tag), createTextNode: value => Object.assign(new Element('#text'), { content: String(value) }) };
  t.after(() => { globalThis.Node = saved.Node; globalThis.document = saved.document; });
  const { loginView } = await import('../assets/views/login.js');
  const view = loginView({ locked: true, afterSetup: true, signal: new AbortController().signal, onSuccess() {} });
  const input = find(view.node, n => n.tag === 'input' && n.attrs.name === 'password');
  assert.equal(input.attrs.autocomplete, 'current-password');
  const caps = find(view.node, n => n.attrs.id === 'login-password-caps');
  assert.equal(caps.attrs.role, 'status');
  assert.equal(caps.attrs['aria-live'], 'polite');
  assert.equal(caps.hidden, true);
  assert.match(input.attrs['aria-describedby'], /login-password-caps/);
  input.handlers.keydown({ getModifierState: key => key === 'CapsLock' });
  assert.equal(caps.hidden, false);
  assert.match(caps.textContent, /Caps Lock açık/);
  input.handlers.keyup({ getModifierState: () => false });
  assert.equal(caps.hidden, true);
  assert.equal(caps.textContent, '');
  input.handlers.keydown({ getModifierState: () => true });
  input.handlers.blur();
  assert.equal(caps.hidden, true);

  input.value = ' Parola 1 ';
  const toggle = find(view.node, n => n.tag === 'button' && n.attrs['aria-controls'] === 'login-password');
  assert.equal(toggle.attrs.type, 'button');
  assert.equal(toggle.attrs['aria-pressed'], 'false');
  toggle.handlers.click();
  assert.equal(input.type, 'text');
  assert.equal(toggle.attrs['aria-pressed'], 'true');
  assert.equal(input.focused, true);
  assert.equal(input.value, ' Parola 1 ');
  toggle.handlers.click();
  assert.equal(input.type, 'password');
  assert.equal(toggle.attrs['aria-pressed'], 'false');
  assert.match(view.node.textContent, /Kurulumda yazdığın parolayı aynen yaz/);
  view.dispose();

  const plain = loginView({ locked: true, signal: new AbortController().signal, onSuccess() {} });
  assert.ok(!/Kurulumda yazdığın parolayı aynen yaz/.test(plain.node.textContent));
  plain.dispose();
});

test('kurulum sihirbazı: parola + tekrar tek düğmeyle açılır, tekrar alanında Caps uyarısı var', async t => {
  const saved = { Node: globalThis.Node, document: globalThis.document };
  globalThis.Node = Element;
  globalThis.document = { createElement: tag => new Element(tag), createTextNode: value => Object.assign(new Element('#text'), { content: String(value) }) };
  t.after(() => { globalThis.Node = saved.Node; globalThis.document = saved.document; });
  const { setupView } = await import('../assets/views/setup.js');
  const view = setupView({ info: { setup_required: true, code_active: true }, signal: new AbortController().signal, onDone() {} });
  const pw = find(view.node, n => n.tag === 'input' && n.attrs.name === 'password');
  const again = find(view.node, n => n.tag === 'input' && n.attrs.name === 'password-again');
  assert.equal(pw.attrs.autocomplete, 'new-password');
  assert.equal(again.attrs.autocomplete, 'new-password');
  const toggles = walk(view.node).filter(n => n.tag === 'button' && n.attrs['aria-pressed'] !== undefined);
  assert.equal(toggles.length, 1);
  assert.equal(toggles[0].attrs['aria-controls'], 'setup-password setup-password-again');
  toggles[0].handlers.click();
  assert.equal(pw.type, 'text');
  assert.equal(again.type, 'text');
  const caps = find(view.node, n => n.attrs.id === 'setup-password-again-caps');
  again.handlers.keydown({ getModifierState: () => true });
  assert.equal(caps.hidden, false);
  view.dispose();
});
