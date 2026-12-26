import { L, locale } from '../i18n.js';
import { el, card, button, actions, check, field, errorBox, confirmAction, more, extLink } from './ui.js';
import { knownReason } from './reasons.js';
import { sourceCardContext } from './source-card.js';
import { sourceRequestError } from './source-helpers.js';

const validId = value => typeof value === 'string' && /^[A-Za-z0-9_-]{1,200}$/.test(value);
const eventPath = id => `/v1/media/events/${encodeURIComponent(id)}`;
const reasonLabel = code => knownReason(code);
const USER_AGENT_PATTERN = /^kapi\/[0-9][A-Za-z0-9.-]* \((?:https:\/\/[^\s()]+|[^\s()@]+@[^\s()@]+)\)$/;
const USER_AGENT_FALLBACK = L('kapi/<sürüm> (https://github.com/BnSirius/kapi)', 'kapi/<version> (https://github.com/BnSirius/kapi)');
const userAgentOk = value => value === '' || (/^[\x20-\x7e]*$/.test(value) && USER_AGENT_PATTERN.test(value));
const userAgentMessage = () => L('User-Agent biçimi geçersiz: kapi/<sürüm> (https://adres) veya kapi/<sürüm> (e-posta), parantez içinde boşluk yok.', 'Invalid User-Agent format: kapi/<version> (https://address) or kapi/<version> (email), no spaces inside the parentheses.');
const userAgentFailure = () => Object.assign(new Error(userAgentMessage()), { userMessage: userAgentMessage() });
// Host name only (the server never sends a path); anything else is dropped.
const hostText = value => (typeof value === 'string' && /^[a-z0-9._-]{1,253}$/.test(value) ? value : null);
const statusText = value => (typeof value === 'string' && /^(?:429|503|lastfm_29)$/.test(value) ? value : null);
const minutes = seconds => Math.max(1, Math.ceil((Number.isFinite(seconds) ? seconds : 60) / 60));
// "Hız sınırı: host (durum), yaklaşık N dk sonra yeniden denenebilir." (null without a host).
const limitText = (host, status, seconds) => {
  const name = hostText(host);
  if (!name) return null;
  const code = statusText(status), n = minutes(seconds);
  return L(`Hız sınırı: ${name}${code ? ` (${code})` : ''}, yaklaşık ${n} dk sonra yeniden denenebilir.`, `Rate limit: ${name}${code ? ` (${code})` : ''}, can be retried in about ${n} min.`);
};
const countsLine = (results, label) => {
  const r = results && typeof results === 'object' ? results : {};
  const n = key => (Number.isSafeInteger(r[key]) && r[key] > 0 ? r[key] : 0);
  const bad = Object.entries(r.unavailable && typeof r.unavailable === 'object' ? r.unavailable : {}).filter(([code, count]) => /^[a-z_]{1,40}$/.test(code) && Number.isSafeInteger(count) && count > 0);
  const lost = bad.reduce((sum, [, count]) => sum + count, 0);
  if (!n('ready') && !n('ready_no_cover') && !n('not_found') && !lost) return null;
  const detail = bad.map(([code, count]) => `${reasonLabel(code) ?? L('diğer neden', 'other reason')} ×${count}`).join(', ');
  return L(`${label[0]}: ${n('ready')} kapaklı, ${n('ready_no_cover')} kapaksız, ${n('not_found')} bulunamadı, ${lost} alınamadı${lost ? ` (${detail})` : ''}.`, `${label[1]}: ${n('ready')} with cover, ${n('ready_no_cover')} without, ${n('not_found')} not found, ${lost} unavailable${lost ? ` (${detail})` : ''}.`);
};
const IGDB_SECRET_PATTERN = /^[A-Za-z0-9_-]{1,256}$/;
const igdbSecretMessage = () => L('IGDB Client ID ve Client Secret yalnız harf, rakam, alt çizgi veya tire içerebilir (1–256 karakter).', 'IGDB Client ID and Client Secret may only contain letters, digits, underscore or hyphen (1–256 characters).');

export function mediaConfigPayload(current, patch = {}) {
  return {
    tmdb_enabled: current?.tmdb_enabled === true,
    music_enabled: current?.music_enabled === true,
    igdb_enabled: current?.igdb_enabled === true,
    user_agent: typeof current?.user_agent === 'string' ? current.user_agent : '',
    ...patch,
  };
}

const MEDIA_PROVIDERS = {
  tmdb: {
    enabledKey: 'tmdb_enabled',
    enabledId: 'media-tmdb',
    title: () => 'TMDB',
    description: () => L('Film ve dizilere afiş ve içerik bilgisi ekler.', 'Adds posters and details to movies and shows.'),
    cardIntro: () => L('Trakt film ve dizileri için afiş ve metadata.', 'Posters and metadata for Trakt movies and shows.'),
    keywords: null,
    saveLabel: () => L('TMDB ayarlarını kaydet', 'Save TMDB settings'),
    savedMessage: () => L('TMDB ayarları kaydedildi.', 'TMDB settings saved.'),
    badSettings: () => L('Ayarlar geçersiz. TMDB token’ının biçimini kontrol et.', 'Invalid settings. Check the format of the TMDB token.'),
    selectLabel: () => L('Afiş veya kapak için saklanmış olay', 'Stored event for a poster or cover'),
    listLabel: () => L('Son izlemeleri listele', 'List recent watches'),
    emptyList: () => L('Son kayıtlarda Trakt film/dizi izlemesi yok.', 'No Trakt movie/show watches in recent records.'),
    previewSummary: () => L('Gelişmiş: afiş önizlemesini elle dene', 'Advanced: try the poster preview by hand'),
    timelineType: 'watch',
    eventFilter: item => item.source === 'trakt' && item.type === 'watch',
    testPath: '/v1/media/tmdb/test',
    describeTest: response => response?.ok === true
      ? L('Kayıtlı TMDB token’ı çalışıyor.', 'The saved TMDB token works.')
      : L('Kayıtlı TMDB token’ı doğrulanamadı. Token’ı ve sağlayıcının durumunu kontrol et.', 'The saved TMDB token couldn’t be verified. Check the token and the provider’s status.'),
    deleteSpec: {
      buttonLabel: () => L('TMDB token’ını sil', 'Delete TMDB token'),
      title: () => L('TMDB token’ı silinsin mi?', 'Delete the TMDB token?'),
      description: () => L('Kayıtlı token silinir ve TMDB kapatılır. Önbellekteki afişler ve metadata silinmez.', 'The saved token is deleted and TMDB is turned off. Cached posters and metadata aren’t deleted.'),
      label: () => L('Token’ı sil', 'Delete token'),
      path: '/v1/media/tmdb/token',
      doneMessage: () => L('TMDB token’ı silindi; TMDB kapatıldı.', 'TMDB token deleted; TMDB turned off.'),
      broadcastAfter: false,
    },
    secretKeys: ['tmdb_token'],
    buildFields() {
      const toggle = check('media-tmdb', L('TMDB afişlerini etkinleştir', 'Enable TMDB posters'), false);
      const token = el('input', { type: 'password', autocomplete: 'new-password', maxlength: 4096, spellcheck: 'false', 'aria-label': 'TMDB API Read Access Token' });
      const tokenState = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
      return {
        controls: [toggle.input, token],
        nodes: [
          toggle.node,
          field('media-token', 'TMDB API Read Access Token (Bearer)', token, L('API key değil, API Read Access Token gir. Boş alan kayıtlı token’ı korur; test yalnız kaydedilmiş token’ı dener.', 'Enter the API Read Access Token, not the API key. An empty field keeps the saved token; the test only tries the saved token.')),
          tokenState,
          more(L('Nereden alırım?', 'Where do I get it?'),
            el('p', {}, L('TMDB hesabınla giriş yapıp API ayarları sayfasından “API Read Access Token” değerini kopyala ve buraya yapıştır (kısa “API Key” değil, uzun olan).', 'Sign in to TMDB, copy the “API Read Access Token” from the API settings page and paste it here (the long one, not the short “API Key”).')),
            extLink('https://www.themoviedb.org/settings/api', L('TMDB API ayarlarını aç', 'Open the TMDB API settings'))),
        ],
        wipe() { token.value = ''; token.removeAttribute('value'); },
        update(config) {
          toggle.input.checked = config.tmdb_enabled === true;
          token.placeholder = config.tmdb_token_set ? L('Kayıtlı token korunur', 'The saved token is kept') : 'API Read Access Token';
          tokenState.textContent = config.tmdb_token_set
            ? L('TMDB token’ı kayıtlı; değeri geri gösterilmez.', 'A TMDB token is saved; its value isn’t shown again.')
            : L('Kayıtlı TMDB token’ı yok.', 'No TMDB token saved.');
        },
        readOwned() {
          const owned = { tmdb_enabled: toggle.input.checked };
          const value = token.value.trim();
          if (value) owned.tmdb_token = value;
          return { owned };
        },
      };
    },
  },
  musicbrainz: {
    enabledKey: 'music_enabled',
    enabledId: 'media-music',
    title: () => L('MusicBrainz ve albüm kapakları', 'MusicBrainz and album covers'),
    description: () => L('Müzik kayıtlarına albüm, yayın bilgisi ve kapak ekler.', 'Adds album, release details and covers to music records.'),
    cardIntro: () => L('Albüm kapakları Cover Art Archive’dan (coverartarchive.org) çekilir; ek anahtar gerekmez. MusicBrainz kapalıyken kapaklar da alınmaz.', 'Album covers are fetched from the Cover Art Archive (coverartarchive.org); no extra key is needed. When MusicBrainz is off, covers aren’t fetched either.'),
    keywords: 'cover art archive coverartarchive cover kapak albüm kapağı',
    saveLabel: () => L('MusicBrainz ayarlarını kaydet', 'Save MusicBrainz settings'),
    savedMessage: () => L('MusicBrainz ayarları kaydedildi.', 'MusicBrainz settings saved.'),
    badSettings: () => L('Ayarlar geçersiz. “Gelişmiş” bölümündeki User-Agent biçimini kontrol et ya da boş bırak.', 'Invalid settings. Check the User-Agent format under “Advanced”, or leave it empty.'),
    selectLabel: () => L('Afiş veya kapak için saklanmış olay', 'Stored event for a poster or cover'),
    listLabel: () => L('Son dinlemeleri listele', 'List recent listens'),
    emptyList: () => L('Son kayıtlarda Last.fm veya ListenBrainz dinlemesi yok.', 'No Last.fm or ListenBrainz listens in recent records.'),
    previewSummary: () => L('Gelişmiş: albüm kapağı önizlemesini elle dene', 'Advanced: try the album cover preview by hand'),
    timelineType: 'listen',
    eventFilter: item => ['lastfm', 'listenbrainz', 'maloja', 'koito'].includes(item.source) && item.type === 'listen',
    testPath: null,
    deleteSpec: null,
    secretKeys: [],
    buildFields() {
      const toggle = check('media-music', L('Müzik metadata ve albüm kapaklarını etkinleştir', 'Enable music metadata and album covers'), false);
      const userAgent = el('input', { type: 'text', maxlength: 256, spellcheck: 'false', placeholder: USER_AGENT_FALLBACK });
      return {
        controls: [toggle.input, userAgent],
        nodes: [
          toggle.node,
          more(L('Gelişmiş', 'Advanced'),
            field('media-user-agent', L('MusicBrainz User-Agent (isteğe bağlı)', 'MusicBrainz User-Agent (optional)'), userAgent, L('Boş bırakırsan kapi varsayılan User-Agent’ı gönderir (yer tutucudaki metin). Kendi iletişim bilgini yazacaksan biçim: kapi/<sürüm> (https://adres) veya kapi/<sürüm> (e-posta). Last.fm kullanıcı adını istemez.', 'Leave it empty and kapi sends its default User-Agent (the placeholder text). To use your own contact details the format is kapi/<version> (https://address) or kapi/<version> (email). It doesn’t ask for your Last.fm username.'))),
        ],
        wipe() {},
        update(config) {
          toggle.input.checked = config.music_enabled === true;
          userAgent.value = typeof config.user_agent === 'string' ? config.user_agent : '';
          userAgent.placeholder = typeof config.default_user_agent === 'string' && config.default_user_agent ? config.default_user_agent : USER_AGENT_FALLBACK;
        },
        readOwned() {
          const ua = userAgent.value.trim();
          if (!userAgentOk(ua)) return { error: userAgentMessage() };
          return { owned: { music_enabled: toggle.input.checked, user_agent: ua } };
        },
      };
    },
  },
  igdb: {
    enabledKey: 'igdb_enabled',
    enabledId: 'media-igdb',
    title: () => 'IGDB',
    description: () => L('Oyunlara kapak, tür, çıkış yılı ve geliştirici bilgisi ekler.', 'Adds covers, genres, release year and developer details to games.'),
    cardIntro: () => L('Oyun kayıtları için kapak, çıkış yılı, geliştirici ve tür bilgisi (Twitch OAuth2 ile IGDB v4).', 'Covers, release year, developer and genre details for game records (IGDB v4 via Twitch OAuth2).'),
    keywords: 'igdb twitch oyun game cover kapak',
    saveLabel: () => L('IGDB ayarlarını kaydet', 'Save IGDB settings'),
    savedMessage: () => L('IGDB ayarları kaydedildi.', 'IGDB settings saved.'),
    badSettings: () => L('Ayarlar geçersiz. IGDB Client ID ve Client Secret değerlerini kontrol et (etkinleştirirken ikisi de kayıtlı olmalı).', 'Invalid settings. Check the IGDB Client ID and Client Secret values (both must be saved when enabling).'),
    selectLabel: () => L('Oyun kapağı için saklanmış olay', 'Stored event for a game cover'),
    listLabel: () => L('Son oyunları listele', 'List recent games'),
    emptyList: () => L('Son kayıtlarda oyun oturumu yok.', 'No game sessions in recent records.'),
    previewSummary: () => L('Gelişmiş: oyun kapağı önizlemesini elle dene', 'Advanced: try the game cover preview by hand'),
    timelineType: 'game',
    eventFilter: item => item.type === 'game',
    testPath: '/v1/media/igdb/test',
    describeTest: response => response?.ok === true
      ? L('Kayıtlı IGDB kimlik bilgileri çalışıyor.', 'The saved IGDB credentials work.')
      : response?.reason === 'unauthorized'
        ? L('IGDB kimlik bilgileri reddedildi. Client ID ve Client Secret değerlerini kontrol et.', 'IGDB rejected the credentials. Check your Client ID and Client Secret.')
        : (reasonLabel(response?.reason) ?? L('Kayıtlı IGDB kimlik bilgileri doğrulanamadı. Client ID, Client Secret ve sağlayıcının durumunu kontrol et.', 'The saved IGDB credentials couldn’t be verified. Check the Client ID, Client Secret and the provider’s status.')),
    deleteSpec: {
      buttonLabel: () => L('IGDB kimlik bilgilerini sil', 'Delete IGDB credentials'),
      title: () => L('IGDB kimlik bilgileri silinsin mi?', 'Delete the IGDB credentials?'),
      description: () => L('Kayıtlı Client ID ve Client Secret silinir, IGDB kapatılır. Önbellekteki oyun kapakları ve metadata silinmez.', 'The saved Client ID and Client Secret are deleted and IGDB is turned off. Cached game covers and metadata aren’t deleted.'),
      label: () => L('Kimlik bilgilerini sil', 'Delete credentials'),
      path: '/v1/media/igdb/credentials',
      doneMessage: () => L('IGDB kimlik bilgileri silindi; IGDB kapatıldı.', 'IGDB credentials deleted; IGDB turned off.'),
      broadcastAfter: true,
    },
    secretKeys: ['igdb_client_id', 'igdb_client_secret'],
    buildFields() {
      const toggle = check('media-igdb', L('IGDB oyun kapaklarını ve bilgilerini etkinleştir', 'Enable IGDB game covers and details'), false);
      const clientId = el('input', { type: 'password', autocomplete: 'new-password', maxlength: 256, spellcheck: 'false', 'aria-label': 'IGDB Client ID' });
      const clientSecret = el('input', { type: 'password', autocomplete: 'new-password', maxlength: 256, spellcheck: 'false', 'aria-label': 'IGDB Client Secret' });
      const igdbState = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
      return {
        controls: [toggle.input, clientId, clientSecret],
        nodes: [
          toggle.node,
          field('media-igdb-client-id', 'IGDB Client ID (Twitch)', clientId, L('Boş alan kayıtlı Client ID’yi korur; test yalnız kaydedilmiş kimlik bilgilerini dener.', 'An empty field keeps the saved Client ID; the test only tries the saved credentials.')),
          field('media-igdb-client-secret', 'IGDB Client Secret (Twitch)', clientSecret, L('Boş alan kayıtlı Client Secret’ı korur; değer geri gösterilmez.', 'An empty field keeps the saved Client Secret; its value isn’t shown again.')),
          igdbState,
          more(L('Nereden alırım?', 'Where do I get it?'),
            el('p', {}, L('IGDB, Twitch kimlik doğrulaması kullanır. Twitch geliştirici konsolunda bir uygulama oluşturup Client ID ve Client Secret değerlerini buraya yapıştır.', 'IGDB uses Twitch authentication. Create an app in the Twitch Developer Console and paste its Client ID and Client Secret here.')),
            extLink('https://dev.twitch.tv/console/apps', L('Twitch geliştirici konsolunu aç', 'Open the Twitch Developer Console'))),
        ],
        wipe() {
          clientId.value = ''; clientId.removeAttribute('value');
          clientSecret.value = ''; clientSecret.removeAttribute('value');
        },
        update(config) {
          toggle.input.checked = config.igdb_enabled === true;
          clientId.placeholder = config.igdb_configured ? L('Kayıtlı Client ID korunur', 'The saved Client ID is kept') : 'Client ID';
          clientSecret.placeholder = config.igdb_configured ? L('Kayıtlı Client Secret korunur', 'The saved Client Secret is kept') : 'Client Secret';
          igdbState.textContent = config.igdb_configured
            ? L('IGDB kimlik bilgileri kayıtlı; değerleri geri gösterilmez.', 'IGDB credentials are saved; their values aren’t shown again.')
            : L('Kayıtlı IGDB kimlik bilgisi yok.', 'No IGDB credentials saved.');
        },
        readOwned() {
          const cid = clientId.value.trim();
          const csec = clientSecret.value.trim();
          if ((cid && !IGDB_SECRET_PATTERN.test(cid)) || (csec && !IGDB_SECRET_PATTERN.test(csec))) {
            return { error: igdbSecretMessage() };
          }
          const owned = { igdb_enabled: toggle.input.checked };
          if (cid) owned.igdb_client_id = cid;
          if (csec) owned.igdb_client_secret = csec;
          return { owned };
        },
      };
    },
  },
};

function describeError(failure, provider) {
  const spec = MEDIA_PROVIDERS[provider];
  return sourceRequestError(failure, {
    useFieldReason: false,
    400: spec ? spec.badSettings() : L('Ayarlar geçersiz. Girdiğin değerleri kontrol et.', 'Invalid settings. Check the values you entered.'),
    404: L('Olay, metadata veya görsel bulunamadı ya da bu görünümde erişilemiyor.', 'Event, metadata or image not found, or not accessible in this view.'),
    409: L('İşlem başlatılamadı: kayıtlı token, açık sağlayıcı, duraklatma durumu veya cache kotasını kontrol et. Başka bir iş de sürüyor olabilir.', 'The action couldn’t start: check the saved token, the enabled provider, the pause state or the cache quota. Another job may also be running.'),
    413: L('Gönderilen ayar boyutu sınırı aşıldı.', 'The submitted settings exceed the size limit.'),
    422: L('Sorgu veya işlem kaynak sınırına ulaştı. Daha dar bir sorguyla yeniden dene.', 'The query or action hit a resource limit. Try again with a narrower query.'),
    429: L('İstek kotasına ulaşıldı. Biraz bekleyip elle yeniden dene.', 'Request quota reached. Wait a moment and retry by hand.'),
    fallback: L('İşlem tamamlanamadı. Yeniden dene.', 'The action couldn’t be completed. Try again.'),
  });
}

export async function mediaCards(ctx) {
  const initial = await ctx.api('/v1/media/config');
  let writes = Promise.resolve();
  const serialize = action => {
    const next = writes.then(action);
    writes = next.catch(() => {});
    return next;
  };
  let cards = [];
  const broadcast = config => cards.forEach(item => item.statusUpdate(config));
  cards = Object.keys(MEDIA_PROVIDERS).map(provider => makeCard(ctx, initial, provider, serialize, broadcast));
  cards.push(autoCard(ctx, initial, serialize, broadcast));
  return { nodes: cards.map(item => item.node), dispose: () => cards.forEach(item => item.dispose()) };
}

// Background enrichment: one switch (default on) and a one-line status. The provider forms never
// send `auto_enabled`, so saving them keeps this choice; this card sends the other fields back
// unchanged from a fresh read, like the provider cards do.
function autoCard(ctx, initial, serialize, broadcast) {
  let disposed = false, busy = false, current = initial;
  const controller = new AbortController();
  const alive = () => !disposed && !ctx.signal?.aborted;
  const toggle = check('media-auto', L('Yeni kayıtları kendiliğinden zenginleştir', 'Enrich new records automatically'), true,
    L('Açıkken kapi arka planda, en yeni kayıttan geriye doğru, TMDB afişlerini, IGDB oyun kapaklarını ve albüm kapaklarını eşleştirir. Yalnız etkin sağlayıcılar için çalışır; içerik adları o sağlayıcıya gider.', 'When on, kapi matches TMDB posters, IGDB game covers and album covers in the background, newest first. It only works for providers you enabled; content names go to that provider.'));
  const info = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const error = errorBox();
  const node = el('section', { class: 'card' }, el('h3', {}, L('Otomatik zenginleştirme', 'Automatic enrichment')), toggle.node, info, error);
  const when = seconds => new Date(seconds * 1000).toLocaleString(locale());
  function render(config) {
    current = config;
    const on = config?.auto_enabled !== false;
    toggle.input.checked = on;
    node.setAttribute('data-enabled', String(on));
    const auto = config?.auto ?? {};
    const providers = (config?.tmdb_enabled === true && config?.tmdb_token_set === true) || (config?.igdb_enabled === true && config?.igdb_configured === true) || config?.music_enabled === true;
    const lines = [];
    if (!on) lines.push(L('Kapalı. Kayıtlar yalnız aşağıdaki elle zenginleştirme ile eşleşir.', 'Off. Records only match through the manual enrichment below.'));
    else if (!providers) lines.push(L('Henüz çalışmıyor: TMDB (token ile), IGDB (kimlik bilgileriyle) veya MusicBrainz etkin olmalı.', 'Not running yet: enable TMDB (with a token), IGDB (with credentials) or MusicBrainz.'));
    else if (typeof auto.last_round_at !== 'number') lines.push(L('Açık; ilk tur kısa süre içinde çalışır.', 'On; the first round runs shortly.'));
    else lines.push(L(`Son tur: ${when(auto.last_round_at)} · bu turda ${auto.last_round_processed ?? 0} kayıt · toplam ${auto.total_processed ?? 0}.`, `Last round: ${when(auto.last_round_at)} · ${auto.last_round_processed ?? 0} records this round · ${auto.total_processed ?? 0} in total.`));
    if (on && providers && typeof auto.last_error === 'string') lines.push(L(`Son hata: ${reasonLabel(auto.last_error) ?? 'sağlayıcı sonucu alınamadı.'}`, `Last error: ${reasonLabel(auto.last_error) ?? 'the provider result couldn’t be fetched.'}`));
    if (on && providers) {
      const last = countsLine(auto.last_results, ['Son tur', 'Last round']);
      const total = countsLine(auto.total_results, ['Toplam', 'Total']);
      if (last) lines.push(last);
      if (total) lines.push(total);
      const host = hostText(auto.last_rejected_host);
      if (host) lines.push(L(`Reddedilen host: ${host}`, `Rejected host: ${host}`));
      const limited = auto.last_limited && typeof auto.last_limited === 'object' ? auto.last_limited : null;
      if (limited && hostText(limited.host)) {
        const left = typeof limited.at === 'number' && Number.isFinite(limited.wait_seconds) ? limited.at + limited.wait_seconds - Date.now() / 1000 : 0;
        const code = statusText(limited.status);
        lines.push(left > 0
          ? limitText(limited.host, limited.status, left)
          : L(`Son hız sınırı: ${hostText(limited.host)}${code ? ` (${code})` : ''}${typeof limited.at === 'number' ? `, ${when(limited.at)}` : ''}; bekleme süresi doldu.`, `Last rate limit: ${hostText(limited.host)}${code ? ` (${code})` : ''}${typeof limited.at === 'number' ? `, ${when(limited.at)}` : ''}; the wait is over.`));
      }
    }
    info.textContent = lines.join(' ');
  }
  toggle.input.addEventListener('change', async () => {
    if (!alive() || busy) return;
    const wanted = toggle.input.checked;
    busy = true;
    toggle.input.disabled = true;
    error.hidden = true;
    try {
      await serialize(async () => {
        if (!alive()) return;
        const fresh = await ctx.api('/v1/media/config', { signal: controller.signal });
        if (!alive()) return;
        const body = mediaConfigPayload(fresh, { auto_enabled: wanted });
        const config = await ctx.api('/v1/media/config', { method: 'PUT', body, signal: controller.signal });
        if (!alive()) return;
        render(config);
        broadcast(config);
      });
    } catch (failure) {
      if (!alive() || failure?.name === 'AbortError') return;
      toggle.input.checked = current?.auto_enabled !== false;
      error.textContent = describeError(failure);
      error.hidden = false;
    } finally {
      busy = false;
      if (alive()) toggle.input.disabled = false;
    }
  });
  render(initial);
  const dispose = () => { disposed = true; controller.abort(); ctx.signal?.removeEventListener('abort', dispose); };
  ctx.signal?.addEventListener('abort', dispose, { once: true });
  return { node, dispose, statusUpdate: config => { if (alive() && !busy) render(config); } };
}

function makeCard(ctx, initial, provider, serialize, broadcast) {
  const spec = MEDIA_PROVIDERS[provider];
  const shell = sourceCardContext(ctx, {
    name: provider,
    path: '/v1/media/config',
    value: config => config?.[spec.enabledKey],
    persist: (enabled, api) => serialize(async () => {
      if (!alive()) throw new DOMException(L('İstek iptal edildi', 'Request cancelled'), 'AbortError');
      const current = await api('/v1/media/config', { signal: controller.signal });
      if (!alive()) throw new DOMException(L('İstek iptal edildi', 'Request cancelled'), 'AbortError');
      const body = mediaConfigPayload(current, { [spec.enabledKey]: enabled });
      if (spec.enabledKey === 'music_enabled' && enabled && !userAgentOk(body.user_agent)) throw userAgentFailure();
      const config = await api('/v1/media/config', { method: 'PUT', body, signal: controller.signal });
      if (alive()) broadcast(config);
    }),
  });
  ctx = shell.ctx;
  let disposed = false, busy = false, blobUrl = null;
  let closeDialog = () => {};
  const alive = () => !disposed && !ctx.signal?.aborted;
  const controller = new AbortController();
  const bodies = new Set();
  const events = new Map();
  const fields = spec.buildFields();
  const status = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const result = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const error = errorBox();
  const preview = el('div', { 'aria-live': 'polite' });
  const selection = el('select', { 'aria-label': spec.selectLabel(), onChange: () => {
    if (!alive() || busy) return;
    clearPreview();
    enrich.disabled = !events.has(selection.value);
  } });
  const eraseBody = body => { for (const secretKey of spec.secretKeys) delete body[secretKey]; };
  const wipe = () => fields.wipe();
  function clearPreview() {
    preview.replaceChildren();
    if (blobUrl !== null) URL.revokeObjectURL(blobUrl);
    blobUrl = null;
  }
  function updateControls() {
    for (const control of controls) control.disabled = busy || !alive();
    selection.disabled = busy || !alive() || events.size === 0;
    enrich.disabled = busy || !alive() || !events.has(selection.value);
  }
  async function request(method, path, body) {
    if (body) bodies.add(body);
    try { return await ctx.api(path, { method, body, signal: controller.signal }); }
    finally {
      if (body) { eraseBody(body); bodies.delete(body); }
      wipe();
    }
  }
  async function run(action, propagate = false) {
    if (!alive() || busy) return;
    busy = true;
    updateControls();
    clearPreview();
    error.hidden = true;
    result.textContent = '';
    status.textContent = L('İşlem sürüyor…', 'Working…');
    node.setAttribute('aria-busy', 'true');
    try { await action(); }
    catch (failure) {
      if (!alive() || failure?.name === 'AbortError') return;
      const message = describeError(failure, provider);
      if (propagate) throw new Error(message);
      error.textContent = message;
      error.hidden = false;
    } finally {
      wipe();
      busy = false;
      if (alive()) {
        status.textContent = '';
        node.setAttribute('aria-busy', 'false');
        updateControls();
      }
    }
  }
  const save = el('button', { type: 'submit', class: 'primary' }, spec.saveLabel());
  const test = spec.testPath ? button(L('Kaydedilmiş bağlantıyı dene', 'Test the saved connection'), () => run(async () => {
    wipe();
    const response = await request('POST', spec.testPath, {});
    if (!alive()) return;
    result.textContent = spec.describeTest(response);
  })) : null;
  const remove = spec.deleteSpec ? button(spec.deleteSpec.buttonLabel(), () => {
    if (!alive() || busy) return;
    wipe();
    closeDialog();
    const del = spec.deleteSpec;
    closeDialog = confirmAction({
      title: del.title(),
      description: del.description(),
      label: del.label(),
      notify: ctx.notify,
      action: () => run(async () => {
        await serialize(async () => { if (alive()) await request('DELETE', del.path); });
        if (!alive()) return;
        const config = await request('GET', '/v1/media/config');
        if (!alive()) return;
        fields.update(config);
        if (del.broadcastAfter) broadcast(config);
        result.textContent = del.doneMessage();
      }, true),
    });
  }, 'danger-outline') : null;
  const load = button(spec.listLabel(), () => run(async () => {
    wipe();
    events.clear();
    selection.replaceChildren();
    const data = await request('GET', `/v1/timeline?limit=10&type=${spec.timelineType}`);
    if (!alive()) return;
    const rows = Array.isArray(data?.items) ? data.items.slice(0, 10) : [];
    selection.append(el('option', { value: '' }, L('Bir olay seç', 'Choose an event')));
    for (const item of rows) {
      if (!item || !validId(item.id) || events.has(item.id) || !spec.eventFilter(item)) continue;
      events.set(item.id, item);
      const title = typeof item.title === 'string' ? item.title : L('Adsız etkinlik', 'Untitled activity');
      const subtitle = typeof item.subtitle === 'string' ? ` · ${item.subtitle}` : '';
      selection.append(el('option', { value: item.id }, `${item.type === 'listen' ? L('Dinleme', 'Listening') : item.type === 'game' ? L('Oyun', 'Game') : L('İzleme', 'Watching')} · ${title}${subtitle}`));
    }
    selection.value = '';
    result.textContent = events.size
      ? L('Bir olay seçip “Seçili olayı zenginleştir” düğmesine bas. Bu işlem içerik bilgisini sağlayıcıya gönderir.', 'Choose an event and press “Enrich selected event”. This sends the content details to the provider.')
      : spec.emptyList();
  }));
  async function showMetadata(metadata, id) {
    if (!metadata || typeof metadata !== 'object') throw new Error('Invalid metadata');
    if (metadata.status === 'not_found') {
      preview.append(el('p', { class: 'hint' }, L('Eşleşme bulunamadı. İstek tamamlandı; sağlayıcıda bu içerik için metadata yok.', 'No match found. The request completed; the provider has no metadata for this content.')));
    } else if (metadata.status === 'unavailable') {
      const rejected = metadata.reason === 'unsafe_url' ? hostText(metadata.rejected_host) : null;
      const cached = metadata.cached === true;
      const seconds = Number.isFinite(metadata.retry_in) ? metadata.retry_in : null;
      const limit = metadata.reason === 'rate_limited' ? limitText(metadata.limited_host, metadata.limited_status, seconds ?? 60) : null;
      const retry = !limit && cached && seconds !== null ? L(`Yaklaşık ${minutes(seconds)} dk sonra yeniden denenebilir.`, `Can be retried in about ${minutes(seconds)} min.`) : null;
      const held = !cached && !(seconds !== null && seconds > 900);
      preview.append(el('p', { class: 'hint' }, L(
        `Metadata şu anda kullanılamıyor. ${reasonLabel(metadata.reason) ?? 'Sağlayıcı sonucu alınamadı.'}${rejected ? ` Reddedilen host: ${rejected}.` : ''}${limit ? ` ${limit}` : ''}${cached ? ' Bu sonuç önbellekten gösteriliyor; yeni istek atılmadı.' : ''}${retry ? ` ${retry}` : ''}${held ? ' Bu sonuç 15 dakika bekletilir; sonrasında otomatik tur ya da yeni bir tıklama yeniden dener.' : ''}`,
        `Metadata isn’t available right now. ${reasonLabel(metadata.reason) ?? 'The provider result couldn’t be fetched.'}${rejected ? ` Rejected host: ${rejected}.` : ''}${limit ? ` ${limit}` : ''}${cached ? ' This result is shown from the cache; no new request was sent.' : ''}${retry ? ` ${retry}` : ''}${held ? ' This result is held for 15 minutes; after that the automatic round or a new click retries.' : ''}`)));
    } else if (metadata.status === 'ready') {
      const musicResult = metadata.kind === 'music';
      const gameResult = metadata.kind === 'game';
      preview.append(el('p', { class: 'hint' }, musicResult ? L('Müzik metadata hazır. Görsel varsa albüm kapağıdır; sanatçı fotoğrafı değildir.', 'Music metadata is ready. If there’s an image, it’s the album cover, not an artist photo.') : gameResult ? L('Oyun metadata hazır.', 'Game metadata is ready.') : L('Film/dizi metadata hazır. Bölüm görseli dizi afişi olabilir.', 'Movie/show metadata is ready. An episode image may be the show poster.')));
      if (gameResult) {
        const extra = [
          Number.isSafeInteger(metadata.release_year) ? String(metadata.release_year) : null,
          typeof metadata.developer === 'string' && metadata.developer ? metadata.developer : null,
        ].filter(Boolean).join(' · ');
        if (extra) preview.append(el('p', { class: 'hint' }, extra));
      }
      if (Array.isArray(metadata.genres)) preview.append(el('p', { class: 'hint' }, metadata.genres.filter(value => typeof value === 'string').join(' · ')));
    } else throw new Error('Invalid metadata status');
    if (typeof metadata.attribution === 'string') preview.append(el('p', { class: 'hint' }, metadata.attribution));
    if (metadata.status !== 'ready') return;
    if (!metadata.image) {
      preview.append(el('p', { class: 'hint' }, metadata.kind === 'game' ? L('Bu sonuçta oyun kapağı yok.', 'This result has no game cover.') : L('Bu sonuçta afiş veya albüm kapağı yok.', 'This result has no poster or album cover.')));
      return;
    }
    // Exact, selected-event path: no CDN, public path, URL normalization or query accepted.
    const path = `${eventPath(id)}/image`;
    if (metadata.image.url !== path) throw new Error('Invalid image path');
    const response = await fetch(path, {
      method: 'GET', headers: { Accept: 'image/jpeg' }, credentials: 'same-origin',
      cache: 'no-store', redirect: 'error', signal: controller.signal,
    });
    if (!alive()) return;
    if (!response.ok) throw { status: response.status };
    if (response.redirected || response.headers.get('Content-Type')?.split(';')[0].trim().toLowerCase() !== 'image/jpeg') throw new Error('Invalid image response');
    const blob = await response.blob();
    if (!alive()) return;
    if (blob.type !== 'image/jpeg' || blob.size > 512 * 1024) throw new Error('Invalid image blob');
    blobUrl = URL.createObjectURL(blob);
    preview.append(el('img', { src: blobUrl, alt: metadata.kind === 'music' ? L('Seçili dinlemenin albüm kapağı', 'Album cover of the selected listen') : metadata.kind === 'game' ? L('Seçili oyunun kapağı', 'Cover of the selected game') : L('Seçili izlemenin afişi', 'Poster of the selected watch'), width: 200 }));
  }
  const enrich = button(L('Seçili olayı zenginleştir', 'Enrich selected event'), () => run(async () => {
    wipe();
    const id = selection.value;
    if (!validId(id) || !events.has(id)) throw new Error('Invalid event');
    await request('POST', `${eventPath(id)}/enrich`, {});
    if (!alive()) return;
    const metadata = await request('GET', eventPath(id));
    if (!alive()) return;
    await showMetadata(metadata, id);
  }));
  const formButtons = [save, test, remove].filter(Boolean);
  const controls = [load, selection, enrich, ...formButtons, ...fields.controls];
  const form = el('form', { class: 'settings-form', onSubmit: event => {
    event.preventDefault();
    return run(async () => {
      const { owned, error: fieldError } = fields.readOwned();
      if (fieldError) {
        error.textContent = fieldError;
        error.hidden = false;
        return;
      }
      // Keep candidates in a tracked object so abort/dispose can erase them even while queued.
      bodies.add(owned);
      wipe();
      try {
        await serialize(async () => {
          if (!alive()) return;
          const current = await request('GET', '/v1/media/config');
          if (!alive()) return;
          const body = mediaConfigPayload(current, owned);
          const config = await request('PUT', '/v1/media/config', body);
          if (!alive()) return;
          fields.update(config);
          broadcast(config);
          result.textContent = spec.savedMessage();
        });
      } finally { eraseBody(owned); bodies.delete(owned); }
    });
  } }, ...fields.nodes, actions(...formButtons));
  const node = card(spec.title(),
    el('p', {}, spec.cardIntro()),
    form,
    more(spec.previewSummary(),
      el('p', { class: 'hint' }, L('Liste yalnız son 10 uygun olayı okur. Bu düğme elle yedek yoldur; otomatik zenginleştirme açıkken kayıtlar zaten arka planda eşleşir.', 'The list only reads the last 10 eligible events. This button is the manual fallback; with automatic enrichment on, records already match in the background.')),
      actions(load), field(`media-event-${provider}`, L('Saklanmış olay', 'Stored event'), selection), actions(enrich), preview),
    error, status, result);
  function dispose() {
    disposed = true;
    shell.dispose();
    controller.abort();
    wipe();
    for (const body of bodies) eraseBody(body);
    bodies.clear();
    events.clear();
    clearPreview();
    closeDialog();
    updateControls();
    ctx.signal?.removeEventListener('abort', dispose);
  }
  fields.update(initial);
  shell.wrap(node, {
    title: spec.title(),
    description: spec.description(),
    enabledId: spec.enabledId,
  });
  if (spec.keywords) node.setAttribute('data-keywords', spec.keywords);
  node.setAttribute('aria-busy', 'false');
  if (!alive()) dispose();
  else { updateControls(); ctx.signal?.addEventListener('abort', dispose, { once: true }); }
  return { node, dispose, statusUpdate: () => {} };
}
