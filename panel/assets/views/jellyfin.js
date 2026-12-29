import { L } from '../i18n.js';
import { stateLabel } from '../format.js';
import { connectionTest } from './connection-test.js';
import { sourceRequestError, createSourceClient, deleteSourceDataButton } from './source-helpers.js';
import { el, card, actions, check, field, errorBox, submit, more } from './ui.js';

const reasons = {
  __proto__: null,
  jellyfin_settings_required: L('Önce sunucu adresini ve kullanıcı kimliğini gir.', 'Enter the server address and user ID first.'),
  jellyfin_invalid_url: L('Sunucu adresi geçersiz. Genel adreslerde https:// kullan; http:// yalnız bu bilgisayar veya yerel ağ adresleri için kabul edilir.', 'The server address is invalid. Use https:// for public addresses; http:// is only allowed for loopback or private LAN hosts.'),
  jellyfin_unavailable: L('Jellyfin sunucusuna ulaşılamıyor. Adresi, portu ve ağ bağlantısını kontrol et.', 'Can’t reach the Jellyfin server. Check the address, port and network connection.'),
  jellyfin_not_found: L('Bu adreste Jellyfin veya kullanıcı bulunamadı. Adresi ve kullanıcı kimliğini kontrol et.', 'Jellyfin or the user wasn’t found at this address. Check the address and user ID.'),
  jellyfin_auth_required: L('Jellyfin kimlik doğrulaması istiyor. Geçerli bir API anahtarı gir.', 'Jellyfin requires authentication. Enter a valid API key.'),
  jellyfin_rate_limited: L('Jellyfin istek sınırına ulaşıldı. Otomatik olarak beklenecek.', 'Jellyfin rate limit reached. It will wait automatically.'),
  jellyfin_http_error: L('Jellyfin isteği kabul etmedi. Adresi ve API anahtarını kontrol et.', 'Jellyfin didn’t accept the request. Check the address and API key.'),
  jellyfin_invalid_response: L('Jellyfin yanıtı tanınmadı; hiçbir şey kaydedilmedi.', 'The Jellyfin response wasn’t recognised; nothing was saved.'),
  jellyfin_error: L('Jellyfin verisi alınamadı. Daha sonra yeniden dene.', 'Couldn’t fetch Jellyfin data. Try again later.'),
};

const requestError = error => new Error(reasons[error?.message] ?? sourceRequestError(error, {
  400: L('Jellyfin ayarlarını kontrol et. Genel adreslerde https:// zorunludur; kullanıcı kimliği 16–64 karakterlik hex/tire biçiminde olmalıdır.', 'Check the Jellyfin settings. https:// is required for public addresses; user ID must be 16–64 hex/hyphen characters.'),
  fallback: L('Jellyfin işlemi tamamlanamadı. Bağlantını kontrol edip yeniden dene.', 'The Jellyfin action couldn’t be completed. Check your connection and try again.'),
}));

function stripMeta(raw) {
  const copy = raw && typeof raw === 'object' && !Array.isArray(raw) ? { ...raw } : {};
  delete copy.api_key_set;
  delete copy.api_key;
  return copy;
}

export async function jellyfinCard(ctx) {
  let response;
  try { response = await ctx.api('/v1/sources/jellyfin'); }
  catch (error) { throw requestError(error); }
  const settings = response?.settings && typeof response.settings === 'object' && !Array.isArray(response.settings) ? response.settings : null;
  if (!settings) throw new Error(L('Jellyfin ayarları okunamadı. Yeniden dene.', 'Jellyfin settings couldn’t be read. Try again.'));
  // Preserve unknown settings across PUT; never send api_key_set or a stale api_key back.
  let extra = stripMeta(settings);

  const enabled = check('jf-enabled', L('Jellyfin’den veri al', 'Collect data from Jellyfin'), Boolean(settings.enabled), L('Kendi Jellyfin sunucundaki film, dizi ve müzik oturumlarını ve geçmişini salt okunur toplar.', 'Reads movie, episode and music sessions and history from your own Jellyfin server read-only.'));
  const url = el('input', { type: 'url', value: settings.base_url ?? '', maxlength: 256, autocomplete: 'off', spellcheck: 'false', placeholder: 'http://192.168.1.20:8096' });
  const userId = el('input', { type: 'text', value: settings.user_id ?? '', maxlength: 64, autocomplete: 'off', spellcheck: 'false', placeholder: '0123456789abcdef0123456789abcdef' });
  const key = el('input', { type: 'password', maxlength: 512, autocomplete: 'new-password', spellcheck: 'false', placeholder: settings.api_key_set ? L('Kayıtlı', 'Saved') : L('API anahtarı (isteğe bağlı)', 'API key (optional)') });
  const clear = check('jf-clear-key', L('Kayıtlı API anahtarını sil', 'Delete the saved API key'), false);
  const includeMusic = check('jf-include-music', L('Müzik dinlemelerini dahil et', 'Include music listens'), settings.include_music ?? true);
  const includeVideo = check('jf-include-video', L('Film ve dizi izlemelerini dahil et', 'Include movie and episode watches'), settings.include_video ?? true);
  const poll = el('input', { type: 'number', min: 30, max: 86400, step: 1, required: true, value: settings.poll_seconds ?? 60, inputmode: 'numeric' });
  const badge = el('span', { class: 'badge' });
  const reason = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });

  function update(current) {
    const next = current?.settings ?? {};
    extra = stripMeta(next);
    enabled.input.checked = Boolean(next.enabled);
    url.value = next.base_url ?? '';
    userId.value = next.user_id ?? '';
    poll.value = next.poll_seconds ?? 60;
    includeMusic.input.checked = next.include_music ?? true;
    includeVideo.input.checked = next.include_video ?? true;
    clear.input.checked = false;
    key.placeholder = next.api_key_set ? L('Kayıtlı', 'Saved') : L('API anahtarı (isteğe bağlı)', 'API key (optional)');
    const status = current?.status ?? {};
    badge.textContent = stateLabel(status.state);
    reason.textContent = status.reason ? (reasons[status.reason] ?? L('Jellyfin durumu kontrol edilemedi. Daha sonra yeniden dene.', 'Couldn’t check the Jellyfin status. Try again later.')) : '';
  }
  update(response);

  function wipe(body) {
    key.value = '';
    key.removeAttribute?.('value');
    if (body) delete body.api_key;
  }

  const client = createSourceClient(ctx, { onError: requestError, wipe });
  function candidate() {
    const body = {};
    if (url.value.trim()) body.base_url = url.value.trim();
    if (userId.value.trim()) body.user_id = userId.value.trim();
    if (key.value) body.api_key = key.value;
    return body;
  }

  const error = errorBox();
  const saved = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const save = el('button', { type: 'submit', class: 'primary' }, L('Ayarları kaydet', 'Save settings'));
  const test = connectionTest(ctx, 'jellyfin', candidate, result => {
    if (!result?.ok) return reasons[result?.reason] ?? L('Bağlantı kontrol edilemedi.', 'Couldn’t check the connection.');
    const parts = [L('Jellyfin bağlantısı çalışıyor', 'The Jellyfin connection works')];
    if (typeof result.server_name === 'string' && result.server_name.trim()) parts.push(result.server_name.trim());
    if (typeof result.version === 'string' && result.version.trim()) parts.push(result.version.trim());
    return `${parts.join(' · ')}.`;
  }, { request: client.request });

  const form = el('form', { class: 'settings-form', onSubmit: event => {
    event.preventDefault();
    return submit(save, error, async () => {
      saved.textContent = '';
      const body = {
        ...extra,
        enabled: enabled.input.checked,
        base_url: url.value.trim(),
        user_id: userId.value.trim(),
        poll_seconds: Number(poll.value),
        include_music: includeMusic.input.checked,
        include_video: includeVideo.input.checked,
      };
      if (key.value) body.api_key = key.value;
      else if (clear.input.checked) body.api_key = '';
      const current = await client.request('/v1/sources/jellyfin', { method: 'PUT', body });
      update(current);
      saved.textContent = L('Ayarlar kaydedildi.', 'Settings saved.');
      client.refreshOverview();
    });
  } },
  enabled.node,
  field('jf-url', L('Jellyfin sunucu adresi', 'Jellyfin server address'), url, L('Genel adresler için https:// zorunludur. http:// yalnız localhost, .local veya özel yerel ağ adresleri için kabul edilir.', 'https:// is required for public addresses. http:// is only allowed for localhost, .local or private LAN addresses.')),
  field('jf-user-id', L('Kullanıcı kimliği (User ID)', 'User ID'), userId, L('16–64 karakterlik onaltılık ve tire (-) içeren Jellyfin kullanıcı kimliği.', 'Jellyfin user ID using 16–64 hex and hyphen (-) characters.')),
  field('jf-key', L('API anahtarı', 'API key'), key, L('Yalnız Authorization başlığında gönderilir. Kayıtlı anahtar geri gösterilmez; boş bırakırsan korunur.', 'Sent only in the Authorization header. The saved key isn’t shown again; leave it empty to keep it.')),
  clear.node,
  includeMusic.node,
  includeVideo.node,
  more(L('Gelişmiş', 'Advanced'), field('jf-poll', L('Yoklama aralığı (saniye)', 'Polling interval (seconds)'), poll, L('30–86400 saniye. Varsayılan: 60.', '30–86400 seconds. Default: 60.'))),
  error, actions(save, test.button), test.result, saved);

  const remove = deleteSourceDataButton(client, {
    name: 'jellyfin',
    buttonLabel: L('kapi’deki Jellyfin verisini sil', 'Delete Jellyfin data in kapi'),
    title: L('Jellyfin verisi silinsin mi?', 'Delete Jellyfin data?'),
    description: L('Yalnız kapi’deki Jellyfin izleme ve dinleme kayıtları silinir. API anahtarı ve Jellyfin sunucundaki kayıtlar korunur. Kaynak açıksa yeni kayıtlar gelmeye devam eder.', 'Only the Jellyfin watch and listen records in kapi are deleted. The API key and the records on your Jellyfin server are kept. If the source is on, new records keep coming in.'),
  });

  return {
    node: card('Jellyfin', el('div', { class: 'section-meta' }, el('span', { class: 'eyebrow' }, L('Dizi, film ve müzik · kendi sunucun', 'Shows, movies and music · your own server')), badge),
      el('p', {}, L('Kendi Jellyfin sunucundaki oynatılan film, dizi bölümü ve müzik parçalarını salt okunur toplar. Şu an oynatılan içerik de anlık olarak izlenir.', 'Reads played movies, TV episodes and music tracks from your own Jellyfin server read-only. Currently playing items are also tracked live.')),
      el('p', { class: 'hint' }, L('kapi yalnız okur; Jellyfin’e değişiklik veya izleme işareti göndermez. Girilen API anahtarı test veya kayıttan sonra temizlenir.', 'kapi only reads; it never changes or marks items on Jellyfin. Entered API keys are cleared after testing or saving.')),
      reason, form, actions(remove)),
    dispose: client.dispose,
  };
}
