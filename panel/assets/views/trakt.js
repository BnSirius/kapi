import { L } from '../i18n.js';
import { stateLabel } from '../format.js';
import { connectionTest } from './connection-test.js';
import { el, card, field, check, button, actions, errorBox, submit, confirmAction, showDialog, more, extLink } from './ui.js';
import { reasonText, fieldReasonText } from './reasons.js';

const reasons = {
  trakt_auth_required: L('Trakt hesabını bağla.', 'Connect your Trakt account.'),
  trakt_auth_denied: L('Bu kod uygulamanın sahibi olmayan bir Trakt hesabıyla onaylandı ya da reddedildi; kodu uygulamayı oluşturduğun hesapla gir.', 'This code was approved or rejected with a Trakt account that doesn’t own the app; enter the code with the account that created the app.'),
  trakt_token_expired: L('Trakt oturumu sona erdi. Yeniden bağlan.', 'The Trakt session has ended. Reconnect.'),
  trakt_rate_limited: L('Trakt istek sınırına ulaşıldı. Otomatik olarak beklenecek.', 'Trakt rate limit reached. It will wait automatically.'),
  trakt_unavailable: L('Trakt’a şu anda ulaşılamıyor.', 'Can’t reach Trakt right now.'),
  trakt_invalid_client: L('Trakt uygulama bilgilerini kontrol et.', 'Check the Trakt app details.'),
};
const authLabels = { none: L('Bağlı değil', 'Not connected'), pending: L('Onay bekleniyor', 'Waiting for approval'), connected: L('Bağlandı', 'Connected'), expired: L('Bağlantı süresi doldu', 'Connection expired') };

function authCodeDialog(result, notify) {
  const dialog = el('dialog', { class: 'confirm-dialog trakt-auth-dialog', 'aria-labelledby': 'trakt-auth-title', 'aria-describedby': 'trakt-auth-description' });
  const code = el('input', { class: 'trakt-auth-code', type: 'text', readOnly: true, value: result.user_code, 'aria-label': L('Trakt onay kodu', 'Trakt approval code'), onClick: () => code.select() });
  const message = el('p', { role: 'status', 'aria-live': 'polite' }, L('Onay bekleniyor…', 'Waiting for approval…'));
  const copied = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const countdown = el('p', { class: 'hint', role: 'timer', 'aria-live': 'off' });
  const expiresAt = Date.now() + Number(result.expires_in) * 1000;
  let timer;
  const copy = button(L('Kodu kopyala', 'Copy code'), async () => {
    try {
      await navigator.clipboard.writeText(code.value);
    } catch {
      if (!dialog.open) return;
      code.focus();
      code.select();
      try {
        if (!document.execCommand('copy')) throw new Error();
      } catch {
        copied.textContent = L('Kod kopyalanamadı. Seçili kodu elle kopyalayabilirsin.', 'The code couldn’t be copied. You can copy the selected code by hand.');
        return;
      }
    }
    if (dialog.open) copied.textContent = L('Kopyalandı', 'Copied');
  });
  copy.autofocus = true;
  // Compare the complete address, including scheme, path and any query/fragment.
  const allowed = ['https://auth.trakt.tv/activate', 'https://trakt.tv/activate'].includes(result.verification_url);
  const link = allowed ? el('a', { class: 'secondary', href: result.verification_url, target: '_blank', rel: 'noopener noreferrer' }, L('Trakt onay sayfasını aç', 'Open the Trakt approval page')) : null;
  const close = button(L('Kapat', 'Close'), () => closeDialog());
  dialog.append(el('h2', { id: 'trakt-auth-title' }, L('Trakt\'a bağlan', 'Connect to Trakt')),
    el('p', { id: 'trakt-auth-description' }, L('Kodu, Trakt uygulamasını oluşturan hesapla gir (genelde kendi hesabın).', 'Enter the code with the Trakt account that created the app (usually your own account).')),
    code, actions(copy, link), copied, countdown, message, actions(close));
  const closeDialog = showDialog(dialog, notify, () => {
    clearTimeout(timer);
    code.value = '';
    code.removeAttribute('value');
    dialog.replaceChildren();
  });
  function tick() {
    if (!dialog.open) return;
    const remaining = Math.max(0, Math.ceil((expiresAt - Date.now()) / 1000));
    countdown.textContent = remaining >= 60
      ? L(`Kalan süre: ${Math.floor(remaining / 60)} dk ${remaining % 60} sn`, `Time left: ${Math.floor(remaining / 60)} min ${remaining % 60} s`)
      : L(`Kalan süre: ${remaining} sn`, `Time left: ${remaining} s`);
    if (remaining > 0) timer = setTimeout(tick, 1000);
    else update({ state: 'expired' });
  }
  function update(value) {
    if (!dialog.open) return;
    if (value.state === 'pending' && value.reason !== 'trakt_auth_denied') return;
    clearTimeout(timer);
    if (value.reason === 'trakt_auth_denied') message.textContent = reasons[value.reason];
    else if (value.state === 'expired') message.textContent = L('Kodun süresi doldu. Yeni kod almak için yeniden bağlan.', 'The code has expired. Reconnect to get a new code.');
    else message.textContent = reasons[value.reason] ?? authLabels[value.state] ?? L('Bağlantı okunamadı.', 'The connection couldn’t be read.');
    copy.hidden = true;
  }
  tick();
  return { close: closeDialog, update };
}

export async function traktCard(ctx) {
  async function api(path, options) {
    try { return await ctx.api(path, options); }
    catch (error) {
      if (reasons[error.message]) error.message = reasons[error.message];
      else if (error.status === 400 && fieldReasonText(error.reason)) error.message = fieldReasonText(error.reason);
      throw error;
    }
  }
  const response = await api('/v1/sources/trakt');
  let settings = response.settings;
  let disposed = false;
  let timer;
  let authVersion = 0;
  let authState;
  let currentStatus = response.status;
  let statusTimer;
  let statusVersion = 0;
  let successTimer;
  let authDialog;
  let closeDialog = () => {};
  const error = errorBox();
  const status = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const auth = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const id = el('input', { type: 'password', autocomplete: 'off', placeholder: settings.client_id_set ? L('Kayıtlı', 'Saved') : 'Client ID' });
  const secret = el('input', { type: 'password', autocomplete: 'new-password', placeholder: settings.client_secret_set ? L('Kayıtlı', 'Saved') : 'Client Secret' });
  const enabled = check('trakt-enabled', L('Trakt’tan veri al', 'Collect data from Trakt'), settings.enabled);
  const poll = el('input', { type: 'number', min: 30, max: 600, step: 1, required: true, value: settings.poll_seconds });
  const badge = el('span', { class: 'badge' }, stateLabel(response.status.state));
  function setStatus(value) {
    currentStatus = value;
    badge.textContent = stateLabel(value.state);
    status.textContent = `${stateLabel(value.state)}${value.reason ? ` · ${reasonText(value.reason, reasons)}` : ''}`;
    if (authState === 'connected' && value.state !== 'ok') status.textContent += L(' Bağlandı. İlk veri çekimi birkaç saniye içinde başlar; durum güncellenmezse bir süre sonra yenile.', ' Connected. The first fetch starts within a few seconds; if the status doesn’t update, refresh in a while.');
  }
  setStatus(response.status);
  function stopAuth() { clearTimeout(timer); authVersion++; }
  function stopStatus() { clearTimeout(statusTimer); statusVersion++; }
  async function refreshStatus(deadline = 0, version = statusVersion) {
    try {
      const result = await api('/v1/sources/trakt');
      if (disposed || version !== statusVersion) return;
      setStatus(result.status);
    } finally {
      if (!disposed && version === statusVersion && authState === 'connected' && currentStatus.state !== 'ok' && Date.now() < deadline) {
        statusTimer = setTimeout(async () => {
          if (disposed || version !== statusVersion || Date.now() > deadline) return;
          try { await refreshStatus(deadline, version); } catch { /* Retry within the bounded refresh window. */ }
        }, 5000);
      }
    }
  }
  async function saveSettings() {
    const body = { enabled: enabled.input.checked, poll_seconds: Number(poll.value) };
    if (id.value.trim()) body.client_id = id.value.trim();
    if (secret.value.trim()) body.client_secret = secret.value.trim();
    const result = await api('/v1/sources/trakt', { method: 'PUT', body });
    if (disposed) return;
    settings = result.settings;
    id.value = ''; secret.value = '';
    id.placeholder = settings.client_id_set ? L('Kayıtlı', 'Saved') : 'Client ID';
    secret.placeholder = settings.client_secret_set ? L('Kayıtlı', 'Saved') : 'Client Secret';
    stopStatus();
    setStatus(result.status);
    ctx.refreshOverview();
  }
  async function refreshAuth(forceStatus = false) {
    if (disposed) return;
    const version = authVersion;
    const result = await api('/v1/sources/trakt/auth');
    if (disposed || version !== authVersion) return;
    const previous = authState;
    authState = result.state;
    auth.textContent = `${authLabels[result.state] ?? L('Bağlantı okunamadı', 'The connection couldn’t be read')}${result.reason ? ` · ${reasonText(result.reason, reasons)}` : ''}`;
    authDialog?.update(result);
    setStatus(currentStatus);
    if (result.state === 'pending') timer = setTimeout(() => submit(connect, error, refreshAuth), 2000);
    else {
      ctx.refreshOverview();
      if (result.state === 'connected' && previous === 'pending') {
        const connectedDialog = authDialog;
        clearTimeout(successTimer);
        successTimer = setTimeout(() => {
          if (disposed) return;
          connectedDialog?.close();
          ctx.notify(L('Trakt bağlandı.', 'Trakt connected.'));
        }, 1500);
      }
    }
    if (result.state !== previous || forceStatus) {
      stopStatus();
      await refreshStatus(result.state === 'connected' ? Date.now() + 60000 : 0);
    }
  }
  const save = el('button', { type: 'submit', class: 'primary' }, L('Ayarları kaydet', 'Save settings'));
  const test = connectionTest(ctx, 'trakt', () => {
    const body = {};
    if (id.value.trim()) body.client_id = id.value.trim();
    if (secret.value.trim()) body.client_secret = secret.value.trim();
    return body;
  }, result => result.ok
    ? (result.connected_ok ? L('Bağlı hesap çalışıyor', 'The connected account works') : L('Client ID geçerli. Yeni uygulamalarda Client Secret gerekmez.', 'The Client ID is valid. New apps don’t need a Client Secret.'))
    : (reasons[result.reason] ?? L('Bağlantı kontrol edilemedi.', 'Couldn’t check the connection.')));
  const connect = button(L('Trakt’a bağlan', 'Connect to Trakt'), () => submit(connect, error, async () => {
    stopAuth();
    clearTimeout(successTimer);
    closeDialog();
    await saveSettings();
    if (disposed) return;
    const result = await api('/v1/sources/trakt/auth', { method: 'POST' });
    if (disposed) return;
    authState = 'pending';
    authDialog = authCodeDialog(result, ctx.notify);
    closeDialog = authDialog.close;
    await refreshAuth();
  }));
  const disconnect = button(L('Bağlantıyı kes', 'Disconnect'), () => submit(disconnect, error, async () => {
    stopAuth();
    stopStatus();
    clearTimeout(successTimer);
    await api('/v1/sources/trakt/auth', { method: 'DELETE' });
    if (disposed) return;
    closeDialog();
    await refreshAuth(true);
    ctx.refreshOverview();
  }));
  const remove = button(L('kapi’deki Trakt verisini sil', 'Delete Trakt data in kapi'), () => {
    closeDialog();
    closeDialog = confirmAction({ title: L('Trakt verisi silinsin mi?', 'Delete Trakt data?'), description: L('kapi’deki geçmiş, puanlar, izleme listesi ve ilerleme silinir. Bağlantı bilgileri kalır. Kaynak açıksa yeni kayıtlar gelebilir.', 'History, ratings, watchlist and progress in kapi are deleted. Connection details stay. If the source is on, new records may arrive.'), label: L('Veriyi sil', 'Delete data'), notify: ctx.notify, action: async () => {
      await api('/v1/sources/trakt/data', { method: 'DELETE' });
      ctx.notify(L('kapi’deki Trakt verisi silindi.', 'Trakt data in kapi deleted.'));
      ctx.refreshOverview();
    } });
  }, 'danger-outline');
  const form = el('form', { class: 'settings-form', onSubmit: event => {
    event.preventDefault();
    submit(save, error, async () => { stopAuth(); await saveSettings(); await refreshAuth(true); });
  } }, enabled.node,
  field('trakt-id', 'Client ID', id, L('Kendi Trakt uygulamanın kimliği. Kayıtlı değer geri gösterilmez.', 'Your own Trakt app’s ID. The saved value isn’t shown again.')),
  field('trakt-secret', L('Client Secret (isteğe bağlı)', 'Client Secret (optional)'), secret, L('Yeni Trakt uygulamalarında gerekmez. Eski uygulamanda varsa girebilirsin. Boş bırakırsan kayıtlı değer korunur.', 'Not needed for new Trakt apps. You can enter it if your older app has one. Leave it empty to keep the saved value.')),
  more(L('Gelişmiş', 'Advanced'), field('trakt-poll', L('Yoklama aralığı (saniye)', 'Polling interval (seconds)'), poll, L('30–600 saniye. Geçmiş yalnız değiştiğinde sorgulanır.', '30–600 seconds. History is only queried when it changes.'))),
  error, actions(save, test.button, connect, disconnect), test.result, status, auth, actions(remove));
  await refreshAuth();
  const steps = more(L('Nereden alırım? (3 adım)', 'Where do I get it? (3 steps)'),
    el('ol', {},
      el('li', {}, L('Trakt’ta kendi uygulamanı oluştur: ', 'Create your own app on Trakt: '), extLink('https://trakt.tv/oauth/applications/new', L('Yeni uygulama sayfasını aç', 'Open the new app page'))),
      el('li', {}, L('Name alanına istediğin bir ad yaz. “Redirect URI” alanına şunu yaz: urn:ietf:wg:oauth:2.0:oob. Diğer kutuları boş bırakabilirsin.', 'Type any name in the Name field. In “Redirect URI” type: urn:ietf:wg:oauth:2.0:oob. You can leave the other boxes empty.')),
      el('li', {}, L('Kaydedince çıkan Client ID’yi buraya yapıştır (Client Secret gerekmez), sonra “Trakt’a bağlan” düğmesine bas.', 'After saving, paste the Client ID shown here (the Client Secret isn’t needed), then press “Connect to Trakt”.'))));
  steps.open = true;
  return { node: card('Trakt', el('div', { class: 'section-meta' }, el('span', { class: 'eyebrow' }, L('Dizi / film', 'Show / movie')), badge), el('p', {}, L('Dizi/film geçmişi, puanlar, izleme listesi ve anlık izleme. Bağlantı için kendi Trakt uygulamanı oluştur.', 'Show/movie history, ratings, watchlist and current watching. Create your own Trakt app to connect.')), steps, form),
    dispose: () => { disposed = true; stopAuth(); stopStatus(); clearTimeout(successTimer); closeDialog(); authDialog = null; } };
}
