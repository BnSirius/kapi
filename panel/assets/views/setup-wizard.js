import { L } from '../i18n.js';
import { api } from '../api.js';
import { el, field, passwordField, button, actions, errorBox, showError, recoveryTools } from './ui.js';
import { explain, browserZone, SETUP_CODE_COMMAND } from './setup.js';
import { MIN_PASSWORD } from '../password-policy.js';
import { SERVER_STEPS, wizardShell, stepFrame, notice, copyBox } from './wizard-ui.js';

/** Docker kurulumunda kurulum kodunu yazan komut (K57); günlükten okumaya gerek yoktur. */
export { SETUP_CODE_COMMAND };
/** Kurtarma anahtarı onayı: son kaç harf-rakam yazılır (uygulama sihirbazıyla aynı). */
export const CONFIRM_CHARS = 6;

const normalizeKey = value => String(value ?? '').trim().toUpperCase();
/** Yazılan metin anahtarın son `CONFIRM_CHARS` karakteriyle eşleşiyor mu: tireler dahil, ekranda göründüğü gibi (…-ZY3E-5AFG → E-5AFG); büyük/küçük harf önemsiz. */
export function confirmsKey(key, typed, count = CONFIRM_CHARS) {
  const full = normalizeKey(key), tail = normalizeKey(typed);
  return full.length >= count && tail.length === count && full.endsWith(tail);
}

/** Sihirbaza özgü hata metni: kod yanlışsa komutu da hatırlatır; geri kalanı eski kurulum ekranıyla aynıdır. */
function reason(failure) {
  if (failure.code === 'SETUP_CODE_WRONG') return L(`Kurulum kodu yanlış. Kodu aynen kopyala: ${SETUP_CODE_COMMAND}`, `The setup code is wrong. Copy it exactly: ${SETUP_CODE_COMMAND}`);
  if (failure.code === 'SETUP_CODE_VOID') return L('Kurulum kodu geçersiz kılındı (çok fazla yanlış deneme). Sunucuyu yeniden başlat (docker compose restart kapi), sonra komutla yeni kodu al.', 'The setup code was voided (too many wrong attempts). Restart the server (docker compose restart kapi), then get the new code with the command.');
  return explain(failure);
}

/**
 * VDS (sunucu rolü) ilk kurulumu, 1-4. adımlar: hoş geldin, kurulum kodu, parola, kurtarma anahtarı. Kasa 3. adımda
 * oluşur ve kilitli kalır (K4); 4. adımdan sonra `onDone` panelin giriş ekranına geçirir (parola bir kez daha, K56) ve
 * giriş sonrası 5-8. adımlar `onboarding.js` ile sürer. Kod, parola ve anahtar yalnız bellekte ve alan değerlerinde durur.
 * Yanlış kodun bekleme süresi (`429 Retry-After`) ve tavanı eski kurulum ekranıyla aynı çalışır.
 */
export function serverSetupView({ info, onDone, signal }) {
  let step = 0, busy = false, blockedUntil = 0, timer = null;
  const voided = info?.code_active === false;
  const data = { code: '', password: '', device: '', zone: browserZone(), key: '' };
  const shell = wizardShell({ steps: SERVER_STEPS });
  let tickTargets = { send: null, countdown: null };

  const tick = () => {
    const left = Math.max(0, Math.ceil((blockedUntil - Date.now()) / 1000));
    const { send, countdown } = tickTargets;
    if (send) send.disabled = voided || busy || left > 0;
    if (countdown) countdown.textContent = left ? L(`Yeniden denemek için ${left} sn bekle.`, `Wait ${left} s before trying again.`) : '';
    if (!left && timer) { clearInterval(timer); timer = null; }
  };
  const startBackoff = seconds => {
    blockedUntil = Date.now() + seconds * 1000;
    clearInterval(timer);
    timer = setInterval(tick, 1000);
  };
  const guard = event => { event.preventDefault(); event.returnValue = ''; };
  const stopGuard = () => { globalThis.removeEventListener?.('beforeunload', guard); };
  const wipeSecrets = () => { data.code = ''; data.password = ''; data.key = ''; };

  const go = (index, flash) => {
    step = index;
    tickTargets = { send: null, countdown: null };
    const render = [welcome, codeStep, passwordStep, recoveryStep][index];
    shell.setStep(index, render(flash));
    tick();
  };

  // ---- 1. hoş geldin -------------------------------------------------------------------------------
  function welcome() {
    const start = el('button', { type: 'button', class: 'primary', onClick: () => go(1) }, L('Başla', 'Start'));
    return stepFrame({ icon: 'star', title: L('kapi sunucuna hoş geldin', 'Welcome to your kapi server'), lead: L('Birkaç adımda sunucunun kasasını kuracak, kendi bilgisayarını bağlayacak ve bulut kaynaklarını açacaksın. İlk dört adım (bu sayfa) kasayı oluşturur.', 'In a few steps you will create the server’s vault, connect your own computer and turn on cloud sources. The first four steps (this page) create the vault.') },
      notice('warn', L('Önce şunu bil: sunucu kilitli başlar', 'First, know this: the server starts locked'),
        L('Sunucu her yeniden başladığında (güncelleme, çökme, yeniden başlatma) kasa kilitli açılır ve sen parolanı yazana kadar kilitli kalır. Kilitliyken kapi veri toplamaz ve okumaz.', 'Every time the server restarts (update, crash, reboot) the vault opens locked and stays locked until you type your password. While locked, kapi neither collects nor reads data.'),
        L('Kilitli kaldığı aralıkta canlı veriler (anlık şarkı, izleme durumu) kaçırılır; geçmişi geri getirebilen kaynaklar sonradan tamamlar, diğerleri tamamlayamaz. Kilidi mümkün olduğunca çabuk aç.', 'Live data (the current track, what you’re watching) is missed in the locked interval; sources that can fetch history fill the gap later, others can’t. Unlock as soon as you can.')),
      el('ul', { class: 'wz-road' },
        ...[[L('Kurulum kodu', 'Setup code'), L('Sunucuda tek komutla alınır.', 'Obtained with one command on the server.')], [L('Parola ve anahtar', 'Password and key'), L('Kasa parolası ve bir kez gösterilen kurtarma anahtarı.', 'The vault password and a recovery key shown once.')], [L('Bilgisayarını bağla', 'Connect your computer'), L('Tek bir kodla, parmak izlerini karşılaştırarak.', 'With a single code, comparing fingerprints.')]]
          .map(([title, body], position) => el('li', {}, el('span', { class: 'wz-road__n' }, String(position + 1)), el('strong', {}, title), el('span', { class: 'hint' }, body)))),
      el('div', { class: 'wz-actions' }, start));
  }

  // ---- 2. kurulum kodu -----------------------------------------------------------------------------
  function codeStep(flash) {
    const command = copyBox(SETUP_CODE_COMMAND, L('Kurulum kodunu yazdıran komut', 'Command that prints the setup code'));
    const code = el('input', { type: 'text', name: 'setup-code', autocomplete: 'off', autocapitalize: 'characters', spellcheck: 'false', required: true, maxlength: 64, placeholder: 'ABCD-EFGH-…', value: data.code });
    const error = errorBox();
    const countdown = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
    const send = el('button', { type: 'submit', class: 'primary', disabled: voided }, L('Kodu doğrula', 'Check the code'));
    tickTargets = { send, countdown };
    if (flash) showError(error, flash);
    const form = el('form', { class: 'wz-form', onSubmit: async event => {
      event.preventDefault();
      if (busy || voided || blockedUntil > Date.now()) return;
      error.hidden = true;
      const value = code.value.trim();
      if (!value) { showError(error, new Error(L('Sunucudaki komutun yazdığı kurulum kodunu yaz.', 'Enter the setup code the command printed.'))); code.focus(); return; }
      busy = true;
      tick();
      try {
        // Kod doğruysa sunucu bir sonraki denetim olan parola uzunluğuna geçer (ACCOUNT_PASSWORD_SHORT) ve bu
        // hata deneme saymaz; kod yanlışsa SETUP_CODE_WRONG gelir. Böylece kod, parola sorulmadan önce doğrulanır.
        await api('/v1/setup', { method: 'POST', body: { code: value, password: 'x' }, signal, login: true });
        throw Object.assign(new Error('unexpected'), { code: 'X' });
      } catch (failure) {
        if (failure.name === 'AbortError' || signal.aborted) return;
        if (failure.code === 'ACCOUNT_PASSWORD_SHORT') { data.code = value; busy = false; go(2); return; }
        showError(error, Object.assign(new Error(reason(failure)), { status: failure.status }));
        if (failure.status === 429) startBackoff(failure.retryAfter);
        else if (failure.code === 'SETUP_CODE_WRONG') code.focus();
      } finally { busy = false; tick(); }
    } },
    field('setup-code', L('Kurulum kodu', 'Setup code'), code, L('Büyük/küçük harf ve tireler önemsizdir. Kod yalnız sunucu belleğinde durur, diske yazılmaz.', 'Case and dashes don’t matter. The code lives only in the server’s memory and is never written to disk.')),
    voided ? el('p', { class: 'form-error', role: 'alert' }, reason({ code: 'SETUP_CODE_VOID' })) : null,
    error, countdown,
    actions(button(L('Geri', 'Back'), () => go(0), 'quiet'), send));
    return stepFrame({ icon: 'terminal', title: L('Kurulum kodunu al', 'Get the setup code'), lead: L('Kasayı yalnız sunucuya erişimi olan biri kurabilsin diye tek kullanımlık bir kod var. Sunucuda şu komutu çalıştır ve çıkan kodu aşağıya yaz.', 'A one-time code makes sure only someone with access to the server can create the vault. Run this command on the server and type the code below.') },
      command.node, form);
  }

  // ---- 3. parola -------------------------------------------------------------------------------------
  function passwordStep() {
    const password = el('input', { type: 'password', name: 'password', autocomplete: 'new-password', required: true, maxlength: 1024 });
    const again = el('input', { type: 'password', name: 'password-again', autocomplete: 'new-password', required: true, maxlength: 1024 });
    const device = el('input', { type: 'text', name: 'device-name', autocomplete: 'off', maxlength: 128, placeholder: L('ör. Sunucu', 'e.g. Server'), value: data.device });
    const zone = el('input', { type: 'text', name: 'timezone', autocomplete: 'off', spellcheck: 'false', maxlength: 64, value: data.zone, list: 'setup-zones' });
    const zones = typeof Intl.supportedValuesOf === 'function' ? Intl.supportedValuesOf('timeZone') : [];
    const error = errorBox();
    const countdown = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
    const send = el('button', { type: 'submit', class: 'primary' }, L('Kasayı oluştur', 'Create the vault'));
    tickTargets = { send, countdown };
    const form = el('form', { class: 'wz-form', onSubmit: async event => {
      event.preventDefault();
      if (busy || blockedUntil > Date.now()) return;
      error.hidden = true;
      if ([...password.value].length < MIN_PASSWORD) { showError(error, new Error(explain({ code: 'ACCOUNT_PASSWORD_SHORT' }))); password.focus(); return; }
      if (password.value !== again.value) { showError(error, new Error(L('Parolalar eşleşmiyor.', 'The passwords don’t match.'))); again.focus(); return; }
      data.device = device.value.trim();
      data.zone = zone.value.trim();
      const body = { code: data.code, password: password.value };
      if (data.device) body.device_name = data.device;
      if (data.zone) body.timezone = data.zone;
      busy = true;
      tick();
      try {
        const result = await api('/v1/setup', { method: 'POST', body, signal, login: true });
        body.password = null;
        const key = result?.recovery_key;
        if (typeof key !== 'string' || !key) throw Object.assign(new Error(L('Yanıt okunamadı. Sunucu günlüğüne bak; kasa oluşmuş olabilir, sayfayı yenile.', 'The response couldn’t be read. Check the server log; the vault may exist, refresh the page.')), { code: 'X' });
        if (signal.aborted) return;
        password.value = ''; again.value = '';
        data.password = ''; data.code = '';
        data.key = key;
        globalThis.addEventListener?.('beforeunload', guard);
        busy = false;
        go(3);
        return;
      } catch (failure) {
        if (failure.name === 'AbortError' || signal.aborted) return;
        // Kod bu arada geçersiz olduysa ya da bekleme başladıysa kod adımına dön; kalan hatalar burada gösterilir.
        if (failure.code === 'SETUP_CODE_WRONG' || failure.code === 'SETUP_CODE_VOID' || (failure.status === 429)) {
          if (failure.status === 429) startBackoff(failure.retryAfter);
          busy = false;
          go(1, Object.assign(new Error(failure.status === 429 ? explain(failure) : reason(failure)), { status: failure.status }));
          return;
        }
        showError(error, Object.assign(new Error(reason(failure)), { status: failure.status }));
      } finally { busy = false; tick(); }
    } },
    passwordField('setup-password', L(`Kasa parolası (en az ${MIN_PASSWORD} karakter)`, `Vault password (at least ${MIN_PASSWORD} characters)`), password, L('Her girişte ve sunucu yeniden başladığında bu parolayı yazacaksın. Kurtarma anahtarından ayrıdır.', 'You will type this on every sign-in and after each server restart. It is separate from the recovery key.'), { linked: { 'setup-password-again': again } }),
    passwordField('setup-password-again', L('Parola (tekrar)', 'Password (again)'), again, undefined, { toggle: false }),
    el('details', { class: 'more' }, el('summary', {}, L('İsteğe bağlı: cihaz adı ve saat dilimi', 'Optional: device name and time zone')),
      field('setup-device', L('Cihaz adı', 'Device name'), device),
      field('setup-zone', L('Saat dilimi', 'Time zone'), zone, L('Tarayıcından önerildi; günlük özetler bu dilime göre kesilir.', 'Suggested from your browser; daily summaries are cut along this zone.')),
      el('datalist', { id: 'setup-zones' }, zones.map(name => el('option', { value: name })))),
    error, countdown,
    actions(button(L('Geri', 'Back'), () => go(1), 'quiet'), send));
    return stepFrame({ icon: 'lock', title: L('Kasa parolanı seç', 'Choose your vault password') , lead: L('Parola kasanın anahtarını korur; sunucu onu saklamaz. Unutursan bir sonraki adımdaki kurtarma anahtarı tek yoldur.', 'The password protects the vault’s key; the server doesn’t keep it. If you forget it, the recovery key on the next step is the only way back.') }, form);
  }

  // ---- 4. kurtarma anahtarı --------------------------------------------------------------------------
  function recoveryStep() {
    const keyBox = el('textarea', { id: 'setup-recovery-key', class: 'setup-key', readOnly: true, rows: 3, spellcheck: 'false', autocomplete: 'off', 'aria-describedby': 'wz-recovery-warning' });
    keyBox.value = data.key;
    const status = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
    const typed = el('input', { type: 'text', name: 'recovery-confirm', autocomplete: 'off', autocapitalize: 'characters', spellcheck: 'false', maxlength: 24, placeholder: 'E-5AFG' });
    const wrong = el('p', { class: 'form-error', role: 'alert', hidden: true }, L('Son 6 karakter anahtarla uyuşmuyor. Tireyi de yazdığından emin ol ve anahtara yeniden bak.', 'The last 6 characters don’t match the key. Make sure you included the dash, and look at the key again.'));
    const proceed = el('button', { type: 'submit', class: 'primary' }, L('Kaydettim, devam et', 'I’ve saved it, continue'));
    const form = el('form', { class: 'wz-form', onSubmit: event => {
      event.preventDefault();
      if (!confirmsKey(data.key, typed.value)) { wrong.hidden = false; typed.focus(); return; }
      wrong.hidden = true;
      keyBox.value = ''; typed.value = ''; data.key = '';
      stopGuard();
      onDone();
    } },
    field('recovery-confirm', L('Anahtarın son 6 karakterini tire dahil yaz', 'Type the last 6 characters of the key, dashes included'), typed, L('Ekranda göründüğü gibi yaz; harf büyüklüğü önemsiz. Örnek: …-ZY3E-5AFG için E-5AFG.', 'Type it exactly as shown; case doesn’t matter. Example: for …-ZY3E-5AFG type E-5AFG.')),
    wrong, actions(proceed));
    const copy = button(L('Kopyala', 'Copy'), async () => {
      try {
        if (!navigator.clipboard?.writeText) throw new Error('unavailable');
        await navigator.clipboard.writeText(keyBox.value);
        status.textContent = L('Panoya kopyalandı. Güvenli bir yerde sakla.', 'Copied to the clipboard. Keep it somewhere safe.');
      } catch {
        keyBox.focus();
        keyBox.select();
        status.textContent = L('Otomatik kopyalama kullanılamıyor. Seçili anahtarı elle kopyala.', 'Automatic copy isn’t available. Copy the selected key by hand.');
      }
    });
    return stepFrame({ icon: 'key', title: L('Kasa oluşturuldu — kurtarma anahtarın', 'Vault created — your recovery key'), lead: L('Bu anahtar yalnız bir kez gösterilir; sunucu onu saklamaz ve günlüğe yazmaz.', 'This key is shown only once; the server doesn’t keep it or write it to the log.') },
      notice('warn', L('Parolanı unutursan tek yol bu', 'If you forget the password this is the only way'), el('p', { id: 'wz-recovery-warning', class: 'wz-notice__text' }, L('Şimdi güvenli bir yere (parola yöneticisi, kâğıt) kaydet.', 'Save it somewhere safe now (password manager, paper).'))),
      el('label', { for: 'setup-recovery-key' }, L('Kurtarma anahtarı', 'Recovery key')), keyBox,
      actions(copy, ...recoveryTools(() => keyBox.value, status)), status, form,
      el('p', { class: 'hint' }, L('Devam edince panel kasanın kilidini açman için parolanı bir kez daha ister (sunucu kilitli başlar), sonra bilgisayarını bağlarsın.', 'Continuing makes the panel ask for your password once more to unlock the vault (the server starts locked); then you connect your computer.')));
  }

  go(0);
  const dispose = () => { clearInterval(timer); wipeSecrets(); stopGuard(); };
  return { node: shell.node, dispose, get step() { return step; } };
}
