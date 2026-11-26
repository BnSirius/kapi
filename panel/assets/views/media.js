import { L } from '../i18n.js';
import { el, card, button, actions, check, field, errorBox, confirmAction } from './ui.js';
import { sourceCardContext } from './source-card.js';

const validId = value => typeof value === 'string' && /^[A-Za-z0-9_-]{1,200}$/.test(value);
const eventPath = id => `/v1/media/events/${encodeURIComponent(id)}`;
const reasonLabels = {
  __proto__: null,
  rate_limited: L('Sağlayıcı istek sınırında; bekleyip elle yeniden deneyebilirsin.', 'The provider is rate-limited; you can wait and retry by hand.'),
  unsafe_url: L('Sağlayıcının görsel adresi güvenlik denetiminden geçmedi.', 'The provider’s image address failed the security check.'),
  unsafe_dns: L('Sağlayıcının ağ adresi güvenlik denetiminden geçmedi.', 'The provider’s network address failed the security check.'),
  dns_busy: L('Adres çözümleme meşgul.', 'Address resolution is busy.'),
  dns_timeout: L('Adres çözümleme zaman aşımına uğradı.', 'Address resolution timed out.'),
  fetch_budget: L('İşin ağ bütçesi doldu.', 'The job’s network budget is used up.'),
  response_limit: L('Sağlayıcı yanıtı boyut sınırını aştı.', 'The provider response exceeded the size limit.'),
  invalid_response: L('Sağlayıcı yanıtı doğrulanamadı.', 'The provider response couldn’t be verified.'),
  invalid_image: L('Görsel doğrulanamadı.', 'The image couldn’t be verified.'),
  upstream_error: L('Sağlayıcıya şu anda ulaşılamıyor.', 'Can’t reach the provider right now.'),
  commit_failed: L('Sonuç kaydedilemedi (genelde önbellek kotası dolu).', 'The result couldn’t be stored (usually the cache quota is full).'),
  plan_failed: L('Eşleştirme başlatılamadı.', 'The match couldn’t start.'),
  fetch_failed: L('Eşleştirme tamamlanamadı.', 'The match couldn’t finish.'),
  unavailable: L('Sağlayıcı sonucu alınamadı.', 'The provider result couldn’t be fetched.'),
};
const USER_AGENT_PATTERN = /^kapi\/[0-9][A-Za-z0-9.-]* \((?:https:\/\/[^\s()]+|[^\s()@]+@[^\s()@]+)\)$/;
const USER_AGENT_FALLBACK = 'kapi/<sürüm> (https://github.com/BnSirius/kapi)';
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
  const detail = bad.map(([code, count]) => `${code} ${count}`).join(', ');
  return L(`${label[0]}: ${n('ready')} kapaklı, ${n('ready_no_cover')} kapaksız, ${n('not_found')} bulunamadı, ${lost} alınamadı${lost ? ` (${detail})` : ''}.`, `${label[1]}: ${n('ready')} with cover, ${n('ready_no_cover')} without, ${n('not_found')} not found, ${lost} unavailable${lost ? ` (${detail})` : ''}.`);
};
function describeError(failure) {
  const messages = {
    400: L('Ayarlar geçersiz. Token biçimini ve bakımcı iletişim adresini kontrol et.', 'Invalid settings. Check the token format and the maintainer contact address.'),
    401: L('Oturum sona erdi. Yeniden giriş yap.', 'Your session has ended. Sign in again.'),
    403: L('İşlem doğrulanamadı. Sayfayı yenileyip yeniden dene.', 'The action couldn’t be verified. Refresh the page and try again.'),
    404: L('Olay, metadata veya görsel bulunamadı ya da bu görünümde erişilemiyor.', 'Event, metadata or image not found, or not accessible in this view.'),
    409: L('İşlem başlatılamadı: kayıtlı token, açık sağlayıcı, duraklatma durumu veya cache kotasını kontrol et. Başka bir iş de sürüyor olabilir.', 'The action couldn’t start: check the saved token, the enabled provider, the pause state or the cache quota. Another job may also be running.'),
    413: L('Gönderilen ayar boyutu sınırı aşıldı.', 'The submitted settings exceed the size limit.'),
    422: L('Sorgu veya işlem kaynak sınırına ulaştı. Daha dar bir sorguyla yeniden dene.', 'The query or action hit a resource limit. Try again with a narrower query.'),
    429: L('İstek kotasına ulaşıldı. Biraz bekleyip elle yeniden dene.', 'Request quota reached. Wait a moment and retry by hand.'),
    503: L('kapi kilitli. Yeniden giriş yap.', 'kapi is locked. Sign in again.'),
  };
  return messages[failure?.status] ?? L('İşlem tamamlanamadı. Yeniden dene.', 'The action couldn’t be completed. Try again.');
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
  cards = ['tmdb', 'musicbrainz', 'caa'].map(provider => makeCard(ctx, initial, provider, serialize, broadcast));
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
    L('Açıkken kapi arka planda, en yeni kayıttan geriye doğru, TMDB afişlerini ve albüm kapaklarını eşleştirir. Yalnız etkin sağlayıcılar için çalışır; içerik adları o sağlayıcıya gider.', 'When on, kapi matches TMDB posters and album covers in the background, newest first. It only works for providers you enabled; content names go to that provider.'));
  const info = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const error = errorBox();
  const node = card(L('Otomatik zenginleştirme', 'Automatic enrichment'), toggle.node, info, error);
  const when = seconds => new Date(seconds * 1000).toLocaleString();
  function render(config) {
    current = config;
    const on = config?.auto_enabled !== false;
    toggle.input.checked = on;
    node.setAttribute('data-enabled', String(on));
    const auto = config?.auto ?? {};
    const providers = (config?.tmdb_enabled === true && config?.tmdb_token_set === true) || config?.music_enabled === true;
    const lines = [];
    if (!on) lines.push(L('Kapalı. Kayıtlar yalnız aşağıdaki elle zenginleştirme ile eşleşir.', 'Off. Records only match through the manual enrichment below.'));
    else if (!providers) lines.push(L('Henüz çalışmıyor: TMDB (token ile) veya MusicBrainz etkin olmalı.', 'Not running yet: enable TMDB (with a token) or MusicBrainz.'));
    else if (typeof auto.last_round_at !== 'number') lines.push(L('Açık; ilk tur kısa süre içinde çalışır.', 'On; the first round runs shortly.'));
    else lines.push(L(`Son tur: ${when(auto.last_round_at)} · bu turda ${auto.last_round_processed ?? 0} kayıt · toplam ${auto.total_processed ?? 0}.`, `Last round: ${when(auto.last_round_at)} · ${auto.last_round_processed ?? 0} records this round · ${auto.total_processed ?? 0} in total.`));
    if (on && providers && typeof auto.last_error === 'string') lines.push(L(`Son hata: ${reasonLabels[auto.last_error] ?? auto.last_error}`, `Last error: ${reasonLabels[auto.last_error] ?? auto.last_error}`));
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
        const body = { tmdb_enabled: fresh.tmdb_enabled === true, music_enabled: fresh.music_enabled === true, user_agent: typeof fresh.user_agent === 'string' ? fresh.user_agent : '', auto_enabled: wanted };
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
  const isTmdb = provider === 'tmdb';
  const isMusic = provider === 'musicbrainz';
  const enabledKey = isTmdb ? 'tmdb_enabled' : 'music_enabled';
  const shell = sourceCardContext(ctx, {
    name: provider, path: '/v1/media/config', value: config => config?.[enabledKey],
    persist: (enabled, api) => serialize(async () => {
      if (!alive()) throw new DOMException(L('İstek iptal edildi', 'Request cancelled'), 'AbortError');
      const current = await api('/v1/media/config', { signal: controller.signal });
      if (!alive()) throw new DOMException(L('İstek iptal edildi', 'Request cancelled'), 'AbortError');
      const body = { tmdb_enabled: current.tmdb_enabled === true, music_enabled: current.music_enabled === true, user_agent: typeof current.user_agent === 'string' ? current.user_agent : '', [enabledKey]: enabled };
      if (enabledKey === 'music_enabled' && enabled && !userAgentOk(body.user_agent)) throw userAgentFailure();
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
  const tmdb = check('media-tmdb', L('TMDB afişlerini etkinleştir', 'Enable TMDB posters'), false);
  const music = check('media-music', L('Müzik metadata ve albüm kapaklarını etkinleştir', 'Enable music metadata and album covers'), false);
  const token = el('input', { type: 'password', autocomplete: 'new-password', maxlength: 4096, spellcheck: 'false', 'aria-label': 'TMDB API Read Access Token' });
  const userAgent = el('input', { type: 'text', maxlength: 256, spellcheck: 'false', placeholder: USER_AGENT_FALLBACK });
  const caaState = el('p', { class: 'hint', role: 'status' });
  const tokenState = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const status = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const result = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const error = errorBox();
  const preview = el('div', { 'aria-live': 'polite' });
  const selection = el('select', { 'aria-label': L('Afiş veya kapak için saklanmış olay', 'Stored event for a poster or cover'), onChange: () => {
    if (!alive() || busy) return;
    clearPreview();
    enrich.disabled = !events.has(selection.value);
  } });
  const wipe = () => { token.value = ''; token.removeAttribute('value'); };
  function clearPreview() {
    preview.replaceChildren();
    if (blobUrl !== null) URL.revokeObjectURL(blobUrl);
    blobUrl = null;
  }
  function update(config) {
    if (isTmdb) tmdb.input.checked = config.tmdb_enabled === true;
    if (isMusic) {
      music.input.checked = config.music_enabled === true;
      userAgent.value = typeof config.user_agent === 'string' ? config.user_agent : '';
      userAgent.placeholder = typeof config.default_user_agent === 'string' && config.default_user_agent ? config.default_user_agent : USER_AGENT_FALLBACK;
    }
    if (provider === 'caa') caaState.textContent = config.music_enabled === true ? L('MusicBrainz etkin; kapak akışı kullanılabilir.', 'MusicBrainz is on; the cover flow is available.') : L('MusicBrainz kapalı; kapak akışı da kapalı.', 'MusicBrainz is off; so is the cover flow.');
    token.placeholder = config.tmdb_token_set ? L('Kayıtlı token korunur', 'The saved token is kept') : 'API Read Access Token';
    tokenState.textContent = config.tmdb_token_set ? L('TMDB token’ı kayıtlı; değeri geri gösterilmez.', 'A TMDB token is saved; its value isn’t shown again.') : L('Kayıtlı TMDB token’ı yok.', 'No TMDB token saved.');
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
      if (body) { delete body.tmdb_token; bodies.delete(body); }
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
      const message = describeError(failure);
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
  const save = el('button', { type: 'submit', class: 'primary' }, isTmdb ? L('TMDB ayarlarını kaydet', 'Save TMDB settings') : L('MusicBrainz ayarlarını kaydet', 'Save MusicBrainz settings'));
  const test = button(L('Kaydedilmiş bağlantıyı dene', 'Test the saved connection'), () => run(async () => {
    wipe();
    const response = await request('POST', '/v1/media/tmdb/test', {});
    if (!alive()) return;
    result.textContent = response?.ok === true ? L('Kayıtlı TMDB token’ı çalışıyor.', 'The saved TMDB token works.') : L('Kayıtlı TMDB token’ı doğrulanamadı. Token’ı ve sağlayıcının durumunu kontrol et.', 'The saved TMDB token couldn’t be verified. Check the token and the provider’s status.');
  }));
  const remove = button(L('TMDB token’ını sil', 'Delete TMDB token'), () => {
    if (!alive() || busy) return;
    wipe();
    closeDialog();
    closeDialog = confirmAction({ title: L('TMDB token’ı silinsin mi?', 'Delete the TMDB token?'), description: L('Kayıtlı token silinir ve TMDB kapatılır. Önbellekteki afişler ve metadata silinmez.', 'The saved token is deleted and TMDB is turned off. Cached posters and metadata aren’t deleted.'), label: L('Token’ı sil', 'Delete token'), notify: ctx.notify, action: () => run(async () => {
      await serialize(async () => { if (alive()) await request('DELETE', '/v1/media/tmdb/token'); });
      if (!alive()) return;
      const config = await request('GET', '/v1/media/config');
      if (!alive()) return;
      update(config);
      result.textContent = L('TMDB token’ı silindi; TMDB kapatıldı.', 'TMDB token deleted; TMDB turned off.');
    }, true) });
  }, 'danger-outline');
  const load = button(isTmdb ? L('Son izlemeleri listele', 'List recent watches') : L('Son dinlemeleri listele', 'List recent listens'), () => run(async () => {
    wipe();
    events.clear();
    selection.replaceChildren();
    const data = await request('GET', isTmdb ? '/v1/timeline?limit=10&type=watch' : '/v1/timeline?limit=10&type=listen');
    if (!alive()) return;
    const rows = Array.isArray(data?.items) ? data.items.slice(0, 10) : [];
    selection.append(el('option', { value: '' }, L('Bir olay seç', 'Choose an event')));
    for (const item of rows) {
      if (!item || !validId(item.id) || events.has(item.id)) continue;
      if (isTmdb ? !(item.source === 'trakt' && item.type === 'watch') : !(['lastfm', 'listenbrainz', 'maloja', 'koito'].includes(item.source) && item.type === 'listen')) continue;
      events.set(item.id, item);
      const title = typeof item.title === 'string' ? item.title : L('Adsız etkinlik', 'Untitled activity');
      const subtitle = typeof item.subtitle === 'string' ? ` · ${item.subtitle}` : '';
      selection.append(el('option', { value: item.id }, `${item.type === 'listen' ? 'Dinleme' : 'İzleme'} · ${title}${subtitle}`));
    }
    selection.value = '';
    result.textContent = events.size ? L('Bir olay seçip “Seçili olayı zenginleştir” düğmesine bas. Bu işlem içerik bilgisini sağlayıcıya gönderir.', 'Choose an event and press “Enrich selected event”. This sends the content details to the provider.') : isTmdb ? L('Son kayıtlarda Trakt film/dizi izlemesi yok.', 'No Trakt movie/show watches in recent records.') : L('Son kayıtlarda Last.fm veya ListenBrainz dinlemesi yok.', 'No Last.fm or ListenBrainz listens in recent records.');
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
        `Metadata şu anda kullanılamıyor. ${reasonLabels[metadata.reason] ?? 'Sağlayıcı sonucu alınamadı.'}${rejected ? ` Reddedilen host: ${rejected}.` : ''}${limit ? ` ${limit}` : ''}${cached ? ' Bu sonuç önbellekten gösteriliyor; yeni istek atılmadı.' : ''}${retry ? ` ${retry}` : ''}${held ? ' Bu sonuç 15 dakika bekletilir; sonrasında otomatik tur ya da yeni bir tıklama yeniden dener.' : ''}`,
        `Metadata isn’t available right now. ${reasonLabels[metadata.reason] ?? 'The provider result couldn’t be fetched.'}${rejected ? ` Rejected host: ${rejected}.` : ''}${limit ? ` ${limit}` : ''}${cached ? ' This result is shown from the cache; no new request was sent.' : ''}${retry ? ` ${retry}` : ''}${held ? ' This result is held for 15 minutes; after that the automatic round or a new click retries.' : ''}`)));
    } else if (metadata.status === 'ready') {
      const musicResult = metadata.kind === 'music';
      preview.append(el('p', { class: 'hint' }, musicResult ? L('Müzik metadata hazır. Görsel varsa albüm kapağıdır; sanatçı fotoğrafı değildir.', 'Music metadata is ready. If there’s an image, it’s the album cover, not an artist photo.') : L('Film/dizi metadata hazır. Bölüm görseli dizi afişi olabilir.', 'Movie/show metadata is ready. An episode image may be the show poster.')));
      if (Array.isArray(metadata.genres)) preview.append(el('p', { class: 'hint' }, metadata.genres.filter(value => typeof value === 'string').join(' · ')));
    } else throw new Error('Invalid metadata status');
    if (typeof metadata.attribution === 'string') preview.append(el('p', { class: 'hint' }, metadata.attribution));
    if (metadata.status !== 'ready') return;
    if (!metadata.image) {
      preview.append(el('p', { class: 'hint' }, L('Bu sonuçta afiş veya albüm kapağı yok.', 'This result has no poster or album cover.')));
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
    preview.append(el('img', { src: blobUrl, alt: metadata.kind === 'music' ? L('Seçili dinlemenin albüm kapağı', 'Album cover of the selected listen') : L('Seçili izlemenin afişi', 'Poster of the selected watch'), width: 200 }));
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
  const controls = [load, selection, enrich, ...(isTmdb ? [save, test, remove, tmdb.input, token] : isMusic ? [save, music.input, userAgent] : [])];
  const form = provider === 'caa' ? null : el('form', { class: 'settings-form', onSubmit: event => {
    event.preventDefault();
    return run(async () => {
      // Keep the candidate in a tracked object so abort/dispose can erase it even while queued.
      const owned = isTmdb ? { tmdb_enabled: tmdb.input.checked } : { music_enabled: music.input.checked, user_agent: userAgent.value.trim() };
      if (isTmdb && token.value.trim()) owned.tmdb_token = token.value.trim();
      if (!isTmdb && !userAgentOk(owned.user_agent)) {
        error.textContent = userAgentMessage();
        error.hidden = false;
        return;
      }
      bodies.add(owned);
      wipe();
      try {
        await serialize(async () => {
          if (!alive()) return;
          const current = await request('GET', '/v1/media/config');
          if (!alive()) return;
          const body = { tmdb_enabled: current.tmdb_enabled === true, music_enabled: current.music_enabled === true, user_agent: typeof current.user_agent === 'string' ? current.user_agent : '', ...owned };
          const config = await request('PUT', '/v1/media/config', body);
          if (!alive()) return;
          update(config);
          broadcast(config);
          result.textContent = isTmdb ? L('TMDB ayarları kaydedildi.', 'TMDB settings saved.') : L('MusicBrainz ayarları kaydedildi.', 'MusicBrainz settings saved.');
        });
      } finally { delete owned.tmdb_token; bodies.delete(owned); }
    });
  } }, ...(isTmdb ? [tmdb.node,
    field('media-token', 'TMDB API Read Access Token (Bearer)', token, L('API key değil, API Read Access Token gir. Boş alan kayıtlı token’ı korur; test yalnız kaydedilmiş token’ı dener.', 'Enter the API Read Access Token, not the API key. An empty field keeps the saved token; the test only tries the saved token.')), tokenState,
    actions(save, test, remove)] : [music.node,
    field('media-user-agent', 'MusicBrainz User-Agent', userAgent, L('Boş bırakırsan kapi varsayılan User-Agent’ı gönderir (yer tutucudaki metin). Kendi iletişim bilgini yazacaksan biçim: kapi/<sürüm> (https://adres) veya kapi/<sürüm> (e-posta). Last.fm kullanıcı adını istemez.', 'Leave it empty and kapi sends its default User-Agent (the placeholder text). To use your own contact details the format is kapi/<version> (https://address) or kapi/<version> (email). It doesn’t ask for your Last.fm username.')),
    actions(save)]));
  const node = card(isTmdb ? 'TMDB' : isMusic ? 'MusicBrainz' : 'Cover Art Archive',
    el('p', {}, isTmdb ? L('Trakt film ve dizileri için afiş ve metadata.', 'Posters and metadata for Trakt movies and shows.') : isMusic ? L('Dinlemelere albüm bilgisi ekler; kapaklar Cover Art Archive üzerinden gelir.', 'Adds album details to listens; covers come from the Cover Art Archive.') : L('Albüm kapakları MusicBrainz üzerinden bulunur. Ayrı bir etkinleştirme ayarı yoktur; kapak akışı MusicBrainz ayarına bağlıdır. API anahtarı gerekmez.', 'Album covers are found through MusicBrainz. There’s no separate switch; the cover flow follows the MusicBrainz setting. No API key needed.')),
    ...(form ? [form] : [caaState]),
    el('h3', {}, isTmdb ? L('Afiş önizlemesi', 'Poster preview') : L('Albüm kapağı önizlemesi', 'Album cover preview')),
    el('p', { class: 'hint' }, L('Liste yalnız son 10 uygun olayı okur. Bu düğme elle yedek yoldur; otomatik zenginleştirme açıkken kayıtlar zaten arka planda eşleşir.', 'The list only reads the last 10 eligible events. This button is the manual fallback; with automatic enrichment on, records already match in the background.')),
    actions(load), field(`media-event-${provider}`, L('Saklanmış olay', 'Stored event'), selection), actions(enrich), error, status, result, preview);
  function dispose() {
    disposed = true;
    shell.dispose();
    controller.abort();
    wipe();
    for (const body of bodies) delete body.tmdb_token;
    bodies.clear();
    events.clear();
    clearPreview();
    closeDialog();
    updateControls();
    ctx.signal?.removeEventListener('abort', dispose);
  }
  update(initial);
  shell.wrap(node, {
    title: isTmdb ? 'TMDB' : isMusic ? 'MusicBrainz' : 'Cover Art Archive',
    description: isTmdb ? L('Film ve dizilere afiş ve içerik bilgisi ekler.', 'Adds posters and details to movies and shows.') : isMusic ? L('Müzik kayıtlarına albüm ve yayın bilgisi ekler.', 'Adds album and release details to music records.') : L('MusicBrainz eşleşmelerine albüm kapağı sağlar.', 'Provides album covers for MusicBrainz matches.'),
    enabledId: isTmdb ? 'media-tmdb' : isMusic ? 'media-music' : undefined,
    dependency: L('MusicBrainz’e bağlı', 'Tied to MusicBrainz'),
  });
  node.setAttribute('aria-busy', 'false');
  if (!alive()) dispose();
  else { updateControls(); ctx.signal?.addEventListener('abort', dispose, { once: true }); }
  return { node, dispose, statusUpdate: config => { if (provider === 'caa') update(config); } };
}
