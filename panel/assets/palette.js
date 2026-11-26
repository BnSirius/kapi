import { L } from './i18n.js';
// Komut paleti ve klavye kısayolları. Veri okumaz; yalnız verilen komutları çalıştırır.
const fold = value => String(value).toLocaleLowerCase('tr').normalize('NFD').replace(/[̀-ͯ]/g, '').replace(/ı/g, 'i');

function make(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

const typing = target => target instanceof Element && target.closest('input, textarea, select, [contenteditable="true"]');

export function setupPalette({ commands, isActive }) {
  let dialog = null;
  let pendingG = 0;

  function close() { dialog?.close(); }

  function open() {
    if (dialog || !isActive() || typeof HTMLDialogElement === 'undefined') return;
    const all = commands().filter(command => command && command.label);
    let shown = all, index = 0;
    dialog = make('dialog', 'palette');
    dialog.setAttribute('aria-label', L('Komut paleti', 'Command palette'));
    const input = make('input', 'palette-input');
    input.type = 'text';
    input.placeholder = L('Sayfa veya eylem ara…', 'Search pages or actions…');
    input.setAttribute('role', 'combobox');
    input.setAttribute('aria-expanded', 'true');
    input.setAttribute('aria-controls', 'palette-list');
    input.setAttribute('aria-autocomplete', 'list');
    input.autocomplete = 'off';
    input.spellcheck = false;
    const list = make('div', 'palette-list');
    list.id = 'palette-list';
    list.setAttribute('role', 'listbox');
    const foot = make('div', 'palette-foot');
    foot.append(make('span', '', L('↑↓ gez', '↑↓ move')), make('span', '', L('↵ çalıştır', '↵ run')), make('span', '', L('Esc kapat', 'Esc close')));

    const run = command => { close(); setTimeout(() => command.run(), 0); };
    const draw = () => {
      list.replaceChildren();
      if (!shown.length) { list.append(make('p', 'palette-empty', L('Eşleşen komut yok.', 'No matching command.'))); input.removeAttribute('aria-activedescendant'); return; }
      let group = null;
      shown.forEach((command, position) => {
        if (command.group !== group) { group = command.group; if (group) list.append(make('p', 'palette-group', group)); }
        const item = make('button', 'palette-item');
        item.type = 'button';
        item.id = `palette-item-${position}`;
        item.setAttribute('role', 'option');
        item.setAttribute('aria-selected', String(position === index));
        item.tabIndex = -1;
        item.append(make('span', '', command.label));
        if (command.hint) item.append(make('kbd', '', command.hint));
        item.addEventListener('click', () => run(command));
        item.addEventListener('mousemove', () => { if (index !== position) { index = position; mark(); } });
        list.append(item);
      });
      mark();
    };
    const mark = () => {
      for (const [position, item] of Array.from(list.querySelectorAll('.palette-item')).entries()) {
        item.setAttribute('aria-selected', String(position === index));
        if (position === index) { input.setAttribute('aria-activedescendant', item.id); item.scrollIntoView?.({ block: 'nearest' }); }
      }
    };
    input.addEventListener('input', () => {
      const terms = fold(input.value).split(/\s+/).filter(Boolean);
      shown = all.filter(command => terms.every(term => fold(`${command.label} ${command.group ?? ''} ${command.keywords ?? ''}`).includes(term)));
      index = 0;
      draw();
    });
    input.addEventListener('keydown', event => {
      if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
        event.preventDefault();
        if (shown.length) { index = (index + (event.key === 'ArrowDown' ? 1 : shown.length - 1)) % shown.length; mark(); }
      } else if (event.key === 'Enter') {
        event.preventDefault();
        if (shown[index]) run(shown[index]);
      }
    });
    dialog.addEventListener('click', event => { if (event.target === dialog) close(); });
    dialog.addEventListener('close', () => { dialog.remove(); dialog = null; }, { once: true });
    dialog.append(input, list, foot);
    document.body.append(dialog);
    dialog.showModal();
    draw();
    input.focus();
  }

  document.addEventListener('keydown', event => {
    if (event.defaultPrevented || event.isComposing) return;
    if ((event.ctrlKey || event.metaKey) && !event.altKey && event.key.toLowerCase() === 'k') {
      event.preventDefault();
      if (dialog) close(); else open();
      return;
    }
    if (dialog || event.ctrlKey || event.metaKey || event.altKey || typing(event.target) || !isActive()) return;
    if (event.key === '/') { event.preventDefault(); open(); return; }
    // "g" ardından tek harf: sayfaya git (gb → Bugün, gk → Kaynaklar …)
    if (pendingG && Date.now() - pendingG < 1200) {
      pendingG = 0;
      const target = commands().find(command => command.go === event.key.toLowerCase());
      if (target) { event.preventDefault(); target.run(); return; }
    }
    if (event.key === 'g') pendingG = Date.now();
  });

  return { open, close };
}
