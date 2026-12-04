import { L } from '../i18n.js';
import { stateLabel } from '../format.js';
import { el, card, button, actions, check, field, errorBox, submit, confirmAction, more, extLink } from './ui.js';
import { fieldReasonText } from './reasons.js';

const reasons = {
  steam_credentials_missing: L('Bağlantı için API anahtarı ve SteamID64 gir.', 'To connect, enter the API key and SteamID64.'),
  steam_access_denied: L('Steam erişimi reddetti. API anahtarını ve profil / oyun ayrıntıları görünürlüğünü kontrol et.', 'Steam denied access. Check the API key and the visibility of your profile / game details.'),
  steam_profile_private: L('Steam profili gizli. Profilini herkese açık yap.', 'The Steam profile is private. Make your profile public.'),
  steam_profile_missing: L('Steam profili bulunamadı. SteamID64 değerini kontrol et.', 'Steam profile not found. Check the SteamID64.'),
  steam_library_unavailable: L('Oyun kütüphanesi okunamıyor. Steam’de oyun ayrıntılarını ve oynama süresini herkese açık yap.', 'The game library can’t be read. Make game details and play time public on Steam.'),
  steam_library_limit: L('Steam kütüphanesi desteklenen 10.000 oyun sınırını aşıyor.', 'The Steam library exceeds the supported 10,000-game limit.'),
  steam_rate_limited: L('Steam istek sınırına ulaşıldı. Otomatik olarak beklenecek.', 'Steam rate limit reached. It will wait automatically.'),
  steam_backoff: L('Steam bağlantısı için bekleme süresi sürüyor. Daha sonra yeniden dene.', 'A cooldown for the Steam connection is in effect. Try again later.'),
  steam_unavailable: L('Steam’e şu anda ulaşılamıyor. Daha sonra yeniden dene.', 'Can’t reach Steam right now. Try again later.'),
  steam_invalid_response: L('Steam yanıtı işlenemedi. Daha sonra yeniden dene.', 'The Steam response couldn’t be processed. Try again later.'),
  steam_http_error: L('Steam isteği kabul etmedi. Daha sonra yeniden dene.', 'Steam didn’t accept the request. Try again later.'),
  steam_achievements_unavailable: L('Bazı oyunların başarımları okunamıyor. Sonraki yoklamalarda yeniden denenecek.', 'Achievements for some games can’t be read. They’ll be retried on later polls.'),
  steam_achievement_import_pending: L('Başarım geçmişi aktarılıyor. Büyük kütüphanelerde birkaç yoklama sürebilir.', 'Importing achievement history. Large libraries may take a few polls.'),
  steam_error: L('Steam verisi alınamadı. Daha sonra yeniden dene.', 'Couldn’t fetch Steam data. Try again later.'),
};
const requestErrors = {
  400: L('Steam ayarları geçersiz. API anahtarını, SteamID64 değerini ve yoklama aralığını kontrol et.', 'Invalid Steam settings. Check the API key, SteamID64 and polling interval.'),
  401: L('Oturum sona erdi. Yeniden giriş yap.', 'Your session has ended. Sign in again.'),
  403: L('İşlem doğrulanamadı. Sayfayı yenileyip yeniden dene.', 'The action couldn’t be verified. Refresh the page and try again.'),
  429: L('Çok fazla deneme. Biraz bekleyip yeniden dene.', 'Too many attempts. Wait a moment and try again.'),
  503: L('kapi kilitli. Yeniden giriş yap.', 'kapi is locked. Sign in again.'),
};
const requestError = error => new Error(reasons[error.message] ?? (error.status === 400 ? fieldReasonText(error.reason) : null) ?? requestErrors[error.status] ?? L('Steam işlemi tamamlanamadı. Bağlantını kontrol edip yeniden dene.', 'The Steam action couldn’t be completed. Check your connection and try again.'));

export async function steamCard(ctx) {
  let response;
  try { response = await ctx.api('/v1/sources/steam'); }
  catch (error) { throw requestError(error); }
  let disposed = false;
  let closeDialog = () => {};
  const pendingBodies = new Set();
  const settings = response.settings;
  const enabled = check('steam-enabled', L('Steam’den veri al', 'Collect data from Steam'), settings.enabled, L('Oyun kütüphanesi, tahminî oynama süresi, anlık oyun ve tarihli başarımları alır. Hesabına yazmaz.', 'Fetches your game library, estimated play time, current game and dated achievements. Never writes to your account.'));
  const key = el('input', { type: 'password', autocomplete: 'new-password', minlength: 32, maxlength: 32, pattern: '[A-Fa-f0-9]{32}' });
  const steamid = el('input', { type: 'text', autocomplete: 'off', spellcheck: 'false', minlength: 17, maxlength: 17, pattern: '[0-9]{17}', inputmode: 'numeric' });
  const poll = el('input', { type: 'number', min: 60, max: 3600, step: 1, required: true, value: settings.poll_seconds });
  const badge = el('span', { class: 'badge' });
  const reason = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  function update(current) {
    enabled.input.checked = current.settings.enabled;
    poll.value = current.settings.poll_seconds;
    key.placeholder = current.settings.api_key_set ? L('Kayıtlı', 'Saved') : L('API anahtarı', 'API key');
    steamid.placeholder = current.settings.steamid64_set ? L('Kayıtlı', 'Saved') : 'SteamID64';
    badge.textContent = stateLabel(current.status.state);
    reason.textContent = current.status.reason ? (reasons[current.status.reason] ?? L('Steam durumu kontrol edilemedi. Daha sonra yeniden dene.', 'Couldn’t check the Steam status. Try again later.')) : '';
  }
  update(response);
  function wipe(body) {
    key.value = ''; steamid.value = '';
    if (body) { delete body.api_key; delete body.steamid64; }
  }
  function candidate() {
    const body = {};
    if (key.value.trim()) body.api_key = key.value.trim();
    if (steamid.value.trim()) body.steamid64 = steamid.value.trim();
    return body;
  }
  async function request(path, options = {}) {
    if (disposed) throw new DOMException(L('İstek iptal edildi', 'Request cancelled'), 'AbortError');
    const body = options.body;
    if (body) pendingBodies.add(body);
    try {
      const current = await ctx.api(path, options);
      if (disposed) throw new DOMException(L('İstek iptal edildi', 'Request cancelled'), 'AbortError');
      return current;
    } catch (error) {
      if (disposed || error.name === 'AbortError') throw new DOMException(L('İstek iptal edildi', 'Request cancelled'), 'AbortError');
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
    const result = await request('/v1/sources/steam/test', { method: 'POST', body: candidate() });
    testResult.textContent = result.ok
      ? L(`Steam bağlantısı çalışıyor · ${Number.isSafeInteger(result.game_count) && result.game_count >= 0 ? result.game_count : 'Görünür'} oyun · ${result.now_playing ? 'Şimdi oyun oynanıyor' : 'Şimdi oynanan oyun yok'}. Ayarlar kaydedilmedi.`, `The Steam connection works · ${Number.isSafeInteger(result.game_count) && result.game_count >= 0 ? result.game_count : 'Visible'} games · ${result.now_playing ? 'a game is being played now' : 'no game being played now'}. Settings weren’t saved.`)
      : (reasons[result.reason] ?? L('Steam bağlantısı kontrol edilemedi. Daha sonra yeniden dene.', 'Couldn’t check the Steam connection. Try again later.'));
  }));
  const form = el('form', { class: 'settings-form', onSubmit: event => {
    event.preventDefault();
    submit(save, error, async () => {
      saved.textContent = '';
      const body = { enabled: enabled.input.checked, poll_seconds: Number(poll.value), ...candidate() };
      const current = await request('/v1/sources/steam', { method: 'PUT', body });
      update(current);
      saved.textContent = L('Ayarlar kaydedildi.', 'Settings saved.');
      ctx.refreshOverview();
    });
  } }, enabled.node,
  field('steam-key', L('API anahtarı', 'API key'), key, L('32 onaltılık karakter. Kayıtlı anahtar geri gösterilmez; değiştirmeyeceksen boş bırak.', '32 hexadecimal characters. The saved key isn’t shown again; leave it empty if you’re not changing it.')),
  field('steam-id', 'SteamID64', steamid, L('17 basamaklı hesap kimliği. Kayıtlı kimlik geri gösterilmez; değiştirmeyeceksen boş bırak.', '17-digit account ID. The saved ID isn’t shown again; leave it empty if you’re not changing it.')),
  more(L('Nereden alırım?', 'Where do I get it?'),
    el('p', {}, L('API anahtarı: Steam hesabınla giriş yapıp anahtar sayfasında istediğin bir alan adı yazarak anahtar oluştur; 32 karakterlik kodu buraya yapıştır.', 'API key: sign in to Steam, enter any domain name on the key page to create a key; paste the 32-character code here.')),
    extLink('https://steamcommunity.com/dev/apikey', L('Steam API anahtarı sayfasını aç', 'Open the Steam API key page')),
    el('p', {}, L('SteamID64: Steam profilinin adresi steamcommunity.com/profiles/ ile başlıyorsa sonundaki 17 haneli sayıdır. Profilin özel bir ad kullanıyorsa Steam’de Hesap ayrıntıları sayfasında “Steam Kimliği” olarak yazar. Profil ve oyun ayrıntıların herkese açık olmalı.', 'SteamID64: if your profile address starts with steamcommunity.com/profiles/, it is the 17-digit number at the end. If your profile uses a custom name, it is shown as “Steam ID” on the Account details page in Steam. Your profile and game details must be public.'))),
  more(L('Gelişmiş', 'Advanced'), field('steam-poll', L('Yoklama aralığı (saniye)', 'Polling interval (seconds)'), poll, L('60–3600 saniye. Varsayılan: 300 saniye.', '60–3600 seconds. Default: 300 seconds.'))),
  error, actions(save, test), testResult, saved);
  const remove = button(L('kapi’deki Steam verisini sil', 'Delete Steam data in kapi'), () => {
    if (disposed) return;
    closeDialog();
    closeDialog = confirmAction({ title: L('Steam verisi silinsin mi?', 'Delete Steam data?'), description: L('kapi’deki Steam süreleri, başarımlar ve toplama ilerlemesi silinir. API anahtarı, SteamID64 ve Steam hesabındaki veriler korunur. Kaynak açıksa yeni kayıtlar gelebilir; ilk kütüphane yeniden başlangıç değeri olur.', 'Steam play time, achievements and collection progress in kapi are deleted. The API key, SteamID64 and the data in your Steam account are kept. If the source is on, new records may arrive; the first library becomes the baseline again.'), label: L('Veriyi sil', 'Delete data'), notify: ctx.notify, action: async () => {
      const result = await request('/v1/sources/steam/data', { method: 'DELETE' });
      ctx.notify(L(`${Number.isFinite(result?.deleted) ? result.deleted : 'İlgili'} kayıt silindi.`, `${Number.isFinite(result?.deleted) ? result.deleted : 'The related'} records deleted.`));
      ctx.refreshOverview();
    } });
  }, 'danger-outline');
  return {
    node: card('Steam', el('div', { class: 'section-meta' }, el('span', { class: 'eyebrow' }, L('Oyun', 'Game')), badge),
      el('p', {}, L('İlk kütüphane geçmişi süre kaydına çevrilmez; toplam sayaç başlangıç değeri olur. Sonraki oynama süresi farkları tahminîdir; çevrimdışı veya Deck kullanımı geç gelebilir.', 'The initial library history isn’t turned into time records; the total counter becomes the baseline. Later play-time differences are estimates; offline or Deck play may arrive late.')),
      el('p', { class: 'hint' }, L('Anlık oyunun başlangıcı, kapi’nin oyunu ilk gördüğü andır; gerçek oturum başlangıcı değildir. Bağlantı testi ayarları kaydetmeden profil ve kütüphane erişimini kontrol eder. Girilen kimlik bilgileri testten veya kayıttan sonra temizlenir.', 'A current game’s start is when kapi first saw it, not the real session start. The connection test checks profile and library access without saving settings. Entered credentials are cleared after testing or saving.')),
      reason, form, actions(remove)),
    dispose: () => { disposed = true; wipe(); for (const body of pendingBodies) wipe(body); pendingBodies.clear(); closeDialog(); },
  };
}
