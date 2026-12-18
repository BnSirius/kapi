import { L } from '../i18n.js';
import { el, heading, card, button, actions, field, passwordField, check, errorBox, confirmAction, rich, recoveryTools } from './ui.js';
import { run, explain } from './sync-text.js';
import { grantsCard } from './panel-grants.js';

const MIN_PASSWORD = 12;
const fail = (code, message) => Object.assign(new Error(message), { code });

export async function accountView(ctx) {
  let disposed = false, closeDialog = () => {};
  const alive = () => !disposed && !ctx.signal?.aborted;

  // ---- password -----------------------------------------------------------------------------
  const current = el('input', { type: 'password', id: 'account-current', autocomplete: 'current-password', maxlength: 1024 });
  const next = el('input', { type: 'password', id: 'account-new', autocomplete: 'new-password', maxlength: 1024 });
  const again = el('input', { type: 'password', id: 'account-again', autocomplete: 'new-password', maxlength: 1024 });
  const passwordError = errorBox();
  const wipePasswords = () => { current.value = ''; next.value = ''; again.value = ''; };
  const change = el('button', { type: 'submit', class: 'primary' }, L('Parolayı değiştir', 'Change password'));
  const passwordForm = el('form', { onSubmit: event => {
    event.preventDefault();
    return run(change, passwordError, async () => {
      if (!current.value) throw fail('ACCOUNT_CURRENT', L('Mevcut parolayı yaz.', 'Enter your current password.'));
      if (next.value.length < MIN_PASSWORD || [...next.value].length < MIN_PASSWORD) throw fail('ACCOUNT_PASSWORD_SHORT', L('Yeni parola kısa.', 'The new password is too short.'));
      if (next.value !== again.value) throw fail('ACCOUNT_MISMATCH', L('Yeni parolalar eşleşmiyor.', 'The new passwords don’t match.'));
      const body = { current: current.value, new: next.value };
      wipePasswords();
      await ctx.api('/v1/account/password', { method: 'POST', body });
      body.current = null;
      body.new = null;
      if (alive()) ctx.notify(L('Parola değiştirildi. Kurtarma anahtarın ve verin aynı kaldı; bir sonraki girişte yeni parolayı kullan.', 'Password changed. Your recovery key and data stay the same; use the new password next time you sign in.'));
    });
  } }, passwordField('account-current-field', L('Mevcut parola', 'Current password'), current), passwordField('account-new-field', L(`Yeni parola (en az ${MIN_PASSWORD} karakter)`, `New password (at least ${MIN_PASSWORD} characters)`), next, L('Parola yalnız bu kasanın anahtarını açar; veri yeniden şifrelenmez ve kurtarma anahtarı değişmez.', 'The password only unlocks this vault’s key; data isn’t re-encrypted and the recovery key doesn’t change.'), { linked: { 'account-again-field': again } }), passwordField('account-again-field', L('Yeni parola (tekrar)', 'New password (again)'), again, undefined, { toggle: false }), actions(change), passwordError);

  // ---- recovery key --------------------------------------------------------------------------------
  const rotatePassword = el('input', { type: 'password', id: 'rotate-password', autocomplete: 'current-password', maxlength: 1024 });
  const rotateError = errorBox();
  const keyBox = el('textarea', { id: 'new-recovery-key', readOnly: true, rows: 3, spellcheck: 'false', autocomplete: 'off', 'aria-describedby': 'recovery-warning' });
  const saved = check('recovery-saved', L('Yeni kurtarma anahtarını güvenli bir yere kaydettim', 'I’ve saved the new recovery key somewhere safe'));
  const copyStatus = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const hide = el('button', { type: 'button', class: 'primary', disabled: true }, L('Tamam, anahtarı gizle', 'Done, hide the key'));
  const secretBox = el('section', { class: 'token-secret', hidden: true, 'aria-labelledby': 'recovery-secret-title' },
    el('h2', { id: 'recovery-secret-title' }, L('Yeni kurtarma anahtarın hazır', 'Your new recovery key is ready')),
    el('p', { id: 'recovery-warning' }, L('Bu değer yalnız bir kez gösterilir. Eski kurtarma anahtarı artık çalışmaz. Şimdi güvenli bir yere kaydet; bu ekranı kapattığında tekrar göremezsin.', 'This is shown only once. The old recovery key no longer works. Save it somewhere safe now; you can’t see it again after closing this screen.')),
    el('label', { for: 'new-recovery-key' }, L('Yeni kurtarma anahtarı', 'New recovery key')), keyBox,
    actions(button(L('Kopyala', 'Copy'), async () => {
      try {
        if (!navigator.clipboard?.writeText) throw new Error('unavailable');
        await navigator.clipboard.writeText(keyBox.value);
        copyStatus.textContent = L('Panoya kopyalandı. Güvenli bir yerde sakla.', 'Copied to the clipboard. Keep it somewhere safe.');
      } catch {
        keyBox.focus();
        keyBox.select();
        copyStatus.textContent = L('Otomatik kopyalama kullanılamıyor. Seçili anahtarı elle kopyala.', 'Automatic copy isn’t available. Copy the selected key by hand.');
      }
    }), ...recoveryTools(() => keyBox.value, copyStatus)),
    copyStatus, saved.node, actions(hide));
  const wipeKey = () => { keyBox.value = ''; secretBox.hidden = true; copyStatus.textContent = ''; saved.input.checked = false; hide.disabled = true; };
  saved.input.addEventListener('change', () => { hide.disabled = !saved.input.checked; });
  hide.addEventListener('click', wipeKey);
  const rotate = el('button', { type: 'button', class: 'secondary' }, L('Yeni kurtarma anahtarı üret', 'Generate a new recovery key'));
  rotate.addEventListener('click', () => {
    if (!alive() || rotate.disabled) return;
    if (!rotatePassword.value) { rotateError.textContent = L('Önce parolanı yaz.', 'Enter your password first.'); rotateError.hidden = false; return; }
    closeDialog = confirmAction({ title: L('Kurtarma anahtarı yenilensin mi?', 'Renew the recovery key?'), description: L('Yeni bir kurtarma anahtarı üretilir ve bir kez gösterilir. Eski anahtar hemen çalışmaz hale gelir; yenisini kaydetmeden bu ekranı kapatma. Senkron sahip anahtarı da yeni anahtarla yeniden sarılır, senkron çalışmaya devam eder.', 'A new recovery key is generated and shown once. The old key stops working immediately; don’t close this screen before saving the new one. The sync owner key is re-wrapped with the new key, so sync keeps working.'), label: L('Yenile', 'Renew'), notify: ctx.notify, action: async () => {
      rotate.disabled = true;
      rotateError.hidden = true;
      const body = { password: rotatePassword.value };
      rotatePassword.value = '';
      try {
        const result = await ctx.api('/v1/account/recovery-key', { method: 'POST', body });
        body.password = null;
        if (typeof result?.recovery_key !== 'string' || !result.recovery_key) throw fail('', L('Yanıt okunamadı. Eski anahtarın çalışıp çalışmadığını kontrol et.', 'The response couldn’t be read. Check whether the old key still works.'));
        if (!alive()) { result.recovery_key = null; return; }
        keyBox.value = result.recovery_key;
        result.recovery_key = null;
        secretBox.hidden = false;
        secretBox.scrollIntoView?.({ block: 'nearest', behavior: 'instant' });
        keyBox.focus();
        ctx.notify(L('Kurtarma anahtarı yenilendi. Yeni anahtarı şimdi kaydet.', 'Recovery key renewed. Save the new key now.'));
      } catch (error) {
        throw error.name === 'AbortError' ? error : new Error(explain(error));
      } finally { rotate.disabled = false; }
    } });
  });
  const rotateForm = el('div', {}, passwordField('rotate-password-field', L('Parola', 'Password'), rotatePassword, L('Anahtarı yenilemek için parolanı yeniden doğrulaman gerekir.', 'To renew the key you need to confirm your password again.')), actions(rotate), rotateError);

  // K36: the computers that may open this (VDS) panel with one click; no card elsewhere
  const grants = await grantsCard(ctx);
  const node = el('div', { class: 'page' },
    heading(L('Hesap', 'Account'), L('Kasa parolanı değiştir ve kurtarma anahtarını yenile.', 'Change your vault password and renew the recovery key.'), '09'),
    secretBox,
    card(L('Parolayı değiştir', 'Change password'), el('p', {}, L('Parola kasanın anahtarını açar. Yanlış denemeler giriş denemeleri gibi sınırlanır.', 'The password unlocks the vault key. Wrong attempts are rate-limited like sign-in attempts.')), passwordForm),
    card(L('Kurtarma anahtarını yenile', 'Renew the recovery key'), el('p', {}, L('Kurtarma anahtarını kaybettiysen veya paylaştıysan yenile. Eski anahtar çalışmaz hale gelir; yenisi yalnız bir kez gösterilir.', 'Renew it if you lost or shared the recovery key. The old key stops working; the new one is shown only once.')), rotateForm),
    card(L('Bu cihaza özel ayarlar', 'Settings for this device'), el('p', {}, rich(L('Cihaz anahtarı (`kapi device …`) ve otomatik başlatma (`kapi autostart …`) bu bilgisayarın yerel ayarlarıdır; panelden değil, komut satırından veya tepsi menüsünden yönetilir.', 'The device key (`kapi device …`) and autostart (`kapi autostart …`) are local settings of this computer; they’re managed from the command line or the tray menu, not from the panel.')))),
    grants?.node);
  const wipeAll = () => { wipePasswords(); rotatePassword.value = ''; wipeKey(); };
  window.addEventListener?.('pagehide', wipeAll);
  return { node, dispose() { disposed = true; wipeAll(); closeDialog(); grants?.dispose(); window.removeEventListener?.('pagehide', wipeAll); } };
}
