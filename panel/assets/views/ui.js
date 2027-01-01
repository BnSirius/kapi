import { L } from '../i18n.js';
import { duration, seconds } from '../format.js';
import { MIN_PASSWORD } from '../password-policy.js';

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

// Fixed machine codes from /v1/sync/* and /v1/account/* → localized text. The server never
// sends request values back, so the panel never shows anything but these strings.
const ERROR_MESSAGES = {
  PAIR_FORMAT: L('Mesaj biçimi geçersiz; metnin tamamını, olduğu gibi yapıştır.', 'Invalid message format; paste the whole text exactly as it is.'),
  PAIR_CHECKSUM: L('Mesajda yazım hatası var (sağlama toplamı tutmuyor); yeniden kopyala.', 'The message has a typo (checksum mismatch); copy it again.'),
  PAIR_EXPIRED: L('Davetin süresi dolmuş; sahip cihazda yeni davet oluştur.', 'The invite has expired; create a new invite on the owner device.'),
  PAIR_MISMATCH: L('Parmak izi eşleşmedi; eşleştirme ilerletilmedi (başarısız deneme sayıldı).', 'The fingerprint didn’t match; pairing didn’t proceed (counted as a failed attempt).'),
  PAIR_FINGERPRINT: L('Parmak izi eşleşmedi; eşleştirme ilerletilmedi (başarısız deneme sayıldı).', 'The fingerprint didn’t match; pairing didn’t proceed (counted as a failed attempt).'),
  PAIR_NOT_OWNER: L('Bu cihaz senkron grubunun sahibi değil.', 'This device isn’t the owner of the sync group.'),
  PAIR_LIVE_EXISTS: L('Zaten açık bir davet var; onu bitir, reddet veya süresinin dolmasını bekle.', 'There’s already an open invite; finish it, reject it or wait for it to expire.'),
  PAIR_CONTROL_FORK: L('Kontrol zincirinde çatallanma var; yeni cihaz eklenemez.', 'The control chain has forked; no new device can be added.'),
  PAIR_STATE: L('Eşleştirme bu adımda değil; adım sırasını kontrol et.', 'Pairing isn’t at this step; check the order of steps.'),
  PAIR_PHASE: L('Eşleştirme bu adımda değil; adım sırasını kontrol et.', 'Pairing isn’t at this step; check the order of steps.'),
  PAIR_UNKNOWN: L('Bu mesaja karşılık gelen açık bir eşleştirme yok.', 'There’s no open pairing matching this message.'),
  PAIR_NO_JOIN: L('Bu mesaja karşılık gelen açık bir eşleştirme yok.', 'There’s no open pairing matching this message.'),
  PAIR_ALREADY_GROUPED: L('Bu kasa zaten bir senkron grubunda.', 'This vault is already in a sync group.'),
  PAIR_DEVICE_EXISTS: L('Bu cihaz kimliği grupta zaten kayıtlı (iptal edilmiş olabilir).', 'This device ID is already registered in the group (it may have been revoked).'),
  PAIR_STALE: L('Arada kontrol zinciri değişti; eşleştirmeyi baştan başlat.', 'The control chain changed in the meantime; start pairing again.'),
  PAIR_REPLAY: L('Bu mesaj daha önce işlendi veya bu eşleştirmeye ait değil.', 'This message was already processed or doesn’t belong to this pairing.'),
  PAIR_SIGNATURE: L('Mesaj doğrulanamadı; bozuk veya başka bir eşleştirmeye ait.', 'The message couldn’t be verified; it’s corrupt or belongs to another pairing.'),
  PAIR_KEY: L('Mesaj doğrulanamadı; bozuk veya başka bir eşleştirmeye ait.', 'The message couldn’t be verified; it’s corrupt or belongs to another pairing.'),
  PAIR_NO_KEY: L('Mesaj doğrulanamadı; bozuk veya başka bir eşleştirmeye ait.', 'The message couldn’t be verified; it’s corrupt or belongs to another pairing.'),
  PAIR_KEY_CONFLICT: L('Bu anahtar dönemi için farklı bir anahtar zaten kayıtlı.', 'A different key is already registered for this key epoch.'),
  PAIR_UPGRADE_REQUIRED: L('Diğer cihaz eski sürümde; önce onu güncelle.', 'The other device is on an older version; update it first.'),
  UPGRADE_REQUIRED: L('Bu cihaz ya da diğeri eski biçimde; ikisini de güncelle.', 'This device or the other one uses an older format; update both.'),
  PAIR_NOT_ACTIVE: L('Cihaz grupta etkin değil.', 'The device isn’t active in the group.'),
  CONTROL_DEVICE_NOT_ACTIVE: L('Cihaz grupta etkin değil.', 'The device isn’t active in the group.'),
  SYNC_PUSH_URL: L('Sunucu adresi kabul edilmedi: yalnız https://sunucu[:port][/önek] yazılabilir (kullanıcı bilgisi, sorgu, parça ve metadata adresi olmaz).', 'Server address not accepted: only https://server[:port][/prefix] is allowed (no user info, query, fragment or metadata address).'),
  SYNC_PUSH_SERVER: L('Sunucu cihaz belirlenemedi: grupta tam bir etkin sunucu üye yok ya da verilen kimlik etkin bir üye değil. Sunucu cihaz kimliğini yazıp yeniden dene.', 'The server device couldn’t be determined: the group doesn’t have exactly one active server member, or the given ID isn’t an active member. Enter the server device ID and try again.'),
  LEAVE_ACTIVE: L('Bu cihaz zaten gruptan ayrılıyor.', 'This device is already leaving the group.'),
  LEAVE_BASELINE: L('Geçmiş dışa aktarımı bitmeden ayrılamazsın; bitmesini bekle.', 'You can’t leave before the history export finishes; wait for it.'),
  LEAVE_HANDOFF_PENDING: L('Yarım kalmış bir kaynak devri var; tamamlanmadan ayrılamazsın.', 'A source handover is unfinished; you can’t leave until it completes.'),
  LEAVE_NOT_REQUESTED: L('Bu cihaz ayrılma duyurmadı ve bekleyen bir kaynak devri yok; onaylanacak bir şey yok.', 'This device didn’t announce a departure and has no pending source handover; there’s nothing to approve.'),
  LEAVE_OWNER: L('Grubun sahibi ayrılamaz; grubu dağıtmak ayrı bir iştir.', 'The group owner can’t leave; dissolving the group is a separate task.'),
  LEAVE_SOURCE_PLAN: L('Bu cihazda toplanan her kaynak için tam olarak bir karar (devret ya da bırak) gerekir. Listeyi yenileyip yeniden dene.', 'Each source collected on this device needs exactly one decision (hand over or release). Refresh the list and try again.'),
  LEAVE_TARGET: L('Devir hedefi grupta etkin, başka bir cihaz olmalı.', 'The handover target must be another active device in the group.'),
  DEVICE_LEFT: L('Bu cihaz gruptan ayrıldığını duyurmuş; artık yeni paket kabul edilmez.', 'This device announced it’s leaving the group; new packages are no longer accepted.'),
  BAD_JSON: L('İstek gövdesi geçerli JSON değil.', 'The request body isn’t valid JSON.'),
  BAD_CONTENT_TYPE: L('İstek türü geçersiz.', 'Invalid request type.'),
  FIELD_INVALID: L('Bir alanın değeri kabul edilmedi; alanları kontrol et.', 'A field value wasn’t accepted; check the fields.'),
  FIELD_MISSING: L('Zorunlu bir alan eksik.', 'A required field is missing.'),
  FIELD_TYPE: L('Bir alanın türü yanlış.', 'A field has the wrong type.'),
  FIELD_UNKNOWN: L('Bilinmeyen bir alan gönderildi.', 'An unknown field was sent.'),
  QUERY_INVALID: L('Sorgu parametresi geçersiz.', 'Invalid query parameter.'),
  WAIT_CONTROL: L('Kontrol zinciri bu cihaza henüz gelmedi; kapi çalışırken klasör eşitlenince tekrar dene.', 'The control chain hasn’t reached this device yet; try again once the folder syncs while kapi is running.'),
  PAIR_LIMIT: L('Mesaj veya zincir boyut sınırını aşıyor.', 'The message or chain exceeds the size limit.'),
  SYNC_OFF: L('Bu kasada senkron kapalı.', 'Sync is off in this vault.'),
  SYNC_INPUT: L('Alanları kontrol et; boş veya çok uzun bir değer var.', 'Check the fields; a value is empty or too long.'),
  SYNC_FOLDER: L('Klasör oluşturulamadı veya okunamadı. kapi’yi çalıştıran bilgisayardaki tam (mutlak) bir yol yaz.', 'The folder couldn’t be created or read. Enter a full (absolute) path on the computer running kapi.'),
  SYNC_FOLDER_MISSING: L('Önce bir klasör ayarla.', 'Set a folder first.'),
  SYNC_FAILED: L('İşlem tamamlanamadı: kimlik bilinmiyor, sahibin kendisi, zaten iptal edilmiş veya durum uygun değil.', 'The action couldn’t be completed: unknown ID, the owner itself, already revoked, or not in a valid state.'),
  SYNC_QUEUE_FULL: L('Senkron kuyruğu dolu; çalışıcıyı sürdürüp klasörün eşitlenmesini bekle.', 'The sync queue is full; resume the worker and wait for the folder to sync.'),
  LEAVE_AUTO_FAILED: L('Bir üyenin ayrılması otomatik tamamlanamadı; kapi sonraki turda yeniden dener. Takılırsa sync sayfasından “şimdi tamamla” ya da “kapi sync leave-approve” komutuyla elle tamamla.', 'Completing a member’s departure automatically failed; kapi retries on the next round. If it stays stuck, use “Complete now” on the Sync page or the “kapi sync leave-approve” command.'),
  RECOVERY_WRONG: L('Kurtarma anahtarı yanlış.', 'Wrong recovery key.'),
  ACCOUNT_PASSWORD_WRONG: L('Parola yanlış.', 'Wrong password.'),
  ACCOUNT_PASSWORD_SHORT: L(`Yeni parola en az ${MIN_PASSWORD} karakter olmalı.`, `The new password must be at least ${MIN_PASSWORD} characters.`),
  ACCOUNT_CURRENT: L('Mevcut parolayı yaz.', 'Enter your current password.'),
  ACCOUNT_MISMATCH: L('Yeni parolalar eşleşmiyor.', 'The new passwords don’t match.'),
  ACCOUNT_INPUT: L('Alanları kontrol et; çok uzun bir değer var.', 'Check the fields; a value is too long.'),
};

/** The localized text for an API failure; unknown codes fall back to `error.message` or the generic message. */
export function explain(error) {
  const code = typeof error?.code === 'string' ? error.code : '';
  if (Object.hasOwn(ERROR_MESSAGES, code)) return ERROR_MESSAGES[code];
  if (code.startsWith('SYNC_') || code.startsWith('PAIR_')) return L('Senkron işlemi tamamlanamadı.', 'The sync action couldn’t be completed.');
  return error?.message || L('İşlem tamamlanamadı.', 'The action couldn’t be completed.');
}

export function errorBox() { return el('p', { class: 'form-error', role: 'alert', hidden: true }); }

/** Hassas giriş alanının değerini ve başlangıç `value` niteliğini güvenli biçimde temizler. */
export function wipeInput(input) {
  if (!input) return;
  input.value = '';
  input.removeAttribute?.('value');
}

/**
 * Birden çok hassas alan/temizleyiciyi tek yaşam döngüsünde toplar.
 * `pagehide` dinleyicisini bağlar; `dispose()` hepsini temizleyip dinleyiciyi kaldırır.
 */
export function createWipeScope({ registerPagehide = true } = {}) {
  const callbacks = new Set();
  const clear = () => {
    for (const fn of callbacks) fn();
  };
  let disposed = false;
  if (registerPagehide) window.addEventListener?.('pagehide', clear);
  return {
    add(target) {
      if (!target) return () => {};
      const fn = typeof target === 'function' ? target : () => wipeInput(target);
      callbacks.add(fn);
      return () => { callbacks.delete(fn); };
    },
    clear,
    dispose() {
      if (disposed) return;
      disposed = true;
      clear();
      callbacks.clear();
      if (registerPagehide) window.removeEventListener?.('pagehide', clear);
    },
  };
}
export function showError(node, error, format = null) {
  const message = typeof format === 'function' ? format(error) : error?.message;
  node.textContent = message || L('İşlem tamamlanamadı.', 'The action couldn’t be completed.');
  node.hidden = false;
}

export async function submit(buttonNode, errorNode, action, { explain: formatError } = {}) {
  if (buttonNode.disabled) return;
  buttonNode.disabled = true;
  if (errorNode) errorNode.hidden = true;
  try { await action(); }
  catch (error) { if (error?.name !== 'AbortError' && errorNode?.isConnected) showError(errorNode, error, formatError); }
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

export function confirmAction({ title, description, label = L('Sil', 'Delete'), action, notify, explain: formatError }) {
  const dialog = el('dialog', { class: 'confirm-dialog', 'aria-labelledby': 'confirm-title', 'aria-describedby': 'confirm-description' });
  const error = errorBox();
  const cancel = button(L('Vazgeç', 'Cancel'), () => dialog.close());
  cancel.autofocus = true;
  const accept = button(label, () => submit(accept, error, async () => {
    cancel.disabled = true;
    try { await action(); if (dialog.open) dialog.close(); }
    finally { cancel.disabled = false; }
  }, { explain: formatError }), 'danger');
  dialog.append(el('h2', { id: 'confirm-title' }, title), el('p', { id: 'confirm-description' }, description), error, actions(cancel, accept));
  dialog.addEventListener('cancel', event => { if (accept.disabled) event.preventDefault(); });
  return showDialog(dialog, notify);
}

export function sourceEntries(value) {
  const data = value?.sources ?? value;
  if (Array.isArray(data)) return data.filter(item => item && typeof item.name === 'string');
  return data && typeof data === 'object' ? Object.entries(data).map(([name, item]) => ({ ...(item && typeof item === 'object' ? item : {}), name })) : [];
}
