import { L } from '../i18n.js';
import { date, stateLabel } from '../format.js';
import { el, card, button, actions, check, field, errorBox, confirmAction } from './ui.js';
import { historyField, HISTORY_RULES } from './source-card.js';

const reasons = {
  __proto__: null,
  listenbrainz_user_not_found: L('ListenBrainz kullanıcısı bulunamadı.', 'ListenBrainz user not found.'),
  listenbrainz_username_required: L('ListenBrainz kullanıcı adını gir.', 'Enter your ListenBrainz username.'),
  listenbrainz_settings_required: L('Kullanıcı adını ve iletişim bilgisi içeren User-Agent alanını doldur.', 'Fill in the username and a User-Agent with contact information.'),
  listenbrainz_user_agent_required: L('Uygulama bakımcısı iletişim bilgisi içeren User-Agent gir.', 'Enter a User-Agent with the app maintainer’s contact information.'),
  listenbrainz_invalid_user_agent: L('User-Agent biçimini kontrol et.', 'Check the User-Agent format.'),
  listenbrainz_rate_limited: L('ListenBrainz istek sınırına ulaşıldı. Otomatik olarak beklenecek.', 'ListenBrainz rate limit reached. It will wait automatically.'),
  listenbrainz_unavailable: L('ListenBrainz’e şu anda ulaşılamıyor.', 'Can’t reach ListenBrainz right now.'),
  listenbrainz_http_error: L('ListenBrainz isteği tamamlayamadı.', 'ListenBrainz couldn’t complete the request.'),
  listenbrainz_invalid_response: L('ListenBrainz yanıtı işlenemedi.', 'The ListenBrainz response couldn’t be processed.'),
  listenbrainz_backfill_pending: L('Geçmiş aktarımı sürüyor; sonraki turda devam edecek.', 'History import in progress; it continues in the next round.'),
  listenbrainz_history_limit: L('Geçmiş güvenli biçimde sayfalanamadı. Aktarım tamamlanmadı.', 'History couldn’t be paged safely. The import didn’t finish.'),
  listenbrainz_timestamp_limit: L('Aynı saniyedeki kayıtlar sayfa sınırına ulaştı. Geçmiş aktarımı tamamlanmadı.', 'Records within the same second hit the page limit. The history import didn’t finish.'),
  listenbrainz_no_listens: L('Bağlantı çalışıyor; dinleme kaydı bulunamadı.', 'The connection works; no listens found.'),
  listenbrainz_no_history: L('Bağlantı çalışıyor; dinleme kaydı bulunamadı.', 'The connection works; no listens found.'),
};
const failureText = error => ({ 400: L('Ayarları kontrol et. Last.fm açıksa önce onu kapat.', 'Check the settings. If Last.fm is on, turn it off first.'), 401: L('Oturum sona erdi. Yeniden giriş yap.', 'Your session has ended. Sign in again.'), 403: L('İşlem doğrulanamadı. Sayfayı yenile.', 'The action couldn’t be verified. Refresh the page.'), 429: L('Çok fazla deneme. Biraz bekleyip yeniden dene.', 'Too many attempts. Wait a moment and try again.'), 503: L('kapi kilitli. Yeniden giriş yap.', 'kapi is locked. Sign in again.') })[error.status] ?? L('İşlem tamamlanamadı. Yeniden dene.', 'The action couldn’t be completed. Try again.');

export async function listenbrainzCard(ctx) {
  const initial = await ctx.api('/v1/sources/listenbrainz');
  let disposed = false, busy = false;
  let closeDialog = () => {};
  const alive = () => !disposed && !ctx.signal?.aborted;
  const enabled = check('lb-enabled', L('ListenBrainz’den veri al', 'Collect data from ListenBrainz'), initial.settings.enabled);
  const username = el('input', { type: 'text', maxlength: 64, required: true, autocomplete: 'off' });
  const userAgent = el('input', { type: 'text', maxlength: 256, required: true, spellcheck: 'false' });
  const poll = el('input', { type: 'number', min: 15, max: 300, step: 1, required: true });
  const backfill = historyField('lb-backfill', HISTORY_RULES.music, { settings: initial.settings, handover: initial.status?.handover });
  const badge = el('span', { class: 'badge' });
  const status = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const result = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const error = errorBox();
  function update(current) {
    const settings = current.settings;
    enabled.input.checked = settings.enabled;
    username.value = settings.username;
    userAgent.value = settings.user_agent;
    poll.value = settings.poll_seconds;
    backfill.update({ settings, handover: current.status?.handover });
    badge.textContent = stateLabel(current.status.state);
    status.textContent = current.status.reason ? (reasons[current.status.reason] ?? L('Kaynak bağlantısı kontrol edilemedi.', 'Couldn’t check the source connection.')) : '';
  }
  update(initial);
  const controls = [];
  async function run(action, propagate = false) {
    if (!alive() || busy) return;
    busy = true;
    controls.forEach(item => { item.disabled = true; });
    error.hidden = true;
    try { await action(); }
    catch (failure) {
      if (!alive() || failure.name === 'AbortError') return;
      const message = failureText(failure);
      if (propagate) throw new Error(message);
      error.textContent = message; error.hidden = false;
    } finally {
      busy = false;
      if (alive()) controls.forEach(item => { item.disabled = false; });
    }
  }
  const candidate = () => ({ username: username.value.trim(), user_agent: userAgent.value.trim() });
  const save = el('button', { type: 'submit', class: 'primary' }, L('Ayarları kaydet', 'Save settings'));
  const test = button(L('Bağlantıyı dene', 'Test connection'), () => run(async () => {
    result.textContent = L('Bağlantı deneniyor…', 'Testing connection…');
    const response = await ctx.api('/v1/sources/listenbrainz/test', { method: 'POST', body: candidate() });
    if (!alive()) return;
    result.textContent = response.ok && response.has_history ? L(`Çalışıyor · son dinleme: ${date(response.latest_at)}`, `Working · last listen: ${date(response.latest_at)}`) : response.ok ? L('ListenBrainz bağlantısı çalışıyor; henüz dinleme kaydı yok.', 'The ListenBrainz connection works; no listens yet.') : (reasons[response.reason] ?? L('Bağlantı kontrol edilemedi.', 'Couldn’t check the connection.'));
  }));
  const remove = button(L('kapi’deki ListenBrainz verisini sil', 'Delete ListenBrainz data in kapi'), () => {
    if (!alive() || busy) return;
    closeDialog = confirmAction({ title: L('ListenBrainz verisi silinsin mi?', 'Delete ListenBrainz data?'), description: L('Yalnız kapi’deki ListenBrainz dinlemeleri ve toplama ilerlemesi kaldırılır. ListenBrainz hesabındaki kayıtlar korunur.', 'Only the ListenBrainz listens and collection progress in kapi are removed. Records in your ListenBrainz account are kept.'), label: L('Veriyi sil', 'Delete data'), notify: ctx.notify, action: () => run(async () => {
      await ctx.api('/v1/sources/listenbrainz/data', { method: 'DELETE' });
      if (alive()) { ctx.notify(L('kapi’deki ListenBrainz verisi silindi.', 'ListenBrainz data in kapi deleted.')); ctx.refreshOverview(); }
    }, true) });
  }, 'danger-outline');
  controls.push(save, test, remove, enabled.input, username, userAgent, poll, backfill.select, backfill.days);
  const form = el('form', { class: 'settings-form', onSubmit: event => {
    event.preventDefault();
    return run(async () => {
      const current = await ctx.api('/v1/sources/listenbrainz', { method: 'PUT', body: { ...candidate(), enabled: enabled.input.checked, poll_seconds: Number(poll.value), ...backfill.body() } });
      if (!alive()) return;
      update(current); result.textContent = L('Ayarlar kaydedildi.', 'Settings saved.'); ctx.refreshOverview();
    });
  } }, enabled.node,
  field('lb-user', L('ListenBrainz kullanıcı adı', 'ListenBrainz username'), username, L('MusicBrainz / ListenBrainz kullanıcı adın. Dinleme okumak için API token gerekmez.', 'Your MusicBrainz / ListenBrainz username. No API token is needed to read listens.')),
  field('lb-agent', L('Uygulama User-Agent', 'App User-Agent'), userAgent, L('Örnek biçim: kapi/0.0.1 (bakimci@alan.adi). Uygulama bakımcısının iletişim e-postasını veya HTTPS iletişim adresini kullan.', 'Example: kapi/0.0.1 (maintainer@example.org). Use the app maintainer’s contact email or an HTTPS contact address.')),
  el('div', { class: 'split form-split' }, field('lb-poll', L('Yoklama aralığı (saniye)', 'Polling interval (seconds)'), poll, L('15–300 saniye. Varsayılan: 30.', '15–300 seconds. Default: 30.')), backfill.node),
  error, actions(save, test), result);
  function dispose() { disposed = true; closeDialog(); controls.forEach(item => { item.disabled = true; }); ctx.signal?.removeEventListener('abort', dispose); }
  ctx.signal?.addEventListener('abort', dispose, { once: true });
  if (!alive()) dispose();
  return { node: card('ListenBrainz', el('div', { class: 'section-meta' }, el('span', { class: 'eyebrow' }, L('Müzik', 'Music')), badge),
    el('p', {}, L('Last.fm yerine kullanabilirsin. Açarken başka bir müzik kaynağı açıksa geçiş yapılır; aynı anda yalnız biri etkin olabilir. Eski dinlemeler korunur. Geçmiş aktarım aralıkları örtüşürse eski kaynakla aynı dinlemeler iki kez sayılabilir.', 'You can use it instead of Last.fm. If another music source is on when you turn it on, it switches over; only one can be active at a time. Old listens are kept. If history import ranges overlap, the same listens from the old source may be counted twice.')),
    el('p', { class: 'hint' }, L('Dinlemeler ve anlık şarkı yalnız okunur. ListenBrainz’e scrobble veya değişiklik gönderilmez. Parçanın uzunluğu, dinlediğin süre olarak hesaplanmaz.', 'Listens and the current track are only read. Nothing is scrobbled or changed on ListenBrainz. A track’s length isn’t counted as listening time.')), status, form, actions(remove)), dispose };
}
