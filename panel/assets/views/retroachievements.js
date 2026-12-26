import { L } from '../i18n.js';
import { date, stateLabel } from '../format.js';
import { el, card, actions, check, field, errorBox, submit, more, extLink } from './ui.js';
import { knownReason } from './reasons.js';
import { connectionTest } from './connection-test.js';
import { sourceRequestError, createSourceClient, deleteSourceDataButton } from './source-helpers.js';

const requestError = error => new Error(
  knownReason(error?.message) ?? sourceRequestError(error, {
    400: L('RetroAchievements ayarları geçersiz. Kullanıcı adını, API anahtarını ve yoklama aralığını kontrol et.', 'Invalid RetroAchievements settings. Check your username, API key and polling interval.'),
    fallback: L('RetroAchievements işlemi tamamlanamadı. Bağlantını kontrol edip yeniden dene.', 'The RetroAchievements action couldn’t be completed. Check your connection and try again.'),
  })
);

export async function retroachievementsCard(ctx) {
  let response;
  try { response = await ctx.api('/v1/sources/retroachievements'); }
  catch (error) { throw requestError(error); }
  if (!response?.settings || typeof response.settings !== 'object' || Array.isArray(response.settings)) {
    throw new Error(L('RetroAchievements ayarları okunamadı.', 'RetroAchievements settings couldn’t be read.'));
  }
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
  const client = createSourceClient(ctx, { onError: requestError, wipe });
  function candidate() {
    const body = {};
    if (username.value.trim()) body.username = username.value.trim();
    if (key.value.trim()) body.api_key = key.value.trim();
    return body;
  }
  const error = errorBox();
  const saved = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const save = el('button', { type: 'submit', class: 'primary' }, L('Ayarları kaydet', 'Save settings'));
  const test = connectionTest(ctx, 'retroachievements', candidate, result => {
    if (result?.ok === true) {
      return result.has_history && result.latest_at
        ? L(`RetroAchievements bağlantısı çalışıyor · son oyun: ${date(result.latest_at)}. Ayarlar kaydedilmedi.`, `The RetroAchievements connection works · last played: ${date(result.latest_at)}. Settings weren’t saved.`)
        : L('RetroAchievements bağlantısı çalışıyor · henüz yakın oyun geçmişi yok. Ayarlar kaydedilmedi.', 'The RetroAchievements connection works · no recent game history yet. Settings weren’t saved.');
    }
    return knownReason(result?.reason) ?? L('RetroAchievements bağlantısı kontrol edilemedi. Daha sonra yeniden dene.', 'Couldn’t check the RetroAchievements connection. Try again later.');
  }, { request: client.request });
  const form = el('form', { class: 'settings-form', onSubmit: event => {
    event.preventDefault();
    submit(save, error, async () => {
      saved.textContent = '';
      const body = { enabled: enabled.input.checked, username: username.value.trim(), poll_seconds: Number(poll.value) };
      if (key.value.trim()) body.api_key = key.value.trim();
      const current = await client.request('/v1/sources/retroachievements', { method: 'PUT', body });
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
  error, actions(save, test.button), test.result, saved);
  const remove = deleteSourceDataButton(client, {
    name: 'retroachievements',
    buttonLabel: L('kapi’deki RetroAchievements verisini sil', 'Delete RetroAchievements data in kapi'),
    title: L('RetroAchievements verisi silinsin mi?', 'Delete RetroAchievements data?'),
    description: L('kapi’deki RetroAchievements oyun kayıtları, başarımlar ve toplama ilerlemesi silinir. Kullanıcı adı, API anahtarı ve RetroAchievements hesabındaki veriler korunur.', 'RetroAchievements game records, achievements and collection progress in kapi are deleted. Your username, API key and the data in your RetroAchievements account are kept.'),
    beforeDelete: wipe,
  });
  return {
    node: card('RetroAchievements', el('div', { class: 'section-meta' }, el('span', { class: 'eyebrow' }, L('Oyun · bulut', 'Game · cloud')), badge),
      el('p', {}, L('Son oynanan retro oyunları ve kazandığın başarımları (puan ve hardcore bilgisiyle) RetroAchievements Web API’sinden salt okunur alır.', 'Reads recently played retro games and earned achievements (including points and hardcore status) read-only from the RetroAchievements Web API.')),
      el('p', { class: 'hint' }, L('Bulut kaynağıdır; hem masaüstü hem sunucu rolünde çalışır. Bağlantı testi ayarları kaydetmeden erişimi kontrol eder; girilen anahtar testten veya kayıttan sonra temizlenir.', 'This is a cloud source and works in both desktop and server roles. The connection test checks access without saving settings; the entered key is cleared after testing or saving.')),
      reason, form, actions(remove)),
    dispose: client.dispose,
  };
}
