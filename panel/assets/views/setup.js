import { L } from '../i18n.js';
import { api } from '../api.js';
import { MIN_PASSWORD } from '../password-policy.js';
import { el, field, passwordField, check, button, actions, errorBox, showError, recoveryTools } from './ui.js';

export { MIN_PASSWORD };

/** Sunucuda kurulum kodunu yazdıran komut (docker kurulumu); ekranlar ve ipuçları bunu paylaşır. */
export const SETUP_CODE_COMMAND = 'docker compose exec kapi kapi setup-code';

/** Sunucunun sabit makine kodlarına karşılık gelen metinler; kullanıcı verisi hiçbir zaman buraya girmez. */
export function explain(failure) {
  switch (failure.code) {
    case 'SETUP_CODE_WRONG': return L(`Kurulum kodu yanlış. Kodu aynen kopyala: ${SETUP_CODE_COMMAND}`, `The setup code is wrong. Copy it exactly: ${SETUP_CODE_COMMAND}`);
    case 'SETUP_CODE_VOID': return L('Kurulum kodu geçersiz kılındı (çok fazla yanlış deneme). Sunucuyu yeniden başlat (docker compose restart kapi) ve günlükteki yeni kodu kullan.', 'The setup code was voided (too many wrong attempts). Restart the server (docker compose restart kapi) and use the new code in the log.');
    case 'SETUP_INSECURE_TRANSPORT': return L('Kurulum yalnız HTTPS ile (ya da sunucunun kendi makinesinden) yapılabilir. Paneli https:// adresiyle aç.', 'Setup works only over HTTPS (or from the server machine itself). Open the panel with its https:// address.');
    case 'ACCOUNT_PASSWORD_SHORT': return L(`Parola en az ${MIN_PASSWORD} karakter olmalı.`, `The password must be at least ${MIN_PASSWORD} characters.`);
    case 'TIMEZONE_INVALID': return L('Saat dilimi tanınmadı. Europe/Istanbul gibi bir ad yaz ya da boş bırak.', 'The time zone isn’t recognised. Enter a name like Europe/Istanbul or leave it empty.');
    case 'FIELD_INVALID': return L('Cihaz adı geçersiz (1-128 karakter, denetim karakteri yok).', 'The device name is invalid (1–128 characters, no control characters).');
    case 'SETUP_FAILED': return failure.status === 409
      ? L('Kasa bu arada başka yoldan oluşturulmuş. Sayfayı yenile.', 'The vault was created another way in the meantime. Refresh the page.')
      : L('Kurulum tamamlanamadı. Sunucu günlüğüne ve veri dizininin izinlerine bak, sonra yeniden dene.', 'Setup couldn’t be completed. Check the server log and the data directory permissions, then try again.');
    default: return failure.status === 404
      ? L('Kurulum zaten tamamlanmış. Sayfayı yenile.', 'Setup is already complete. Refresh the page.')
      : failure.message;
  }
}

export function browserZone() {
  try { return Intl.DateTimeFormat().resolvedOptions().timeZone || ''; }
  catch { return ''; }
}

/**
 * İlk kurulum ekranı (sunucu `--setup` kipinde, kasa yokken). İki aşama: form → kurtarma anahtarı.
 * Kod, parola ve kurtarma anahtarı yalnız bellekte ve alan değerlerinde durur; metinler textContent ile basılır.
 */
export function setupView({ info, onDone, signal }) {
  let timer;
  let blockedUntil = 0;
  let busy = false;
  const voided = info?.code_active === false;
  const code = el('input', { type: 'text', name: 'setup-code', autocomplete: 'off', autocapitalize: 'characters', spellcheck: 'false', required: true, maxlength: 64, placeholder: 'ABCD-EFGH-…' });
  const password = el('input', { type: 'password', name: 'password', autocomplete: 'new-password', required: true, maxlength: 1024 });
  const again = el('input', { type: 'password', name: 'password-again', autocomplete: 'new-password', required: true, maxlength: 1024 });
  const device = el('input', { type: 'text', name: 'device-name', autocomplete: 'off', maxlength: 128, placeholder: L('ör. Sunucu', 'e.g. Server') });
  const zone = el('input', { type: 'text', name: 'timezone', autocomplete: 'off', spellcheck: 'false', maxlength: 64, value: browserZone(), list: 'setup-zones' });
  const zones = typeof Intl.supportedValuesOf === 'function' ? Intl.supportedValuesOf('timeZone') : [];
  const zoneList = el('datalist', { id: 'setup-zones' }, zones.map(name => el('option', { value: name })));
  const error = errorBox();
  const countdown = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const send = el('button', { type: 'submit', class: 'primary', disabled: voided }, L('Kasayı oluştur', 'Create the vault'));
  const notice = voided ? el('p', { class: 'form-error', role: 'alert' }, explain({ code: 'SETUP_CODE_VOID' })) : null;

  const tick = () => {
    const left = Math.max(0, Math.ceil((blockedUntil - Date.now()) / 1000));
    send.disabled = voided || busy || left > 0;
    countdown.textContent = left ? L(`Yeniden denemek için ${left} sn bekle.`, `Wait ${left} s before trying again.`) : '';
    if (!left && timer) { clearInterval(timer); timer = null; }
  };
  const wipe = () => { code.value = ''; password.value = ''; again.value = ''; };

  // ---- 2. aşama: kurtarma anahtarı --------------------------------------------------------------
  const keyBox = el('textarea', { id: 'setup-recovery-key', class: 'setup-key', readOnly: true, rows: 3, spellcheck: 'false', autocomplete: 'off', 'aria-describedby': 'setup-recovery-warning' });
  const saved = check('setup-recovery-saved', L('Kurtarma anahtarını güvenli bir yere kaydettim', 'I’ve saved the recovery key somewhere safe'));
  const copyStatus = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const proceed = el('button', { type: 'button', class: 'primary', disabled: true }, L('Devam et', 'Continue'));
  const guard = event => { event.preventDefault(); event.returnValue = ''; };
  const stopGuard = () => { globalThis.removeEventListener?.('beforeunload', guard); };
  const wipeKey = () => { keyBox.value = ''; copyStatus.textContent = ''; saved.input.checked = false; proceed.disabled = true; };
  saved.input.addEventListener('change', () => { proceed.disabled = !saved.input.checked; });
  proceed.addEventListener('click', () => {
    if (!saved.input.checked) return;
    wipeKey();
    stopGuard();
    onDone();
  });
  const recoveryTitle = el('h2', { id: 'setup-recovery-title', tabindex: '-1' }, L('Kasa oluşturuldu — kurtarma anahtarın', 'Vault created — your recovery key'));
  const recovery = el('section', { class: 'token-secret', hidden: true, 'aria-labelledby': 'setup-recovery-title' },
    recoveryTitle,
    el('p', { id: 'setup-recovery-warning' }, L('Bu anahtar yalnız bir kez gösterilir; sunucu onu saklamaz ve günlüğe yazmaz. Parolanı unutursan verine dönmenin tek yolu budur. Şimdi güvenli bir yere (parola yöneticisi, kâğıt) kaydet.', 'This key is shown only once; the server doesn’t keep it or write it to the log. If you forget the password it is the only way back to your data. Save it somewhere safe now (password manager, paper).')),
    el('label', { for: 'setup-recovery-key' }, L('Kurtarma anahtarı', 'Recovery key')), keyBox,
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
    copyStatus, saved.node, actions(proceed),
    el('p', { class: 'hint' }, L('Devam edince kasa parolanla giriş ekranına geçilir (sunucu kilitli başlar).', 'Continuing takes you to the sign-in screen with your vault password (the server starts locked).')));

  // ---- 1. aşama: form ----------------------------------------------------------------------------
  const form = el('form', { class: 'login-form', onSubmit: async event => {
    event.preventDefault();
    if (busy || voided || blockedUntil > Date.now()) return;
    error.hidden = true;
    const text = code.value.trim();
    if (!text) { showError(error, new Error(L('Sunucunun yazdırdığı kurulum kodunu yaz.', 'Enter the setup code the server printed.'))); code.focus(); return; }
    if ([...password.value].length < MIN_PASSWORD) { showError(error, new Error(explain({ code: 'ACCOUNT_PASSWORD_SHORT' }))); password.focus(); return; }
    if (password.value !== again.value) { showError(error, new Error(L('Parolalar eşleşmiyor.', 'The passwords don’t match.'))); again.focus(); return; }
    const body = { code: text, password: password.value };
    if (device.value.trim()) body.device_name = device.value.trim();
    if (zone.value.trim()) body.timezone = zone.value.trim();
    busy = true;
    tick();
    try {
      const result = await api('/v1/setup', { method: 'POST', body, signal, login: true });
      body.password = null;
      const key = result?.recovery_key;
      if (typeof key !== 'string' || !key) throw Object.assign(new Error(L('Yanıt okunamadı. Sunucu günlüğüne bak; kasa oluşmuş olabilir, sayfayı yenile.', 'The response couldn’t be read. Check the server log; the vault may exist, refresh the page.')), { code: 'X' });
      if (signal.aborted) return;
      wipe();
      keyBox.value = key;
      form.hidden = true;
      copy.hidden = true;
      recovery.hidden = false;
      globalThis.addEventListener?.('beforeunload', guard);
      recoveryTitle.focus({ preventScroll: true });
    } catch (failure) {
      if (failure.name === 'AbortError' || signal.aborted) return;
      showError(error, Object.assign(new Error(explain(failure)), { status: failure.status }));
      if (failure.status === 429) {
        blockedUntil = Date.now() + failure.retryAfter * 1000;
        clearInterval(timer);
        timer = setInterval(tick, 1000);
      } else if (failure.code === 'SETUP_CODE_WRONG') code.focus();
    } finally { busy = false; tick(); }
  } },
  field('setup-code', L('Kurulum kodu', 'Setup code'), code, L(`Sunucuda şu komutla yazdırılır: ${SETUP_CODE_COMMAND}. Büyük/küçük harf ve tireler önemsizdir.`, `Printed on the server with: ${SETUP_CODE_COMMAND}. Case and dashes don’t matter.`)),
  passwordField('setup-password', L(`Kasa parolası (en az ${MIN_PASSWORD} karakter)`, `Vault password (at least ${MIN_PASSWORD} characters)`), password, L('Her girişte ve sunucu yeniden başladığında bu parolayı yazacaksın. Kurtarma anahtarından ayrıdır.', 'You will type this on every sign-in and after each server restart. It is separate from the recovery key.'), { linked: { 'setup-password-again': again } }),
  passwordField('setup-password-again', L('Parola (tekrar)', 'Password (again)'), again, undefined, { toggle: false }),
  field('setup-device', L('Cihaz adı (isteğe bağlı)', 'Device name (optional)'), device),
  field('setup-zone', L('Saat dilimi (isteğe bağlı)', 'Time zone (optional)'), zone, L('Tarayıcından önerildi; günlük özetler bu dilime göre kesilir.', 'Suggested from your browser; daily summaries are cut along this zone.')),
  zoneList, notice, error, countdown, send);

  const copy = el('div', { class: 'login-copy' },
    el('p', { class: 'eyebrow' }, el('span', { lang: 'en' }, 'kapi'), L(' / ilk kurulum', ' / first-time setup')),
    el('h1', { tabindex: '-1' }, L('Kasanı oluştur', 'Create your vault')),
    el('p', { class: 'lede' }, L('Bu sunucuda henüz kasa yok. Günlüğe yazılan tek kullanımlık kodla kasa parolanı belirle.', 'There is no vault on this server yet. Use the one-time code from the log to choose your vault password.')),
    el('p', { class: 'login-footnote' }, L('Kod ve parola yalnız HTTPS ile gönderilir. Kurulum bitince bu ekran bir daha açılmaz.', 'The code and password travel over HTTPS only. Once setup is done this screen never appears again.')));
  const node = el('section', { class: 'login-screen' }, copy, el('div', { class: 'login-panel' }, el('span', { class: 'lock-mark', 'aria-hidden': 'true' }, '○'), form, recovery));
  return { node, dispose() { clearInterval(timer); wipe(); wipeKey(); stopGuard(); } };
}
