import { L } from '../i18n.js';
import { stateLabel } from '../format.js';
import { el, card, button, actions, check, field, errorBox, confirmAction, more, extLink } from './ui.js';
import { fieldReasonText } from './reasons.js';

const reasons = {
  __proto__: null,
  hardcover_auth_required: L('Bağlantı için Hardcover token’ını girip kaydet.', 'To connect, enter your Hardcover token and save.'),
  hardcover_invalid_token: L('Hardcover token geçersiz. Yeni bir token kaydet.', 'The Hardcover token is invalid. Save a new token.'),
  hardcover_forbidden: L('Hardcover bu hesaba erişime izin vermedi. Token yetkisini kontrol et.', 'Hardcover didn’t allow access to this account. Check the token permissions.'),
  hardcover_graphql_error: L('Hardcover sorguyu tamamlayamadı. Yeniden dene.', 'Hardcover couldn’t complete the query. Try again.'),
  hardcover_http_error: L('Hardcover isteği kabul etmedi. Yeniden dene.', 'Hardcover didn’t accept the request. Try again.'),
  hardcover_rate_limited: L('Hardcover istek sınırına ulaşıldı. Kaynak otomatik olarak bekleyecek.', 'Hardcover rate limit reached. The source will wait automatically.'),
  hardcover_invalid_response: L('Hardcover yanıtı işlenemedi. Yeniden dene.', 'The Hardcover response couldn’t be processed. Try again.'),
  hardcover_unavailable: L('Hardcover’a şu anda ulaşılamıyor. Yeniden dene.', 'Can’t reach Hardcover right now. Try again.'),
  hardcover_sync_pending: L('Kütüphane aktarımı sürüyor. İlerleme kaydedildi; sonraki turda devam edecek.', 'Library import in progress. Progress is saved; it continues in the next round.'),
  hardcover_sync_limit: L('Kütüphane veya tekrar okuma sınırına ulaşıldı. Aktarım tamamlanmadı.', 'Library or re-read limit reached. The import didn’t finish.'),
};

export async function hardcoverCard(ctx) {
  const response = await ctx.api('/v1/sources/hardcover');
  let disposed = false, busy = false;
  const alive = () => !disposed && !ctx.signal?.aborted;
  const bodies = new Set();
  let closeDialog = () => {};
  const enabled = check('hc-enabled', L('Hardcover’dan veri al', 'Collect data from Hardcover'), response.settings.enabled);
  const token = el('input', { type: 'password', autocomplete: 'new-password', maxlength: 4103, spellcheck: 'false' });
  const poll = el('input', { type: 'number', min: 60, max: 3600, step: 1, required: true });
  const badge = el('span', { class: 'badge' });
  const reason = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const status = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const error = errorBox();
  const result = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const wipe = () => { token.value = ''; token.removeAttribute('value'); };
  function update(current) {
    enabled.input.checked = current.settings.enabled;
    poll.value = current.settings.poll_seconds;
    token.placeholder = current.settings.token_set ? L('Kayıtlı', 'Saved') : L('Hardcover token', 'Hardcover token');
    badge.textContent = stateLabel(current.status.state);
    reason.textContent = current.status.reason ? (reasons[current.status.reason] ?? L('Kaynak durumu kontrol edilemedi.', 'Couldn’t check the source status.')) : '';
  }
  update(response);
  function describeError(failure) {
    if (failure.status === 429) return L('Çok fazla deneme. Birkaç saniye bekleyip yeniden dene.', 'Too many attempts. Wait a few seconds and try again.');
    if (failure.status === 401) return L('Oturum sona erdi. Yeniden giriş yap.', 'Your session has ended. Sign in again.');
    if (failure.status === 403) return L('İşlem doğrulanamadı. Sayfayı yenileyip yeniden dene.', 'The action couldn’t be verified. Refresh the page and try again.');
    if (failure.status === 503) return L('kapi kilitli. Yeniden giriş yap.', 'kapi is locked. Sign in again.');
    if (failure.status === 400 && fieldReasonText(failure.reason)) return fieldReasonText(failure.reason);
    return reasons[failure.message] ?? L('İşlem tamamlanamadı. Yeniden dene.', 'The action couldn’t be completed. Try again.');
  }
  async function request(method, path, body) {
    if (body) bodies.add(body);
    try { return await ctx.api(path, { method, body }); }
    finally { if (body) { delete body.token; bodies.delete(body); } wipe(); }
  }
  async function run(action, propagate = false) {
    if (!alive() || busy) return;
    busy = true;
    for (const control of controls) control.disabled = true;
    error.hidden = true;
    status.textContent = L('İşlem sürüyor…', 'Working…');
    try { await action(); }
    catch (failure) {
      if (!alive() || failure.name === 'AbortError') return;
      result.textContent = '';
      const message = describeError(failure);
      if (propagate) throw new Error(message);
      error.textContent = message;
      error.hidden = false;
    } finally {
      busy = false;
      if (alive()) {
        for (const control of controls) control.disabled = false;
        status.textContent = '';
      }
    }
  }
  const save = el('button', { type: 'submit', class: 'primary' }, L('Ayarları kaydet', 'Save settings'));
  const test = button(L('Bağlantıyı dene', 'Test connection'), () => run(async () => {
    const body = {};
    if (token.value.trim()) body.token = token.value.trim();
    result.textContent = L('Bağlantı deneniyor…', 'Testing connection…');
    const current = await request('POST', '/v1/sources/hardcover/test', body);
    if (!alive()) return;
    result.textContent = current.ok ? L('Hardcover bağlantısı çalışıyor.', 'The Hardcover connection works.') : (reasons[current.reason] ?? L('Bağlantı kontrol edilemedi.', 'Couldn’t check the connection.'));
  }));
  const remove = button(L('kapi’deki Hardcover verisini sil', 'Delete Hardcover data in kapi'), () => {
    if (!alive() || busy) return;
    closeDialog();
    closeDialog = confirmAction({ title: L('Hardcover verisi silinsin mi?', 'Delete Hardcover data?'), description: L('kapi’deki kitaplar, tekrar okumalar ve toplama ilerlemesi silinir. Token ve Hardcover hesabındaki veriler korunur. Kaynak açıksa kütüphane yeniden alınır.', 'Books, re-reads and collection progress in kapi are deleted. The token and the data in your Hardcover account are kept. If the source is on, the library is fetched again.'), label: L('Veriyi sil', 'Delete data'), notify: ctx.notify, action: () => run(async () => {
      await request('DELETE', '/v1/sources/hardcover/data');
      if (!alive()) return;
      ctx.notify(L('kapi’deki Hardcover verisi silindi.', 'Hardcover data in kapi deleted.'));
      ctx.refreshOverview();
    }, true) });
  }, 'danger-outline');
  const controls = [save, test, remove, enabled.input, token, poll];
  const form = el('form', { class: 'settings-form', onSubmit: event => {
    event.preventDefault();
    return run(async () => {
      result.textContent = '';
      const body = { enabled: enabled.input.checked, poll_seconds: Number(poll.value) };
      if (token.value.trim()) body.token = token.value.trim();
      const current = await request('PUT', '/v1/sources/hardcover', body);
      if (!alive()) return;
      update(current);
      result.textContent = L('Ayarlar kaydedildi.', 'Settings saved.');
      ctx.refreshOverview();
    });
  } }, enabled.node, field('hc-token', L('Hardcover token', 'Hardcover token'), token, L('Token geri gösterilmez; boş bırakırsan kayıtlı değer korunur. Bağlantı testi yazdığın token’ı kaydetmez; alan boşsa kayıtlı token’ı dener.', 'The token isn’t shown again; leave it empty to keep the saved value. The connection test doesn’t save the token you type; if the field is empty it tries the saved token.')), more(L('Nereden alırım?', 'Where do I get it?'), el('p', {}, L('Hardcover hesabınla giriş yapıp API sayfasından kişisel erişim token’ını kopyala ve buraya yapıştır. Token yalnız okumak için kullanılır.', 'Sign in to Hardcover, copy your personal access token from the API page and paste it here. It is only used for reading.')), extLink('https://hardcover.app/account/api', L('Hardcover API sayfasını aç', 'Open the Hardcover API page'))), more(L('Gelişmiş', 'Advanced'), field('hc-poll', L('Yoklama aralığı (saniye)', 'Polling interval (seconds)'), poll, L('60–3600 saniye. Varsayılan: 60 saniye.', '60–3600 seconds. Default: 60 seconds.'))), error, actions(save, test), status, result);
  function dispose() {
    disposed = true;
    wipe();
    for (const body of bodies) delete body.token;
    bodies.clear();
    closeDialog();
    ctx.signal?.removeEventListener('abort', dispose);
  }
  if (!alive()) { dispose(); for (const control of controls) control.disabled = true; }
  else ctx.signal?.addEventListener('abort', dispose, { once: true });
  return {
    node: card('Hardcover', el('div', { class: 'section-meta' }, el('span', { class: 'eyebrow' }, L('Kitap', 'Book')), badge), el('p', {}, L('Kitaplar, durumlar, puanlar ve tekrar okumalar alınır. İlk aktarım tüm kütüphaneyi sınırlı turlarla tarar; büyük kütüphaneler birkaç tur sürebilir. Okuma süresi hesaplanmaz; bitirme tarihi gün kesinliğindedir.', 'Books, statuses, ratings and re-reads are imported. The first import scans the whole library in limited rounds; large libraries can take several rounds. Reading time isn’t calculated; finish dates are accurate to the day.')), reason, form, actions(remove)),
    dispose,
  };
}
