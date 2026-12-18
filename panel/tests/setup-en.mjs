// İlk kurulum ekranı İngilizce metinlerle de kurulur (dil modül yüklenirken bir kez okunur: ayrı süreç).
import assert from 'node:assert/strict';
import test from 'node:test';

globalThis.localStorage = { getItem: key => (key === 'kapi.lang' ? 'en' : null), setItem() {} };
await import('../../scripts/panel-harness/mock.js');

test('setup screen renders English labels', async t => {
  class Element {
    constructor(tag) { this.tag = tag; this.children = []; this.attrs = {}; this.handlers = {}; this.value = ''; }
    setAttribute(name, value) { this.attrs[name] = value; }
    addEventListener(name, handler) { this.handlers[name] = handler; }
    append(...children) { this.children.push(...children); }
    get textContent() { return this.content ?? this.children.map(child => child.textContent).join(''); }
    set textContent(value) { this.children = []; this.content = value; }
  }
  const saved = { Node: globalThis.Node, document: globalThis.document };
  globalThis.Node = Element;
  globalThis.document = { createElement: tag => new Element(tag), createTextNode: value => Object.assign(new Element('#text'), { content: String(value) }) };
  t.after(() => { globalThis.Node = saved.Node; globalThis.document = saved.document; });
  const { setupView } = await import('../assets/views/setup.js');
  const view = setupView({ info: { setup_required: true, code_active: true }, signal: new AbortController().signal, onDone() {} });
  const text = view.node.textContent;
  for (const phrase of ['Create your vault', 'Setup code', 'Vault password', 'Create the vault', 'Recovery key', 'I’ve saved the recovery key']) assert.ok(text.includes(phrase), phrase);
  assert.ok(!/Kurulum kodu|Kasayı oluştur/.test(text));
  view.dispose();
});
