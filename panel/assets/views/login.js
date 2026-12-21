import { L } from '../i18n.js';
import { api } from '../api.js';
import { el, passwordField, errorBox, showError, isRemoteHost, serverLockNote } from './ui.js';

export function loginView({ locked, afterSetup = false, onSuccess, signal }) {
  let timer;
  let blockedUntil = 0;
  let busy = false;
  const password = el('input', { type: 'password', name: 'password', autocomplete: 'current-password', required: true });
  const error = errorBox();
  const countdown = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const send = el('button', { type: 'submit', class: 'primary' }, locked ? L('Kilidi aç ve giriş yap', 'Unlock and sign in') : L('Giriş yap', 'Sign in'));
  const tick = () => {
    const left = Math.max(0, Math.ceil((blockedUntil - Date.now()) / 1000));
    send.disabled = busy || left > 0;
    countdown.textContent = left ? L(`Yeniden denemek için ${left} sn bekle.`, `Wait ${left} s before trying again.`) : '';
    if (!left && timer) { clearInterval(timer); timer = null; }
  };
  const form = el('form', { class: 'login-form', onSubmit: async event => {
    event.preventDefault();
    if (busy || blockedUntil > Date.now()) return;
    busy = true;
    error.hidden = true;
    tick();
    let secret = password.value;
    password.value = '';
    const request = api('/v1/panel/login', { method: 'POST', body: { password: secret }, signal, login: true });
    secret = null;
    try { await request; if (!signal.aborted) await onSuccess(); }
    catch (failure) {
      if (failure.name === 'AbortError' || signal.aborted) return;
      showError(error, failure);
      if (failure.status === 429) {
        blockedUntil = Date.now() + failure.retryAfter * 1000;
        clearInterval(timer);
        timer = setInterval(tick, 1000);
      } else password.focus();
    } finally { busy = false; tick(); }
  } }, passwordField('login-password', L('Kasa parolası', 'Vault password'), password, L('Parolan yalnız bu giriş isteğinde kullanılır.', 'Your password is only used for this sign-in request.') + (afterSetup ? ' ' + L('Kurulumda yazdığın parolayı aynen yaz; büyük/küçük harf ve boşluklar önemlidir.', 'Type the password you chose during setup exactly; upper/lower case and spaces matter.') : '')), error, countdown, send);
  const node = el('section', { class: 'login-screen' }, el('div', { class: 'login-copy' }, el('p', { class: 'eyebrow' }, el('span', { lang: 'en' }, 'kapi'), L(' / özel alan', ' / private space')), el('h1', { tabindex: '-1' }, locked ? L('kapi kilitli', 'kapi is locked') : L('Giriş', 'Sign in')), el('p', { class: 'lede' }, afterSetup ? L('Kasa oluşturuldu ve sunucu kilitli başlar. Kurulumun 5. adımına geçmeden önce parolanı bir kez daha yazıp kilidi aç.', 'The vault was created and the server starts locked. Type your password once more to unlock it before step 5 of the setup.') : locked ? L('Verilerine erişmek için kasanın kilidini aç.', 'Unlock the vault to reach your data.') : L('Ayarlarını yönetmek için kasa parolanla giriş yap.', 'Sign in with your vault password to manage your settings.')), locked && isRemoteHost() ? serverLockNote() : null, el('p', { class: 'login-footnote' }, L('Kaynakların, erişim izinlerin ve gizlilik kuralların tek yerde.', 'Your sources, access permissions and privacy rules in one place.'))), el('div', { class: 'login-panel' }, el('span', { class: 'lock-mark', 'aria-hidden': 'true' }, '○'), form));
  return { node, dispose() { clearInterval(timer); password.value = ''; } };
}
