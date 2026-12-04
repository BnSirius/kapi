import { L } from '../i18n.js';
import { date, stateLabel } from '../format.js';
import { connectionTest } from './connection-test.js';
import { el, card, button, actions, check, field, errorBox, submit, confirmAction, more, extLink } from './ui.js';
import { fieldReasonText } from './reasons.js';

const reasons = {
  lastfm_invalid_key: L('API anahtarı geçersiz. Yeni bir anahtar kaydet.', 'The API key is invalid. Save a new key.'),
  lastfm_key_missing: L('Bağlantı için API anahtarını kaydet.', 'To connect, save the API key.'),
  lastfm_user_not_found: L('Last.fm kullanıcısı bulunamadı. Kullanıcı adını kontrol et.', 'Last.fm user not found. Check the username.'),
  lastfm_rate_limited: L('Last.fm istek sınırına ulaşıldı. Sonraki yoklamada yeniden denenecek.', 'Last.fm rate limit reached. It will be retried on the next poll.'),
  lastfm_unavailable: L('Last.fm’e şu anda ulaşılamıyor. Yeniden denenecek.', 'Can’t reach Last.fm right now. It will be retried.'),
  lastfm_invalid_response: L('Last.fm yanıtı işlenemedi. Yeniden denenecek.', 'The Last.fm response couldn’t be processed. It will be retried.'),
  lastfm_http_error: L('Last.fm isteği kabul etmedi.', 'Last.fm didn’t accept the request.'),
  lastfm_api_error: L('Last.fm isteği tamamlayamadı. 1 Aralık 2026’dan beri API anahtarının sahibi hesabın Last.fm Pro olması gerekiyor; Pro değilsen ücretsiz alternatif olarak ListenBrainz’i dene.', 'Last.fm couldn’t complete the request. Since 1 December 2026 the account that owns the API key must have Last.fm Pro; without Pro, try ListenBrainz as a free alternative.'),
  lastfm_backfill_pending: L('Geçmiş aktarımı sürüyor. İlerleme kaydedildi.', 'History import in progress. Progress is saved.'),
  lastfm_no_scrobbles: L('Bağlantı var ama scrobble geçmişi görünmüyor; Last.fm’de scrobble’ın açık olduğundan emin ol.', 'Connected, but no scrobble history is visible; make sure scrobbling is on in Last.fm.'),
};

export async function lastfmCard(ctx) {
  const response = await ctx.api('/v1/sources/lastfm');
  let settings = response.settings;
  const enabled = check('lf-enabled', L('Last.fm’den veri al', 'Collect data from Last.fm'), settings.enabled, L('Dinleme geçmişini ve anlık şarkıyı alır. Hesabına yazma yetkisi istemez.', 'Fetches your listening history and current track. Doesn’t ask for write access to your account.'));
  const username = el('input', { type: 'text', value: settings.username, minlength: 2, maxlength: 15, pattern: '[A-Za-z0-9_-]{2,15}', autocomplete: 'off' });
  const key = el('input', { type: 'password', autocomplete: 'new-password', minlength: 32, maxlength: 32, pattern: '[A-Fa-f0-9]{32}', placeholder: settings.api_key_set ? L('kayıtlı', 'saved') : L('API anahtarı', 'API key') });
  const poll = el('input', { type: 'number', min: 15, max: 300, step: 1, required: true, value: settings.poll_seconds });
  const badge = el('span', { class: 'badge' }, stateLabel(response.status.state));
  const reason = el('p', { class: 'hint', role: 'status' });
  const updateStatus = status => {
    badge.textContent = stateLabel(status.state);
    reason.textContent = status.reason ? (reasons[status.reason] ?? L('Kaynak durumu kontrol ediliyor.', 'Checking the source status.')) : '';
  };
  updateStatus(response.status);
  const error = errorBox();
  const saved = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const save = el('button', { type: 'submit', class: 'primary' }, L('Ayarları kaydet', 'Save settings'));
  const test = connectionTest(ctx, 'lastfm', () => {
    const body = {};
    if (username.value) body.username = username.value;
    if (key.value) body.api_key = key.value;
    return body;
  }, result => result.ok && result.has_history
    ? L(`Çalışıyor · son scrobble: ${date(result.latest_at)}`, `Working · last scrobble: ${date(result.latest_at)}`)
    : (reasons[result.reason] ?? L('Bağlantı kontrol edilemedi.', 'Couldn’t check the connection.')));
  const form = el('form', { class: 'settings-form', onSubmit: event => {
    event.preventDefault();
    submit(save, error, async () => {
      const body = { enabled: enabled.input.checked, username: username.value, poll_seconds: Number(poll.value) };
      if (key.value) body.api_key = key.value;
      let current;
      try {
        current = await ctx.api('/v1/sources/lastfm', { method: 'PUT', body });
      } catch (failure) {
        const known = failure?.status === 400 ? fieldReasonText(failure.reason) : null;
        if (known) throw new Error(known);
        throw failure;
      } finally {
        key.value = '';
        delete body.api_key;
      }
      settings = current.settings;
      enabled.input.checked = settings.enabled;
      username.value = settings.username;
      poll.value = settings.poll_seconds;
      key.placeholder = settings.api_key_set ? L('kayıtlı', 'saved') : L('API anahtarı', 'API key');
      updateStatus(current.status);
      saved.textContent = L('Ayarlar kaydedildi.', 'Settings saved.');
      ctx.refreshOverview();
    });
  } }, enabled.node, field('lf-user', L('Last.fm kullanıcı adı', 'Last.fm username'), username, L('2–15 karakter: harf, rakam, alt çizgi veya tire.', '2–15 characters: letters, digits, underscore or hyphen.')), field('lf-key', L('API anahtarı', 'API key'), key, L('32 onaltılık karakter; anahtar Last.fm Pro hesabına ait olmalı. Kayıtlı anahtar geri gösterilmez; boş bırakırsan korunur.', '32 hexadecimal characters; the key must belong to a Last.fm Pro account. The saved key isn’t shown again; leave it empty to keep it.')),
  more(L('Nereden alırım?', 'Where do I get it?'), el('p', {}, L('Last.fm hesabınla giriş yapıp API hesabı sayfasında bir uygulama kaydı oluştur (ad ve açıklama herhangi bir şey olabilir). Sayfada 32 karakterlik “API Key” görünür; onu buraya yapıştır. “Shared secret” gerekmez.', 'Sign in to Last.fm and create an app on the API account page (any name and description will do). The page shows a 32-character “API Key”; paste it here. The “Shared secret” isn’t needed.')), extLink('https://www.last.fm/api/account/create', L('Last.fm API hesabı sayfasını aç', 'Open the Last.fm API account page'))),
  more(L('Gelişmiş', 'Advanced'), field('lf-poll', L('Yoklama aralığı (saniye)', 'Polling interval (seconds)'), poll, L('15–300 saniye. Varsayılan: 30 saniye.', '15–300 seconds. Default: 30 seconds.'))), error, actions(save, test.button), test.result, saved);
  let closeDialog = () => {};
  const remove = button(L('kapi’deki Last.fm verisini sil', 'Delete Last.fm data in kapi'), () => {
    closeDialog = confirmAction({ title: L('Last.fm verisi silinsin mi?', 'Delete Last.fm data?'), description: L('kapi’deki dinlemeler ve toplama ilerlemesi silinir. API anahtarı ve Last.fm hesabındaki veriler korunur. Kaynak açıksa yeni kayıtlar gelmeye devam eder.', 'Listens and collection progress in kapi are deleted. The API key and the data in your Last.fm account are kept. If the source is on, new records keep coming in.'), label: L('Veriyi sil', 'Delete data'), notify: ctx.notify, action: async () => {
      const result = await ctx.api('/v1/sources/lastfm/data', { method: 'DELETE' });
      ctx.notify(L(`${result.deleted} kayıt silindi.`, `${result.deleted} records deleted.`));
      ctx.refreshOverview();
    } });
  }, 'danger-outline');
  return {
    node: card('Last.fm', el('div', { class: 'section-meta' }, el('span', { class: 'eyebrow' }, L('Müzik', 'Music')), badge), el('p', {}, L('Şarkı, sanatçı, albüm ve scrobble zamanı saklanır. Last.fm süre vermediği için dinleme süresi hesaplanmaz. Başka bir müzik kaynağı açıksa Last.fm’i açarken geçiş yapılır; aynı anda yalnız biri açık olabilir.', 'Track, artist, album and scrobble time are stored. Listening time isn’t calculated because Last.fm doesn’t provide durations. If another music source is on, turning Last.fm on switches over; only one can be on at a time.')), el('p', { class: 'hint' }, L('1 Aralık 2026’dan beri Last.fm API’si veri çekmek için Last.fm Pro üyeliği istiyor: anahtarın sahibi olan hesap Pro değilse dinleme geçmişi ve anlık şarkı alınamaz. Scrobble göndermek ücretsiz hesapta da çalışır ama kapi buradan veri okuduğu için Pro gerekir. Pro’n yoksa ücretsiz alternatif olarak ListenBrainz kartını kullanabilirsin.', 'Since 1 December 2026 the Last.fm API requires a Last.fm Pro subscription to fetch data: if the account that owns the key isn’t Pro, listening history and the current track can’t be fetched. Sending scrobbles still works on a free account, but kapi reads data here, so Pro is required. Without Pro you can use the ListenBrainz card as a free alternative.')), reason, form, actions(remove)),
    dispose: () => { key.value = ''; closeDialog(); },
  };
}
