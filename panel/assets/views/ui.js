import { L } from '../i18n.js';
import { duration, seconds } from '../format.js';

export function el(tag, attrs = {}, ...children) {
  const node = document.createElement(tag);
  for (const [name, value] of Object.entries(attrs)) {
    if (value === undefined || value === null || value === false) continue;
    if (name === 'class') node.className = value;
    else if (name.startsWith('on')) node.addEventListener(name.slice(2).toLowerCase(), value);
    else if (['checked', 'disabled', 'hidden', 'required', 'readOnly', 'multiple'].includes(name)) node[name] = Boolean(value);
    else node.setAttribute(name, String(value));
  }
  for (const child of children.flat(Infinity)) {
    if (child === null || child === undefined || child === false) continue;
    node.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return node;
}

export const text = (value, fallback = '—') => typeof value === 'string' || typeof value === 'number' ? String(value) : fallback;
/** Ham `ters tırnak` parçalarını <code> öğelerine çevirir; sonuç `el` çocuğu olarak verilir. */
export const rich = value => typeof value === 'string' && value.includes('`')
  ? value.split('`').map((part, index) => index % 2 ? el('code', {}, part) : part)
  : value;
export const empty = message => el('p', { class: 'empty' }, message);
export const button = (label, action, className = 'secondary') => el('button', { type: 'button', class: className, onClick: action }, label);
export const card = (title, ...children) => el('section', { class: 'card' }, el('h2', {}, title), ...children);
export const actions = (...children) => el('div', { class: 'actions' }, ...children);
/** Katlanır ikincil açıklama (“Nasıl çalışır?”); ana içerik kısa kalsın diye. */
export const more = (summary, ...children) => el('details', { class: 'more' }, el('summary', {}, summary), ...children.map(child => typeof child === 'string' ? el('p', {}, child) : child));

/** Resmi, herkese açık bir sayfaya düz bağlantı (yeni sekme; CSP yalnız gezinmeye izin verir, istek atmaz). */
export const extLink = (href, label) => el('a', { href, target: '_blank', rel: 'noopener noreferrer', class: 'text-link' }, label);

/** 6.3 / K4: sunucu rolünde kasa her yeniden başlatmada kilitli açılır; bilgi kutusu metni `textContent` ile basılır. */
export const serverLockText = () => L('Sunucu her yeniden başladığında kilitli açılır; panelden parolanla açman gerekir. Kilitliyken toplama ve okuma durur.', 'The server starts locked after every restart; you must unlock it from the panel with your password. While it is locked, collecting and reading stop.');
export function serverLockNote() {
  const node = el('aside', { class: 'info-box', role: 'note' });
  node.textContent = serverLockText();
  return node;
}
/** Rol API'den okunmaz (anonim uçlar rol vermez): panel loopback dışı bir adla açıldıysa uzak sunucudur. */
export function isRemoteHost(hostname = globalThis.location?.hostname) {
  const host = String(hostname ?? '').replace(/^\[|\]$/g, '').toLowerCase();
  if (!host) return false;
  return !(host === 'localhost' || host.endsWith('.localhost') || host === '::1' || /^127\.\d+\.\d+\.\d+$/.test(host));
}

export function heading(title, description, number) {
  return el('div', { class: 'page-heading' }, el('p', { class: 'eyebrow' }, L(`${number} / kontrol paneli`, `${number} / control panel`)), el('h1', { tabindex: '-1' }, title), el('p', { class: 'lede' }, rich(description)));
}

export function field(id, label, input, hint) {
  input.id = id;
  if (hint) input.setAttribute('aria-describedby', `${id}-hint`);
  return el('div', { class: 'field' }, el('label', { for: id }, label), input, hint ? el('p', { id: `${id}-hint`, class: 'hint' }, hint) : null);
}

/**
 * Parola alanı: `field` gibi etiket + ipucu verir, ayrıca "Caps Lock açık" uyarısı ve göster/gizle düğmesi ekler.
 * Değere dokunmaz (ham bayt aynen gider). `linked`: aynı düğmeyle birlikte açılıp kapanan ek alanlar ({ id: input }).
 * `toggle: false` yalnız Caps Lock uyarısını ekler (bağlı ikinci alan için).
 */
export function passwordField(id, label, input, hint, { toggle = true, linked = {} } = {}) {
  input.id = id;
  input.setAttribute('aria-describedby', [hint ? `${id}-hint` : '', `${id}-caps`].filter(Boolean).join(' '));
  const caps = el('p', { id: `${id}-caps`, class: 'caps-note', role: 'status', 'aria-live': 'polite', hidden: true });
  const track = event => {
    const on = typeof event.getModifierState === 'function' && event.getModifierState('CapsLock') === true;
    caps.hidden = !on;
    caps.textContent = on ? L('Caps Lock açık: büyük harfle yazıyor olabilirsin.', 'Caps Lock is on: you may be typing capital letters.') : '';
  };
  input.addEventListener('keydown', track);
  input.addEventListener('keyup', track);
  input.addEventListener('blur', () => { caps.hidden = true; caps.textContent = ''; });
  let button = null;
  if (toggle) {
    const inputs = [input, ...Object.values(linked)];
    const labelFor = shown => shown ? L('Parolayı gizle', 'Hide password') : L('Parolayı göster', 'Show password');
    button = el('button', { type: 'button', class: 'pw-toggle', 'aria-pressed': 'false', 'aria-controls': [id, ...Object.keys(linked)].join(' '), 'aria-label': labelFor(false) }, L('Göster', 'Show'));
    button.addEventListener('click', () => {
      const shown = button.getAttribute('aria-pressed') !== 'true';
      for (const item of inputs) item.type = shown ? 'text' : 'password';
      button.setAttribute('aria-pressed', String(shown));
      button.setAttribute('aria-label', labelFor(shown));
      button.textContent = shown ? L('Gizle', 'Hide') : L('Göster', 'Show');
      input.focus();
    });
  }
  return el('div', { class: 'field' }, el('label', { for: id }, label), el('div', { class: 'pw-box' }, input, button), caps, hint ? el('p', { id: `${id}-hint`, class: 'hint' }, hint) : null);
}

/**
 * Kurtarma anahtarı ekranları için "Metin dosyası olarak kaydet" ve "Yazdır" düğmeleri (uygulamadaki kurulumla aynı etiketler).
 * `getKey`: anahtarı o anda döndürür (hiçbir yere saklanmaz); `status`: durum satırı. Yazdırma yalnız o anda geçici bir
 * `.recovery-print` bloğu çizer ve yazdırma bitince siler (CSS: panel.css `@media print`).
 */
export function recoveryTools(getKey, status) {
  const say = message => { status.textContent = message; };
  const save = button(L('Metin dosyası olarak kaydet', 'Save as a text file'), () => {
    const key = getKey();
    if (!key) return;
    const header = L('kapi kurtarma anahtarı\n\nParolanı unutursan verine dönmenin tek yolu bu anahtardır. Güvenli bir yerde sakla; kimseyle paylaşma.\n\n', 'kapi recovery key\n\nIf you forget your password, this key is the only way back to your data. Keep it safe and do not share it.\n\n');
    const url = URL.createObjectURL(new Blob([`${header}${key}\n`], { type: 'text/plain;charset=utf-8' }));
    const link = el('a', { href: url, download: L('kapi-kurtarma-anahtari.txt', 'kapi-recovery-key.txt'), hidden: true });
    document.body.append(link);
    link.click();
    link.remove();
    setTimeout(() => URL.revokeObjectURL(url), 0);
    say(L('Dosya indirilenler klasörüne kaydedildi. Onu parola yöneticine ya da güvendiğin bir USB belleğe taşı; bilgisayarda öylece bırakma.', 'The file was saved to your downloads folder. Move it to your password manager or a USB stick you trust; don’t just leave it on this computer.'));
  });
  const print = button(L('Yazdır', 'Print'), () => {
    const key = getKey();
    if (!key) return;
    const sheet = el('div', { class: 'recovery-print', 'aria-hidden': 'true' }, el('h1', {}, L('kapi kurtarma anahtarı', 'kapi recovery key')), el('p', {}, L('Parolanı unutursan verine dönmenin tek yolu bu anahtardır. Güvenli bir yerde sakla; kimseyle paylaşma.', 'If you forget your password, this key is the only way back to your data. Keep it safe and do not share it.')), el('p', { class: 'recovery-print__key' }, key));
    const done = () => { sheet.remove(); window.removeEventListener('afterprint', done); };
    window.addEventListener('afterprint', done);
    document.body.append(sheet);
    window.print();
  });
  return [save, print];
}

export function check(id, label, checked = false, hint = '') {
  const input = el('input', { type: 'checkbox', id, checked });
  const node = el('div', { class: 'check-field' }, el('label', { for: id }, input, el('span', {}, label)), hint ? el('p', { class: 'hint', id: `${id}-hint` }, hint) : null);
  if (hint) input.setAttribute('aria-describedby', `${id}-hint`);
  return { input, node };
}

export function errorBox() { return el('p', { class: 'form-error', role: 'alert', hidden: true }); }
export function showError(node, error) { node.textContent = error.message || L('İşlem tamamlanamadı.', 'The action couldn’t be completed.'); node.hidden = false; }

export async function submit(buttonNode, errorNode, action) {
  if (buttonNode.disabled) return;
  buttonNode.disabled = true;
  if (errorNode) errorNode.hidden = true;
  try { await action(); }
  catch (error) { if (error.name !== 'AbortError' && errorNode?.isConnected) showError(errorNode, error); }
  finally { buttonNode.disabled = false; }
}

export function bars(items, { limit = 7, onSelect, selected } = {}) {
  const rows = Array.isArray(items) ? items.filter(item => item && typeof item.name === 'string') : [];
  const sorted = [...rows].sort((a, b) => seconds(b.seconds) - seconds(a.seconds)).slice(0, limit);
  if (!sorted.length) return empty(L('Bugün henüz kullanım verisi yok.', 'No usage data today yet.'));
  const max = Math.max(1, ...sorted.map(item => seconds(item.seconds)));
  return el('ul', { class: 'usage-list' }, sorted.map(item => {
    const label = el('span', { class: 'usage-name' }, item.name);
    const amount = el('span', { class: 'mono' }, duration(item.seconds));
    const meter = el('meter', { min: 0, max, value: seconds(item.seconds), 'aria-label': `${item.name}: ${duration(item.seconds)}` });
    const content = onSelect ? el('button', { type: 'button', class: 'usage-select', 'aria-pressed': selected === item.name ? 'true' : 'false', onClick: () => onSelect(item.name) }, el('span', { class: 'usage-line' }, label, amount), meter) : el('div', {}, el('div', { class: 'usage-line' }, label, amount), meter);
    return el('li', {}, content);
  }));
}

// Native modal dialogs provide the focus trap, Escape handling and focus return.
export function showDialog(dialog, notify, onClose = () => {}) {
  let closed = false;
  const cleanup = () => {
    if (closed) return;
    closed = true;
    onClose();
    dialog.remove();
  };
  dialog.addEventListener('close', cleanup, { once: true });
  document.body.append(dialog);
  if (typeof dialog.showModal === 'function') dialog.showModal();
  else { cleanup(); notify(L('Bu işlem için güncel bir tarayıcı gerekiyor.', 'This action needs an up-to-date browser.'), true); }
  return () => { if (dialog.open) dialog.close(); cleanup(); };
}

export function confirmAction({ title, description, label = L('Sil', 'Delete'), action, notify }) {
  const dialog = el('dialog', { class: 'confirm-dialog', 'aria-labelledby': 'confirm-title', 'aria-describedby': 'confirm-description' });
  const error = errorBox();
  const cancel = button(L('Vazgeç', 'Cancel'), () => dialog.close());
  cancel.autofocus = true;
  const accept = button(label, () => submit(accept, error, async () => {
    cancel.disabled = true;
    try { await action(); if (dialog.open) dialog.close(); }
    finally { cancel.disabled = false; }
  }), 'danger');
  dialog.append(el('h2', { id: 'confirm-title' }, title), el('p', { id: 'confirm-description' }, description), error, actions(cancel, accept));
  dialog.addEventListener('cancel', event => { if (accept.disabled) event.preventDefault(); });
  return showDialog(dialog, notify);
}

export function sourceEntries(value) {
  const data = value?.sources ?? value;
  if (Array.isArray(data)) return data.filter(item => item && typeof item.name === 'string');
  return data && typeof data === 'object' ? Object.entries(data).map(([name, item]) => ({ ...(item && typeof item === 'object' ? item : {}), name })) : [];
}
