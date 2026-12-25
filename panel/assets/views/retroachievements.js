import { L } from '../i18n.js';
import { date, stateLabel } from '../format.js';
import { el, card, button, actions, check, field, errorBox, submit, confirmAction, more, extLink } from './ui.js';
import { fieldReasonText, knownReason } from './reasons.js';

const requestErrors = {
  400: L('RetroAchievements ayarları geçersiz. Kullanıcı adını, API anahtarını ve yoklama aralığını kontrol et.', 'Invalid RetroAchievements settings. Check your username, API key and polling interval.'),
  401: L('Oturum sona erdi. Yeniden giriş yap.', 'Your session has ended. Sign in again.'),
  403: L('İşlem doğrulanamadı. Sayfayı yenileyip yeniden dene.', 'The action couldn’t be verified. Refresh the page and try again.'),
  429: L('Çok fazla deneme. Biraz bekleyip yeniden dene.', 'Too many attempts. Wait a moment and try again.'),
  503: L('kapi kilitli. Yeniden giriş yap.', 'kapi is locked. Sign in again.'),
};
const requestError = error => new Error(
  knownReason(error?.message)
  ?? (error?.status === 400 ? fieldReasonText(error.reason) : null)
  ?? requestErrors[error?.status]
  ?? L('RetroAchievements işlemi tamamlanamadı. Bağlantını kontrol edip yeniden dene.', 'The RetroAchievements action couldn’t be completed. Check your connection and try again.')
);

export async function retroachievementsCard(ctx) {
  let response;
  try { response = await ctx.api('/v1/sources/retroachievements'); }
  catch (error) { throw requestError(error); }
  if (!response?.settings || typeof response.settings !== 'object' || Array.isArray(response.settings)) {
    throw new Error(L('RetroAchievements ayarları okunamadı.', 'RetroAchievements settings couldn’t be read.'));
  }
  let disposed = false;
  let closeDialog = () => {};
  const alive = () => !disposed && !ctx.signal?.aborted;
  const pendingBodies = new Set();
  const settings = { ...response.settings };
  const enabled = check('ra-enabled', L('RetroAchievements’tan veri al', 'Collect data from RetroAchievements'), Boolean(settings.enabled), L('Son oynanan retro oyunları ve tarihli başarımları salt okunur alır. Hesabına yazmaz.', 'Reads recently played retro games and dated achievements read-only. Never writes to your account.'));
  const username = el('input', { type: 'text', autocomplete: 'off', spellcheck: 'false', maxlength: 64, pattern: '[A-Za-z0-9_]{1,64}' });
  const key = el('input', { type: 'password', autocomplete: 'new-password', maxlength: 128, spellcheck: 'false' });
  const poll = el('input', { type: 'number', min: 60, max: 86400, step: 1, required: true, inputmode: 'numeric', value: settings.poll_seconds ?? 300 });
  const badge = el('span', { class: 'badge' });
  const reason = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  function update(current) {
    const fresh = current?.settings;
    if (!fresh || typeof fresh !== 'object' || Array.isArray(fresh)) {
      throw new Error(L('RetroAchievements ayarları okunamadı.', 'RetroAchievements settings couldn’t be read.'));
    }
    Object.assign(settings, fresh);
    enabled.input.checked = Boolean(settings.enabled);
    username.value = typeof settings.username === 'string' ? settings.username : '';
    poll.value = settings.poll_seconds ?? 300;
    key.placeholder = settings.api_key_set ? L('Kayıtlı', 'Saved') : L('Web API anahtarı', 'Web API key');
    badge.textContent = stateLabel(current.status?.state);
    reason.textContent = current.status?.reason ? (knownReason(current.status.reason) ?? L('RetroAchievements durumu kontrol edilemedi. Daha sonra yeniden dene.', 'Couldn’t check the RetroAchievements status. Try again later.')) : '';
  }
  update(response);
  function wipe(body) {
    key.value = '';
    key.removeAttribute('value');
    if (body) delete body.api_key;
  }
  function candidate() {
    const body = {};
    if (username.value.trim()) body.username = username.value.trim();
    if (key.value.trim()) body.api_key = key.value.trim();
    return body;
  }
  async function request(path, options = {}) {
    if (!alive()) throw new DOMException(L('İstek iptal edildi', 'Request cancelled'), 'AbortError');
    const body = options.body;
    if (body) pendingBodies.add(body);
    try {
      const current = await ctx.api(path, options);
      if (!alive()) throw new DOMException(L('İstek iptal edildi', 'Request cancelled'), 'AbortError');
      return current;
    } catch (error) {
      if (!alive() || error?.name === 'AbortError') throw new DOMException(L('İstek iptal edildi', 'Request cancelled'), 'AbortError');
      throw requestError(error);
    } finally {
      if (body) { wipe(body); pendingBodies.delete(body); }
    }
  }
  const error = errorBox();
  const saved = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const save = el('button', { type: 'submit', class: 'primary' }, L('Ayarları kaydet', 'Save settings'));
  const testResult = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const test = button(L('Bağlantıyı dene', 'Test connection'), () => submit(test, testResult, async () => {
    testResult.hidden = false;
    testResult.textContent = L('Bağlantı deneniyor…', 'Testing connection…');
    const result = await request('/v1/sources/retroachievements/test', { method: 'POST', body: candidate() });
    if (result?.ok === true) {
      testResult.textContent = result.has_history && result.latest_at
        ? L(`RetroAchievements bağlantısı çalışıyor · son oyun: ${date(result.latest_at)}. Ayarlar kaydedilmedi.`, `The RetroAchievements connection works · last played: ${date(result.latest_at)}. Settings weren’t saved.`)
        : L('RetroAchievements bağlantısı çalışıyor · henüz yakın oyun geçmişi yok. Ayarlar kaydedilmedi.', 'The RetroAchievements connection works · no recent game history yet. Settings weren’t saved.');
      return;
    }
    testResult.textContent = knownReason(result?.reason) ?? L('RetroAchievements bağlantısı kontrol edilemedi. Daha sonra yeniden dene.', 'Couldn’t check the RetroAchievements connection. Try again later.');
  }));
  const form = el('form', { class: 'settings-form', onSubmit: event => {
    event.preventDefault();
    submit(save, error, async () => {
      saved.textContent = '';
      const body = { enabled: enabled.input.checked, username: username.value.trim(), poll_seconds: Number(poll.value) };
      if (key.value.trim()) body.api_key = key.value.trim();
      const current = await request('/v1/sources/retroachievements', { method: 'PUT', body });
      update(current);
      saved.textContent = L('Ayarlar kaydedildi.', 'Settings saved.');
      ctx.refreshOverview();
    });
  } }, enabled.node,
  field('ra-user', L('Kullanıcı adı', 'Username'), username, L('RetroAchievements kullanıcı adın (harf, rakam ve alt çizgi).', 'Your RetroAchievements username (letters, digits and underscore).')),
  field('ra-key', L('Web API anahtarı', 'Web API key'), key, L('Kayıtlı anahtar geri gösterilmez; değiştirmeyeceksen boş bırak.', 'The saved key isn’t shown again; leave it empty if you’re not changing it.')),
  more(L('Nereden alırım?', 'Where do I get it?'),
    el('p', {}, L('RetroAchievements hesabınla giriş yapıp Ayarlar → Keys bölümünden Web API anahtarını kopyala ve buraya yapıştır. Anahtar yalnız okumak için kullanılır.', 'Sign in to RetroAchievements, copy your Web API key from Settings → Keys and paste it here. The key is only used for reading.')),
    extLink('https://retroachievements.org/settings', L('RetroAchievements ayar sayfasını aç', 'Open the RetroAchievements settings page'))),
  more(L('Gelişmiş', 'Advanced'),
    field('ra-poll', L('Yoklama aralığı (saniye)', 'Polling interval (seconds)'), poll, L('60–86400 saniye. Varsayılan: 300 saniye.', '60–86400 seconds. Default: 300 seconds.'))),
  error, actions(save, test), testResult, saved);
  const remove = button(L('kapi’deki RetroAchievements verisini sil', 'Delete RetroAchievements data in kapi'), () => {
    if (!alive()) return;
    wipe();
    closeDialog();
    closeDialog = confirmAction({
      title: L('RetroAchievements verisi silinsin mi?', 'Delete RetroAchievements data?'),
      description: L('kapi’deki RetroAchievements oyun kayıtları, başarımlar ve toplama ilerlemesi silinir. Kullanıcı adı, API anahtarı ve RetroAchievements hesabındaki veriler korunur.', 'RetroAchievements game records, achievements and collection progress in kapi are deleted. Your username, API key and the data in your RetroAchievements account are kept.'),
      label: L('Veriyi sil', 'Delete data'),
      notify: ctx.notify,
      action: async () => {
        const result = await request('/v1/sources/retroachievements/data', { method: 'DELETE' });
        ctx.notify(L(`${Number.isFinite(result?.deleted) ? result.deleted : 'İlgili'} kayıt silindi.`, `${Number.isFinite(result?.deleted) ? result.deleted : 'The related'} records deleted.`));
        ctx.refreshOverview();
      },
    });
  }, 'danger-outline');
  const dispose = () => {
    if (disposed) return;
    disposed = true;
    wipe();
    for (const body of pendingBodies) wipe(body);
    pendingBodies.clear();
    closeDialog();
    ctx.signal?.removeEventListener('abort', dispose);
  };
  ctx.signal?.addEventListener('abort', dispose, { once: true });
  if (ctx.signal?.aborted) dispose();
  return {
    node: card('RetroAchievements', el('div', { class: 'section-meta' }, el('span', { class: 'eyebrow' }, L('Oyun · bulut', 'Game · cloud')), badge),
      el('p', {}, L('Son oynanan retro oyunları ve kazandığın başarımları (puan ve hardcore bilgisiyle) RetroAchievements Web API’sinden salt okunur alır.', 'Reads recently played retro games and earned achievements (including points and hardcore status) read-only from the RetroAchievements Web API.')),
      el('p', { class: 'hint' }, L('Bulut kaynağıdır; hem masaüstü hem sunucu rolünde çalışır. Bağlantı testi ayarları kaydetmeden erişimi kontrol eder; girilen anahtar testten veya kayıttan sonra temizlenir.', 'This is a cloud source and works in both desktop and server roles. The connection test checks access without saving settings; the entered key is cleared after testing or saving.')),
      reason, form, actions(remove)),
    dispose,
  };
}
