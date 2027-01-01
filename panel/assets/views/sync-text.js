import { L } from '../i18n.js';
import { el, button, wipeInput } from './ui.js';

export { explain } from './ui.js';

export const roleLabel = role => role === 'server' ? L('sunucu', 'server') : role === 'desktop' ? L('masaüstü', 'desktop') : String(role ?? '—');

/** Eight groups of eight hex characters, uppercase: easy to compare by eye. */
export function groupFingerprint(hex) {
  if (typeof hex !== 'string') return '—';
  return (hex.replace(/\s+/g, '').match(/.{1,8}/g) || []).join(' ').toUpperCase();
}

export function fingerprintBlock(label, hex) {
  return el('div', { class: 'fingerprint-block' }, el('p', { class: 'eyebrow' }, label), el('p', { class: 'fingerprint', 'aria-label': label }, groupFingerprint(hex)));
}

/** Leave the selected text available for manual copy if both clipboard methods fail. */
export async function copyText(value, select, isCurrent = () => true) {
  try {
    await navigator.clipboard.writeText(value);
    return true;
  } catch {
    if (!isCurrent()) return false;
    try {
      select();
      return document.execCommand('copy');
    } catch {
      return false;
    }
  }
}

/** A read-only box with a copy button for one pairing message. `wipe()` empties it. */
export function messageBox(label, hint) {
  const area = el('textarea', { readOnly: true, rows: 4, spellcheck: 'false', autocomplete: 'off', class: 'message-box', 'aria-label': label });
  const status = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const copy = button(L('Kopyala', 'Copy'), async () => {
    const value = area.value;
    const isCurrent = () => !node.hidden && area.value === value;
    const copied = await copyText(value, () => {
      area.focus();
      area.select();
    }, isCurrent);
    if (!isCurrent()) return;
    status.textContent = copied ? L('Panoya kopyalandı.', 'Copied to the clipboard.')
      : L('Otomatik kopyalama kullanılamıyor. Seçili metni elle kopyala.', 'Automatic copy isn’t available. Copy the selected text by hand.');
  });
  const node = el('div', { class: 'message', hidden: true }, el('p', { class: 'eyebrow' }, label), hint ? el('p', { class: 'hint' }, hint) : null, area, el('div', { class: 'actions' }, copy), status);
  return {
    node,
    show(value) { area.value = value; node.hidden = false; status.textContent = ''; },
    wipe() { area.value = ''; node.hidden = true; status.textContent = ''; },
  };
}

/** A paste field for one pairing message (never autofilled, never persisted). */
export function pasteField(id, label, hint) {
  const area = el('textarea', { id, rows: 3, spellcheck: 'false', autocomplete: 'off', autocapitalize: 'off', maxlength: 360000 });
  return {
    area,
    node: el('div', { class: 'field' }, el('label', { for: id }, label), area, hint ? el('p', { class: 'hint' }, hint) : null),
    read() { return area.value.trim(); },
    clear() { wipeInput(area); },
  };
}
