import { L } from '../i18n.js';
import { stateLabel } from '../format.js';
import { el, card, button, actions, check, field, errorBox, submit, confirmAction, more } from './ui.js';
import { fieldReasonText, knownReason } from './reasons.js';

const requestErrors = {
  400: L('Oyun scrobble ayarları geçersiz. Değerleri kontrol et.', 'Invalid game scrobble settings. Check the values.'),
  401: L('Oturum sona erdi. Yeniden giriş yap.', 'Your session has ended. Sign in again.'),
  403: L('İşlem doğrulanamadı. Sayfayı yenileyip yeniden dene.', 'The action couldn’t be verified. Refresh the page and try again.'),
  429: L('Çok fazla deneme. Biraz bekleyip yeniden dene.', 'Too many attempts. Wait a moment and try again.'),
  503: L('kapi kilitli. Yeniden giriş yap.', 'kapi is locked. Sign in again.'),
};
const requestError = error => new Error(
  (error?.status === 400 ? fieldReasonText(error.reason) : null)
  ?? requestErrors[error?.status]
  ?? L('Oyun scrobble işlemi tamamlanamadı. Ayarları kontrol edip yeniden dene.', 'The game scrobble action couldn’t be completed. Check the settings and try again.')
);

export async function gameScrobbleCard(ctx) {
  let response;
  try { response = await ctx.api('/v1/sources/game_scrobble'); }
  catch (error) { throw requestError(error); }
  if (!response?.settings || typeof response.settings !== 'object' || Array.isArray(response.settings)) {
    throw new Error(L('Oyun scrobble ayarları okunamadı.', 'Game scrobble settings couldn’t be read.'));
  }
  let disposed = false;
  let closeDialog = () => {};
  const alive = () => !disposed && !ctx.signal?.aborted;
  const settings = { ...response.settings };
  const enabled = check('gs-enabled', L('Oyun scrobble alıcısını aç', 'Enable game scrobble intake'), Boolean(settings.enabled), L('Harici başlatıcılar, eklentiler ve kapi game-wrap bu uçtan oyun oturumu ve anlık oyun gönderebilir.', 'External launchers, plugins and kapi game-wrap can send game sessions and playing-now updates to this endpoint.'));
  const ttl = el('input', { type: 'number', min: 60, max: 43200, step: 1, required: true, inputmode: 'numeric', value: settings.now_ttl_seconds ?? 7200 });
  const badge = el('span', { class: 'badge' });
  const reason = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const saved = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const error = errorBox();
  function update(current) {
    const fresh = current?.settings;
    if (!fresh || typeof fresh !== 'object' || Array.isArray(fresh)) {
      throw new Error(L('Oyun scrobble ayarları okunamadı.', 'Game scrobble settings couldn’t be read.'));
    }
    Object.assign(settings, fresh);
    enabled.input.checked = Boolean(settings.enabled);
    ttl.value = settings.now_ttl_seconds ?? 7200;
    badge.textContent = stateLabel(current.status?.state);
    reason.textContent = current.status?.reason ? (knownReason(current.status.reason) ?? L('Kaynak durumu kontrol edilemedi. Daha sonra yeniden dene.', 'Couldn’t check the source status. Try again later.')) : '';
  }
  update(response);
  async function request(path, options = {}) {
    if (!alive()) throw new DOMException(L('İstek iptal edildi', 'Request cancelled'), 'AbortError');
    try {
      const result = await ctx.api(path, options);
      if (!alive()) throw new DOMException(L('İstek iptal edildi', 'Request cancelled'), 'AbortError');
      return result;
    } catch (failure) {
      if (!alive() || failure?.name === 'AbortError') throw new DOMException(L('İstek iptal edildi', 'Request cancelled'), 'AbortError');
      throw requestError(failure);
    }
  }
  const save = el('button', { type: 'submit', class: 'primary' }, L('Ayarları kaydet', 'Save settings'));
  const form = el('form', { class: 'settings-form', onSubmit: event => {
    event.preventDefault();
    submit(save, error, async () => {
      saved.textContent = '';
      const body = { ...settings, enabled: enabled.input.checked, now_ttl_seconds: Number(ttl.value) };
      const current = await request('/v1/sources/game_scrobble', { method: 'PUT', body });
      update(current);
      saved.textContent = L('Ayarlar kaydedildi.', 'Settings saved.');
      ctx.refreshOverview();
    });
  } }, enabled.node,
  more(L('Nasıl kullanılır?', 'How do I use it?'),
    el('p', {}, L('Token’lar sayfasından yalnız game_scrobble.write kapsamlı ayrı bir token oluştur; başka bir kapsamla birleştirilemez ve admin bu uca yazamaz.', 'Create a separate token with only the game_scrobble.write scope on the Tokens page; it can’t be combined with another scope and admin tokens can’t write here.')),
    el('p', {}, L('Doğrulama: GET /v1/games/scrobble/validate · Gönderim: POST /v1/games/scrobble (Authorization: Bearer <token>). Oturumları otomatik sarmalamak için komut satırında kapi game-wrap kullanabilirsin.', 'Validate: GET /v1/games/scrobble/validate · Submit: POST /v1/games/scrobble (Authorization: Bearer <token>). You can use kapi game-wrap on the command line to wrap game launches automatically.'))),
  more(L('Gelişmiş', 'Advanced'),
    field('gs-ttl', L('Anlık oyun süre sınırı (saniye)', 'Playing-now timeout (seconds)'), ttl, L('60–43200 saniye. Varsayılan: 7200 saniye (2 saat). “stopped” gelmezse anlık oyun bu süre sonunda temizlenir.', '60–43200 seconds. Default: 7200 seconds (2 hours). If no “stopped” event arrives, playing-now clears after this time.'))),
  error, actions(save), saved);
  const remove = button(L('kapi’deki oyun scrobble verisini sil', 'Delete game scrobble data in kapi'), () => {
    if (!alive()) return;
    closeDialog();
    closeDialog = confirmAction({
      title: L('Oyun scrobble verisi silinsin mi?', 'Delete game scrobble data?'),
      description: L('kapi’de bu alıcı üzerinden kaydedilmiş tüm oyun oturumları ve anlık oyun durumu silinir. Ayarlar ve token’lar korunur.', 'All game sessions and the playing-now state recorded through this intake in kapi are deleted. Settings and tokens are kept.'),
      label: L('Veriyi sil', 'Delete data'),
      notify: ctx.notify,
      action: async () => {
        const result = await request('/v1/sources/game_scrobble/data', { method: 'DELETE' });
        ctx.notify(L(`${Number.isFinite(result?.deleted) ? result.deleted : 'İlgili'} kayıt silindi.`, `${Number.isFinite(result?.deleted) ? result.deleted : 'The related'} records deleted.`));
        ctx.refreshOverview();
      },
    });
  }, 'danger-outline');
  const dispose = () => {
    if (disposed) return;
    disposed = true;
    closeDialog();
    ctx.signal?.removeEventListener('abort', dispose);
  };
  ctx.signal?.addEventListener('abort', dispose, { once: true });
  if (ctx.signal?.aborted) dispose();
  return {
    node: card(L('Oyun scrobble', 'Game scrobble'), el('div', { class: 'section-meta' }, el('span', { class: 'eyebrow' }, L('Oyun · alıcı', 'Game · intake')), badge),
      el('p', {}, L('Harici oyun başlatıcıları, eklentiler veya kapi game-wrap üzerinden gönderilen oyun oturumlarını ve anlık oyun bilgisini kabul eder. Dışarıya istek göndermez.', 'Accepts game sessions and playing-now updates sent by external game launchers, plugins or kapi game-wrap. Never makes outbound requests.')),
      el('p', { class: 'hint' }, L('Steam veya diğer oyun kaynaklarıyla aynı anda açık kalabilir. İstemci başına yalnız game_scrobble.write kapsamlı token kullan.', 'Can stay enabled alongside Steam or any other game source. Use a token with only the game_scrobble.write scope per client.')),
      reason, form, actions(remove)),
    dispose,
  };
}
