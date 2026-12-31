import { L, locale } from '../i18n.js';
import { superproductivityCard } from './superproductivity.js';
import { traktCard } from './trakt.js';
import { jellyfinCard } from './jellyfin.js';
import { date, stateLabel } from '../format.js';
import { lastfmCard } from './lastfm.js';
import { listenbrainzCard } from './listenbrainz.js';
import { malojaCard, koitoCard } from './selfhosted.js';
import { steamCard } from './steam.js';
import { retroachievementsCard } from './retroachievements.js';
import { heroicCard, lutrisCard } from './local-games.js';
import { gameScrobbleCard } from './game-scrobble.js';
import { hardcoverCard } from './hardcover.js';
import { connectionTest } from './connection-test.js';
import { sourceCardContext, HISTORY_RULES } from './source-card.js';
import { el, text, card, button, actions, check, field, errorBox, submit, confirmAction, sourceEntries, serverLockNote, more } from './ui.js';
import { reasonText, knownReason } from './reasons.js';

// Kendi sunucunu gerektiren kaynakların kapalı kart satırında rozet.
const ownChip = L('Kendi sunucun gerekir', 'Needs your own server');

export async function sourcesView(ctx) {
  const root = ctx;
  // Sunucu rolünde (VDS) bu makinede ActivityWatch ve Super Productivity çalışmaz: kartları hiç gösterilmez.
  const server = root.role === 'server';
  const shells = [];
  const aw = sourceCardContext(root, { name: 'activitywatch', history: HISTORY_RULES.activitywatch });
  shells.push(aw);
  ctx = aw.ctx;
  const node = el('div', { class: 'page sources-page' });
  const list = await ctx.api('/v1/sources');
  const sources = sourceEntries(list);
  const response = await ctx.api('/v1/sources/activitywatch');
  const nested = response?.settings ?? response?.activitywatch?.settings ?? response?.config ?? response;
  if (!nested || typeof nested !== 'object' || Array.isArray(nested)) throw new Error(L('Kaynak ayarları okunamadı. Yeniden dene.', 'Source settings couldn’t be read. Try again.'));
  // Unknown settings are preserved on PUT; status metadata is never sent as settings.
  const settings = { ...nested };
  if (nested === response) { delete settings.status; delete settings.name; delete settings.state; delete settings.watchers; }
  const status = response?.status ?? response?.activitywatch?.status ?? sources.find(item => item.name === 'activitywatch') ?? {};
  const initialEnabled = settings.enabled ?? status.enabled ?? false;
  const base = el('input', { type: 'text', value: text(settings.base_url, '') });
  const enabled = check('aw-enabled', L('ActivityWatch’tan veri al', 'Collect data from ActivityWatch'), initialEnabled, L('Kapatmak yalnız kapi’nin okumasını durdurur. ActivityWatch kendi veritabanına kaydetmeye devam eder.', 'Turning it off only stops kapi from reading. ActivityWatch keeps recording to its own database.'));
  const poll = el('input', { type: 'number', min: 2, max: 60, step: 1, required: true, value: settings.poll_seconds ?? 5, inputmode: 'numeric' });
  const listener = check('aw-hyprland', L('Hyprland dinleyicisini kullan', 'Use the Hyprland listener'), settings.hyprland_listener ?? true, L('Soket varsa pencere değişikliklerini daha hızlı algılar; yoksa yoklama sürer.', 'If the socket exists, window changes are detected faster; otherwise polling continues.'));
  delete settings.backfill_days_on_first_enable;
  const browsers = el('textarea', { rows: 4, spellcheck: 'false' });
  browsers.value = Array.isArray(settings.browser_apps) ? settings.browser_apps.join('\n') : '';
  const error = errorBox();
  const badge = el('span', { class: 'badge' }, stateLabel(status.state ?? status.status?.state));
  const saved = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const save = el('button', { type: 'submit', class: 'primary' }, L('Ayarları kaydet', 'Save settings'));
  const test = connectionTest(ctx, 'activitywatch', () => base.value ? { base_url: base.value } : {}, result => {
    if (!result.ok) return knownReason(result.reason) ?? L('Bağlantı kontrol edilemedi.', 'Couldn’t check the connection.');
    const mark = name => result.watchers?.[name] ? '✓' : '✗';
    return L(`ActivityWatch çalışıyor · pencere ${mark('window')} AFK ${mark('afk')} web ${mark('web')}`, `ActivityWatch is working · window ${mark('window')} AFK ${mark('afk')} web ${mark('web')}`);
  });
  const form = el('form', { class: 'settings-form', onSubmit: event => {
    event.preventDefault();
    submit(save, error, async () => {
      const full = { ...settings, base_url: base.value, enabled: enabled.input.checked, poll_seconds: Number(poll.value), hyprland_listener: listener.input.checked, browser_apps: browsers.value.split(/[\n,]+/).map(value => value.trim()).filter(Boolean) };
      await ctx.api('/v1/sources/activitywatch', { method: 'PUT', body: full });
      // Read back one-time backfill consumption and any server normalization.
      const current = await ctx.api('/v1/sources/activitywatch');
      const fresh = current?.settings ?? current?.activitywatch?.settings ?? current?.config;
      Object.assign(settings, full, fresh && typeof fresh === 'object' ? fresh : {});
      enabled.input.checked = Boolean(settings.enabled);
      base.value = settings.base_url;
      poll.value = settings.poll_seconds;
      listener.input.checked = Boolean(settings.hyprland_listener);
      saved.textContent = L('Ayarlar kaydedildi.', 'Settings saved.');
      badge.textContent = stateLabel(current?.status?.state ?? current?.activitywatch?.status?.state);
      ctx.refreshOverview();
    });
  } }, enabled.node, more(L('Gelişmiş ayarlar', 'Advanced settings'), field('aw-poll', L('Yoklama aralığı (saniye)', 'Polling interval (seconds)'), poll, L('2–60 saniye. Varsayılan: 5 saniye.', '2–60 seconds. Default: 5 seconds.')), listener.node, field('aw-browsers', L('Tarayıcı uygulama adları', 'Browser app names'), browsers, L('Her satıra bir uygulama adı yaz. Virgülle de ayırabilirsin.', 'Write one app name per line. You can also separate them with commas.')), field('aw-base', L('ActivityWatch adresi', 'ActivityWatch address'), base, L('Yalnız bu bilgisayardaki loopback adresleri kabul edilir.', 'Only loopback addresses on this computer are accepted.'))), error, actions(save, test.button), test.result, saved);
  const awCard = card('ActivityWatch', el('div', { class: 'section-meta' }, el('span', { class: 'eyebrow' }, L('Bilgisayar / Firefox', 'Computer / Firefox')), badge), el('p', {}, L('Uygulama adı + süre ve Firefox domaini + süre, saatlik toplamlar halinde saklanır. Pencere başlığı ve tam URL saklanmaz.', 'App name + time and Firefox domain + time are stored as hourly totals. Window titles and full URLs aren’t stored.')), el('p', { class: 'hint' }, L('Firefox süreleri yalnız sekme etkin, tarayıcı odakta ve AFK değilken sayılır. AW’nin kendi veritabanı başlık ve URL tutabilir; sorgulama sırasında bunlar kapi belleğinden geçici olarak geçer.', 'Firefox time only counts while the tab is active, the browser is focused and you aren’t AFK. AW’s own database may keep titles and URLs; during queries they pass through kapi’s memory temporarily.')), form);
  let closeDialog = () => {};
  const remove = button(L('kapi’deki ActivityWatch verisini sil', 'Delete ActivityWatch data in kapi'), () => {
    closeDialog = confirmAction({ title: L('ActivityWatch verisi silinsin mi?', 'Delete ActivityWatch data?'), description: L('kapi’deki ActivityWatch kullanım toplamları ve toplama ilerlemesi silinir. ActivityWatch’ın kendi verisi silinmez. Kaynak açıksa yeni veriler gelmeye devam eder.', 'ActivityWatch usage totals and collection progress in kapi are deleted. ActivityWatch’s own data isn’t deleted. If the source is on, new data keeps coming in.'), label: L('Veriyi sil', 'Delete data'), notify: ctx.notify, action: async () => {
      const result = await ctx.api('/v1/sources/activitywatch/data', { method: 'DELETE' });
      ctx.notify(L(`${Number.isFinite(result?.deleted) ? result.deleted : 'İlgili'} kayıt silindi.`, `${Number.isFinite(result?.deleted) ? result.deleted : 'The related'} records deleted.`));
      ctx.refreshOverview();
    } });
  }, 'danger-outline');
  const cards = [];
  const need = (key, focus, message, reasons = []) => ({ key, focus, message, reasons });
  const askUser = L('Önce kullanıcı adını gir ve “Ayarları kaydet”e bas.', 'First enter the username and press “Save settings”.');
  const askKey = L('Önce API anahtarını gir ve “Ayarları kaydet”e bas.', 'First enter the API key and press “Save settings”.');
  const askUrl = L('Önce sunucu adresini gir ve “Ayarları kaydet”e bas.', 'First enter the server address and press “Save settings”.');
  const REQUIRED = {
    lastfm: [need('username', 'lf-user', askUser, ['lastfm_username_required']), need('api_key_set', 'lf-key', askKey)],
    listenbrainz: [need('username', 'lb-user', askUser, ['listenbrainz_username_required'])],
    maloja: [need('base_url', 'ml-url', askUrl, ['selfhosted_url_required'])],
    koito: [need('base_url', 'ko-url', askUrl, ['selfhosted_url_required'])],
    steam: [need('api_key_set', 'steam-key', askKey), need('steamid64_set', 'steam-id', L('Önce SteamID64 değerini gir ve “Ayarları kaydet”e bas.', 'First enter the SteamID64 and press “Save settings”.'))],
    retroachievements: [need('username', 'ra-user', askUser, ['retroachievements_username_required']), need('api_key_set', 'ra-key', askKey)],
    hardcover: [need('token_set', 'hc-token', L('Önce Hardcover token’ını gir ve “Ayarları kaydet”e bas.', 'First enter the Hardcover token and press “Save settings”.'))],
    jellyfin: [
      need('base_url', 'jf-url', askUrl, ['jellyfin_settings_required']),
      need('user_id', 'jf-user-id', L('Önce kullanıcı kimliğini gir ve “Ayarları kaydet”e bas.', 'First enter the user ID and press “Save settings”.'), ['jellyfin_settings_required']),
    ],
  };
  const views = [];
  const byName = {};
  const HISTORY = { lastfm: HISTORY_RULES.music, listenbrainz: HISTORY_RULES.music, maloja: HISTORY_RULES.music, koito: HISTORY_RULES.music, trakt: HISTORY_RULES.trakt };
  async function build(name, enabledId, title, description, factory, notice, chip) {
    const shell = sourceCardContext(root, { name, history: HISTORY[name], required: REQUIRED[name] });
    shells.push(shell);
    const view = await factory(shell.ctx);
    views.push(view);
    const wrapped = shell.wrap(view.node, { title, description, enabledId, notice, chip });
    byName[name] = wrapped;
    cards.push(wrapped);
    return view;
  }
  await build('lastfm', 'lf-enabled', 'Last.fm', L('Dinleme geçmişini ve o an çalan şarkıyı alır.', 'Fetches your listening history and the current track.'), lastfmCard, { text: L('1 Aralık 2026’dan beri Last.fm Pro üyeliği gerekir; ücretsiz seçenek: ListenBrainz.', 'Since 1 December 2026 a Last.fm Pro subscription is required; the free option is ListenBrainz.'), detail: L('1 Aralık 2026’dan beri Last.fm API’si veri çekmek için Last.fm Pro üyeliği istiyor: anahtarın sahibi olan hesap Pro değilse dinleme geçmişi ve anlık şarkı alınamaz. Scrobble göndermek ücretsiz hesapta da çalışır ama kapi buradan veri okuduğu için Pro gerekir. Pro’n yoksa ücretsiz alternatif olarak ListenBrainz kartını kullanabilirsin.', 'Since 1 December 2026 the Last.fm API requires a Last.fm Pro subscription to fetch data: if the account that owns the key isn’t Pro, listening history and the current track can’t be fetched. Sending scrobbles still works on a free account, but kapi reads data here, so Pro is required. Without Pro you can use the ListenBrainz card as a free alternative.') });
  if (sources.some(item => item.name === 'listenbrainz')) await build('listenbrainz', 'lb-enabled', 'ListenBrainz', L('Last.fm alternatifi; dinlemelerini ve anlık şarkıyı alır.', 'A Last.fm alternative; fetches your listens and the current track.'), listenbrainzCard);
  if (sources.some(item => item.name === 'maloja')) await build('maloja', 'ml-enabled', 'Maloja', L('Kendi Maloja sunucundaki dinleme geçmişini alır.', 'Fetches the listening history on your own Maloja server.'), malojaCard, null, ownChip);
  if (sources.some(item => item.name === 'koito')) await build('koito', 'ko-enabled', 'Koito', L('Kendi Koito sunucundaki dinleme geçmişini ve anlık şarkıyı alır.', 'Fetches the listening history and current track on your own Koito server.'), koitoCard, null, ownChip);
  if (sources.some(item => item.name === 'steam')) await build('steam', 'steam-enabled', 'Steam', L('Oyunlarını, oynama sürelerini ve başarımlarını alır.', 'Fetches your games, play time and achievements.'), steamCard);
  if (sources.some(item => item.name === 'retroachievements')) await build('retroachievements', 'ra-enabled', 'RetroAchievements', L('Son oynanan retro oyunları ve kazandığın başarımları alır.', 'Fetches recently played retro games and earned achievements.'), retroachievementsCard);
  if (!server && sources.some(item => item.name === 'heroic')) await build('heroic', 'heroic-enabled', 'Heroic', L('Yerel Heroic oyun sürelerini salt okunur alır.', 'Reads local Heroic game play time read-only.'), heroicCard);
  if (!server && sources.some(item => item.name === 'lutris')) await build('lutris', 'lutris-enabled', 'Lutris', L('Yerel Lutris oyun sürelerini (Steam hariç) salt okunur alır.', 'Reads local Lutris game play time (excluding Steam) read-only.'), lutrisCard);
  if (sources.some(item => item.name === 'game_scrobble')) await build('game_scrobble', 'gs-enabled', L('Oyun scrobble', 'Game scrobble'), L('Harici başlatıcılardan ve kapi game-wrap’ten oyun oturumlarını alır.', 'Accepts game sessions from external launchers and kapi game-wrap.'), gameScrobbleCard);
  if (sources.some(item => item.name === 'hardcover')) await build('hardcover', 'hc-enabled', 'Hardcover', L('Kitaplarını, okuma durumlarını ve bitirmelerini alır.', 'Fetches your books, reading statuses and finishes.'), hardcoverCard);
  if (sources.some(item => item.name === 'trakt')) await build('trakt', 'trakt-enabled', 'Trakt', L('Dizi ve film izlemelerini, ilerlemeyi ve puanları alır.', 'Fetches your show and movie watches, progress and ratings.'), traktCard);
  if (sources.some(item => item.name === 'jellyfin')) {
    await build('jellyfin', 'jf-enabled', 'Jellyfin', L('Kendi Jellyfin sunucundaki izleme ve dinleme geçmişini alır.', 'Fetches watching and listening history from your own Jellyfin server.'), jellyfinCard, null, ownChip);
    byName.jellyfin?.setAttribute?.('data-source', 'watch');
  }
  let media;
  try {
    if (!server && sources.some(item => item.name === 'superproductivity')) await build('superproductivity', 'sp-enabled', 'Super Productivity', L('Görevlerini ve günlük çalışma sürelerini alır.', 'Fetches your tasks and daily work time.'), superproductivityCard);
    const { mediaCards } = await import('./media.js');
    media = await mediaCards(root);
    views.push(media);
  } catch (error) {
    shells.forEach(shell => shell.dispose());
    views.forEach(view => view?.dispose?.());
    throw error;
  }
  if (status.reason) awCard.append(el('p', { class: 'hint' }, reasonText(status.reason)));
  awCard.append(el('div', { class: 'danger-zone' }, el('h4', {}, L('Kayıtlı veriyi sil', 'Delete stored data')), el('p', {}, L('Bu işlem yalnız kapi’deki ActivityWatch verisini kaldırır; geri alınamaz.', 'This only removes the ActivityWatch data in kapi; it can’t be undone.')), remove));
  byName.activitywatch = aw.wrap(awCard, { title: 'ActivityWatch', description: L('Uygulama ve tarayıcı kullanım sürelerini alır.', 'Fetches app and browser usage time.'), enabledId: 'aw-enabled' });
  // Optional fault-tolerant operational health snapshots; older mocks/backends may omit this route.
  let healthEntries = [];
  try {
    const healthResp = await root.api('/v1/sources/health');
    if (Array.isArray(healthResp?.sources)) healthEntries = healthResp.sources;
  } catch {
    // Silently skip when /v1/sources/health is unavailable.
  }
  for (const entry of healthEntries) {
    const sourceName = entry?.source ?? entry?.name;
    const targetCard = typeof sourceName === 'string' ? byName[sourceName] : null;
    if (!targetCard) continue;
    const authHalted = Boolean(entry.auth_halted);
    const failuresRaw = Number(entry.consecutive_failures ?? entry.consecutive_errors ?? 0);
    const failures = Number.isFinite(failuresRaw) && failuresRaw > 0 ? Math.floor(failuresRaw) : 0;
    const retryRaw = Number(entry.retry_after ?? entry.retry_after_s);
    const retryAfter = Number.isFinite(retryRaw) && retryRaw > 0 ? Math.round(retryRaw) : null;
    const nextPollInRaw = Number(entry.next_poll_in_s);
    const nextPollIn = entry.next_poll_in_s != null && Number.isFinite(nextPollInRaw) && nextPollInRaw >= 0 ? Math.round(nextPollInRaw) : null;
    const nextPollAt = typeof entry.next_poll_at === 'string' && entry.next_poll_at ? entry.next_poll_at : null;
    if (!authHalted && failures === 0 && retryAfter === null && nextPollIn === null && nextPollAt === null) continue;
    const parts = [];
    if (authHalted) parts.push(el('span', { class: 'badge bad' }, L('Kimlik doğrulama durduruldu', 'Auth halted')));
    if (failures > 0) parts.push(el('span', { class: 'badge warn' }, L(`${failures} ardışık hata`, `${failures} consecutive errors`)));
    if (retryAfter !== null) parts.push(el('span', { class: 'hint' }, L(`Yeniden deneme: ${retryAfter} sn`, `Retry in: ${retryAfter}s`)));
    else if (nextPollAt !== null) parts.push(el('span', { class: 'hint' }, L(`Sonraki yoklama: ${date(nextPollAt)}`, `Next poll: ${date(nextPollAt)}`)));
    else if (nextPollIn !== null) parts.push(el('span', { class: 'hint' }, L(`Sonraki yoklama: ${nextPollIn} sn`, `Next poll: ${nextPollIn}s`)));
    if ((authHalted || failures > 0) && typeof entry.last_reason === 'string' && entry.last_reason) {
      parts.push(el('span', { class: 'hint' }, reasonText(entry.last_reason)));
    }
    const strip = el('div', { class: 'source-card-health', role: 'status' }, ...parts);
    const bodyNode = Array.from(targetCard.children ?? []).find(child => child.className === 'source-card-body');
    if (bodyNode && typeof targetCard.insertBefore === 'function') targetCard.insertBefore(strip, bodyNode);
    else targetCard.append(strip);
  }
  // Kategoriye göre gruplar; boş grup gizlenir. Zenginleştirme kartlarının rengi `enrich`.
  media.nodes.forEach(item => { if (!item.getAttribute?.('data-source')) item.setAttribute('data-source', 'enrich'); });
  const groupDefs = [
    [L('Müzik', 'Music'), ['listenbrainz', 'maloja', 'koito', 'lastfm'].map(name => byName[name])],
    [L('Dizi ve film', 'Shows and movies'), [byName.trakt, byName.jellyfin]],
    [L('Oyun', 'Games'), [byName.steam, byName.retroachievements, byName.heroic, byName.lutris, byName.game_scrobble]],
    [L('Kitap', 'Books'), [byName.hardcover]],
    [L('Kullanım ve çalışma', 'Usage and work'), server ? [] : [byName.activitywatch, byName.superproductivity]],
    [L('Zenginleştirme', 'Enrichment'), media.nodes],
  ].map(([title, items]) => ({ title, items: items.filter(Boolean) })).filter(group => group.items.length);
  const all = groupDefs.flatMap(group => group.items);
  const sourceCards = all.filter(item => item.className.split(' ').includes('source-card'));
  const groups = groupDefs.map(group => {
    const id = `source-group-${groupDefs.indexOf(group)}`;
    return { ...group, node: el('section', { class: 'source-group', 'aria-labelledby': id }, el('h2', { class: 'source-group-title', id }, group.title), el('div', { class: 'source-list' }, ...group.items)) };
  });
  const groupsBox = el('div', { class: 'source-groups' }, ...groups.map(group => group.node));
  let filter = 'all';
  const summary = el('p', { class: 'sources-summary', role: 'status' });
  const search = el('input', { type: 'search', class: 'source-search', placeholder: L('Kaynak ara…', 'Search sources…'), 'aria-label': L('Kaynak ara', 'Search sources'), autocomplete: 'off' });
  const empty = el('p', { class: 'empty', role: 'status', hidden: true }, L('Eşleşen kaynak yok.', 'No matching source.'));
  const chips = [['all', L('Tümü', 'All')], ['on', L('Açık', 'On')], ['off', L('Kapalı', 'Off')]].map(([value, label]) => el('button', { type: 'button', 'aria-pressed': String(value === filter), onClick: () => { filter = value; apply(); } }, label));
  const fold = value => String(value ?? '').toLocaleLowerCase(locale());
  function apply() {
    const active = sourceCards.filter(item => item.getAttribute?.('data-enabled') === 'true').length;
    const count = L(`${active} kaynak aktif · Toplam ${sourceCards.length} kaynak`, `${active} sources active · ${sourceCards.length} total sources`);
    if (summary.textContent !== count) summary.textContent = count;
    const term = fold(search.value).trim();
    let visible = 0;
    for (const item of all) {
      const enabled = item.getAttribute?.('data-enabled');
      const match = (!term || fold(item.querySelector?.('.source-card-name')?.textContent).includes(term) || fold(item.querySelector?.('.source-card-description')?.textContent).includes(term) || fold(item.getAttribute?.('data-keywords')).includes(term))
        && (filter === 'all' || (filter === 'on') === (enabled === 'true'));
      item.hidden = !match;
      if (match) visible++;
    }
    empty.hidden = visible > 0;
    for (const group of groups) group.node.hidden = group.items.every(item => item.hidden);
    chips.forEach((chip, position) => chip.setAttribute('aria-pressed', String(['all', 'on', 'off'][position] === filter)));
  }
  search.addEventListener('input', apply);
  const toolbar = el('div', { class: 'source-toolbar' }, search, el('div', { class: 'segmented', role: 'group', 'aria-label': L('Durum filtresi', 'Status filter') }, ...chips));
  const hero = el('header', { class: 'sources-hero' },
    el('div', { class: 'hero-copy' },
      el('h1', { tabindex: '-1' }, L('Kişisel Kasa ve Veri Kaynakları', 'Personal Vault & Data Sources')),
      summary),
    toolbar);
  node.append(hero, ...(sources.some(item => item.server_role_disabled === true) ? [serverLockNote()] : []), groupsBox, empty);
  const originalDispose = () => { shells.forEach(shell => shell.dispose()); closeDialog(); views.forEach(view => view?.dispose?.()); };
  groupsBox.addEventListener('sourcestate', apply);
  apply();
  return { node, dispose: originalDispose, update: state => shells.forEach(shell => shell.update(state?.status)) };
}
