import { L } from '../i18n.js';
import { el, button, showError } from './ui.js';
import { MIN_PASSWORD } from '../password-policy.js';

export const roleLabel = role => role === 'server' ? L('sunucu', 'server') : role === 'desktop' ? L('masaüstü', 'desktop') : String(role ?? '—');

// Fixed machine codes from /v1/sync/* and /v1/account/* → Turkish text. The server never
// sends request values back, so the panel never shows anything but these strings.
const messages = {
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

/** The Turkish text for an API failure; unknown codes fall back to the generic message. */
export function explain(error) {
  const code = typeof error?.code === 'string' ? error.code : '';
  if (Object.hasOwn(messages, code)) return messages[code];
  if (code.startsWith('SYNC_') || code.startsWith('PAIR_')) return L('Senkron işlemi tamamlanamadı.', 'The sync action couldn’t be completed.');
  return error?.message || L('İşlem tamamlanamadı.', 'The action couldn’t be completed.');
}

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
    clear() { area.value = ''; },
  };
}

/** Like ui.submit, but failures show the fixed Turkish text for the API's code. */
export async function run(buttonNode, errorNode, action) {
  if (buttonNode.disabled) return;
  buttonNode.disabled = true;
  if (errorNode) errorNode.hidden = true;
  try { await action(); }
  catch (error) {
    if (error.name !== 'AbortError' && errorNode?.isConnected) showError(errorNode, { message: explain(error) });
  } finally { buttonNode.disabled = false; }
}
