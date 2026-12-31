import { L } from '../i18n.js';
import { date } from '../format.js';
import { ApiError } from '../api.js';
import { el, errorBox, showDialog, button, actions } from './ui.js';
import { ownershipControls, ownerPhrase } from './ownership.js';
import { fieldReasonText, reasonText } from './reasons.js';

// ---- Tek kullanımlık geçmiş çekme (K17): backfill_on_first_enable + backfill_days -----------------
// Yalnız kaynak açılırken pencerede sorulur (historyPrompt); ayar formlarında ayrıca sorulmaz (3 Aralık 2026).
export const MUSIC_SOURCES = ['lastfm', 'listenbrainz', 'maloja', 'koito', 'scrobble'];
const MUSIC_TITLES = { lastfm: 'Last.fm', listenbrainz: 'ListenBrainz', maloja: 'Maloja', koito: 'Koito' };
export const musicTitle = name => name === 'scrobble' ? L('kapi scrobble ucu', 'the kapi scrobble endpoint') : (MUSIC_TITLES[name] ?? name);
/** Kaynağın kabul ettiği kipler (backend `backfill::Rules` ile aynı). */
export const HISTORY_RULES = {
  music: { all: true, previous: true, max: 36500 },
  trakt: { all: true, previous: false, max: 36500 },
  // ActivityWatch: yalnız “Bundan sonrası” ve “Hepsi” sorulur (en eski kayıt = en eski kova `created`); `days` sunucuda kalır.
  activitywatch: { all: true, previous: false, days: false, max: 90 },
};
const historyModes = (rules, handover) => [rules.all && 'all', rules.previous && handover && 'previous_source', rules.days !== false && 'days', 'none'].filter(Boolean);
const modeLabel = (mode, rules = {}) => mode === 'none' && rules.days === false ? L('Bundan sonrası', 'From now on') : ({ all: L('Hepsi', 'All'), previous_source: L('Önceki kaynağın son dinlemesinden devam', 'Continue from the previous source’s last listen'), days: L('Son N gün', 'Last N days'), none: L('Çekme', 'Don’t fetch') })[mode];
const handoverText = handover => L(`${musicTitle(handover.source)} son dinlemesi: ${date(handover.last_event_at)}. Sonrası çekilir.`, `Last listen on ${musicTitle(handover.source)}: ${date(handover.last_event_at)}. Everything after it is fetched.`);
const validHandover = value => value && typeof value === 'object' && typeof value.source === 'string' ? value : null;
export const backfillPending = reason => typeof reason === 'string' && reason.endsWith('_backfill_pending');

function historyBody(mode, daysInput, rules) {
  if (mode !== 'days') return { backfill_on_first_enable: mode };
  const count = Number(daysInput.value);
  if (!Number.isInteger(count) || count < 1 || count > rules.max) throw new Error(L(`Gün sayısı 1–${rules.max} arasında olmalı.`, `The number of days must be between 1 and ${rules.max}.`));
  return { backfill_on_first_enable: 'days', backfill_days: count };
}

/**
 * Kaynak açılırken sorulur: "Eski geçmiş çekilsin mi?". Seçilen alanları (ve geçişte
 * `replace_music_source`) döndürür; vazgeçilirse `null`.
 */
export function historyPrompt({ name, title, rules, handover, replacing = null, collected = false, notify }) {
  handover = validHandover(handover);
  const modes = historyModes(rules, handover);
  const fallback = rules.days === false ? 'none' : rules.all ? 'all' : 'days';
  const initial = replacing && handover && modes.includes('previous_source') ? 'previous_source' : collected ? 'none' : fallback;
  return new Promise(resolve => {
    let result = null;
    const dialog = el('dialog', { class: 'confirm-dialog history-dialog', 'aria-labelledby': `${name}-history-title`, 'aria-describedby': `${name}-history-description` });
    const days = el('input', { type: 'number', min: 1, max: rules.max, step: 1, inputmode: 'numeric', value: rules.all ? 30 : rules.max, 'aria-label': L('Gün sayısı', 'Number of days') });
    const error = errorBox();
    const hints = {
      all: rules.days === false ? L('ActivityWatch’ta ne kadar geçmiş varsa hepsi; saat saat arka planda birkaç turda biter. Canlı toplama durmaz.', 'Everything ActivityWatch has; it is collected hour by hour in the background over many rounds. Live collection keeps running.') : rules.all ? L('Kaynağın verebildiği en eski kayda kadar. Büyük geçmiş arka planda birkaç turda biter.', 'Back to the oldest record the source can give. A large history finishes in the background over a few rounds.') : null,
      previous_source: handover ? handoverText(handover) : null,
      none: L('Yalnız bundan sonraki kayıtlar gelir.', 'Only records from now on come in.'),
    };
    if (handover && !replacing && rules.all) hints.all += L(' Önceki kaynakla örtüşen dinlemeler iki kez sayılabilir.', ' Listens that overlap with the previous source may be counted twice.');
    const radios = [];
    const options = modes.map(mode => {
      const radio = el('input', { type: 'radio', name: `${name}-history`, id: `${name}-history-${mode}`, value: mode, checked: mode === initial });
      radios.push(radio);
      const hint = hints[mode] ? el('span', { class: 'hint' }, hints[mode]) : null;
      const extra = mode === 'days' ? el('span', { class: 'history-days' }, days, el('span', {}, L('gün', 'days'))) : null;
      return el('label', { class: 'history-option', for: radio.id }, radio, el('span', { class: 'history-option-text' }, el('span', { class: 'history-option-label' }, modeLabel(mode, rules)), hint, extra));
    });
    days.addEventListener('focus', () => { const radio = radios.find(item => item.value === 'days'); if (radio) radio.checked = true; });
    const warning = replacing ? el('p', { class: 'history-warning', role: 'note' }, handover
      ? L(`${musicTitle(replacing)} kapanacak; “Hepsi” seçersen örtüşen dinlemeler iki kez sayılabilir.`, `${musicTitle(replacing)} will be turned off; if you choose “All”, overlapping listens may be counted twice.`)
      : L(`${musicTitle(replacing)} kapanacak; aynı anda yalnız bir müzik kaynağı açık olabilir.`, `${musicTitle(replacing)} will be turned off; only one music source can be on at a time.`)) : null;
    const cancel = button(L('Vazgeç', 'Cancel'), () => dialog.close());
    const accept = button(replacing ? L('Geçişi yap', 'Switch') : L('Aç', 'Turn on'), () => {
      const mode = radios.find(item => item.checked)?.value ?? 'none';
      try { result = historyBody(mode, days, rules); }
      catch (failure) { error.textContent = failure.message; error.hidden = false; days.focus(); return; }
      if (replacing) result.replace_music_source = true;
      dialog.close();
    }, 'primary');
    accept.autofocus = true;
    dialog.append(...[
      el('h2', { id: `${name}-history-title` }, L('Eski geçmiş çekilsin mi?', 'Fetch past history?')),
      el('p', { id: `${name}-history-description` }, L(`${title} açılıyor. İstersen geçmiş kayıtları bir kez çekebilirim; sonra yalnız yeni kayıtlar gelir.`, `${title} is turning on. Past records can be fetched once; after that only new records come in.`)),
      warning,
      el('div', { class: 'history-options', role: 'radiogroup', 'aria-label': L('Geçmiş seçimi', 'History choice') }, ...options),
      error, actions(cancel, accept)].filter(Boolean));
    showDialog(dialog, notify ?? (() => {}), () => resolve(result));
  });
}

// Açık kart kabukları: müzik geçişinde kapanan kaynağın kartı da güncellensin.
const liveShells = new Map();

const descendants = node => [node, ...Array.from(node.children ?? []).flatMap(descendants)];
const attr = (node, name) => node.getAttribute?.(name) ?? node.attrs?.[name] ?? node.attributes?.[name];
const tag = node => (node.tagName ?? node.tag ?? '').toLowerCase();

/**
 * Kart anahtarı açılırken oluşan hatanın kullanıcı metni. Öncelik: `userMessage`, sunucunun bilinen
 * `reason` kodu (400), `ApiError` mesajı (api.js 401/403/429/503/409 ve sunucu `detail` metnini
 * zaten düz Türkçeye çevirir). Ham/yabancı hata metni ve genel "geçersiz istek" gösterilmez.
 */
export function switchFailureText(error) {
  if (typeof error?.userMessage === 'string') return error.userMessage;
  const known = error?.status === 400 ? fieldReasonText(error.reason) : null;
  if (known) return known;
  const generic = L('Değişiklik doğrulanamadı. Ayarları kontrol edip yeniden dene.', 'The change couldn’t be verified. Check the settings and try again.');
  if (!(error instanceof ApiError) || typeof error.message !== 'string' || !error.message) return generic;
  if (error.status === 400 && !error.reason) return generic;
  return error.message;
}
const filled = value => value === true || (typeof value === 'string' && value.trim() !== '');

// Servis → kaynak rengi (görsel vurgu; davranışı etkilemez).
const ICON_PATHS = {
  music: 'M9 18V6l10-2v12M9 18a3 3 0 1 1-3-3 3 3 0 0 1 3 3zM19 16a3 3 0 1 1-3-3 3 3 0 0 1 3 3z',
  watch: 'M3 6h18v12H3zM9 21h6',
  games: 'M6 9h12a3 3 0 0 1 3 3v3a2 2 0 0 1-3.5 1.3L16 15H8l-1.5 1.3A2 2 0 0 1 3 15v-3a3 3 0 0 1 3-3zM8 11v3M6.5 12.5h3',
  books: 'M5 4h10a3 3 0 0 1 3 3v13H8a3 3 0 0 1-3-3zM8 17h10',
  usage: 'M5 20V10M12 20V4M19 20v-7',
  work: 'M5 12l4 4 10-10',
  enrich: 'M12 3l2 6 6 2-6 2-2 6-2-6-6-2 6-2z',
};
// Dekoratif kaynak simgesi (ekran okuyucuya düşmez). SVG desteği yoksa boş rozet kalır.
function sourceIcon(kind) {
  const badge = el('span', { class: 'source-card-icon', 'aria-hidden': 'true' });
  const d = ICON_PATHS[kind];
  if (d && typeof document.createElementNS === 'function') {
    const ns = 'http://www.w3.org/2000/svg';
    const svg = document.createElementNS(ns, 'svg');
    for (const [name, value] of Object.entries({ viewBox: '0 0 24 24', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.8', 'stroke-linecap': 'round', 'stroke-linejoin': 'round' })) svg.setAttribute(name, value);
    const path = document.createElementNS(ns, 'path');
    path.setAttribute('d', d);
    svg.append(path);
    badge.append(svg);
  }
  return badge;
}
const SOURCE_KIND = { lastfm: 'music', listenbrainz: 'music', maloja: 'music', koito: 'music', musicbrainz: 'enrich', trakt: 'watch', jellyfin: 'watch', tmdb: 'enrich', igdb: 'enrich', steam: 'games', retroachievements: 'games', heroic: 'games', lutris: 'games', game_scrobble: 'games', hardcover: 'books', activitywatch: 'usage', superproductivity: 'work' };

// Keep existing source forms, but coordinate their requests with the card switch.
// `required`: kaynağın açılması için kayıtlı ayarlarda dolu olması gereken alanlar:
// `{ key, focus, message, reasons }` (`key`: ayar adı ya da `*_set` bayrağı, `focus`: odaklanacak
// girdinin id'si, `reasons`: aynı eksiği bildiren sunucu `reason` kodları).
export function sourceCardContext(ctx, { name, path = `/v1/sources/${name}`, value = response => response?.settings?.enabled, persist, history, required = [] } = {}) {
  let stored = null, info, alertStrip, alertText;
  let disposed = false, pending = 0, committed = false, input, body, toggle, state, node, disclosure;
  let asking = false, status = null, backfill, titleText = name;
  let restore = [], ownership, transfer, note, locked = [], serverRole, openCard = () => {}, askFor = () => {};
  const elsewhere = () => Boolean(serverRole) || ownership?.local === false;
  const alive = () => !disposed && !ctx.signal?.aborted;
  function render() {
    if (!toggle) return;
    if (!alive()) { toggle.disabled = true; return; }
    toggle.setAttribute('aria-checked', String(committed));
    const running = committed && !elsewhere();
    if (node && node.getAttribute?.('data-enabled') !== String(running)) {
      node.setAttribute('data-enabled', String(running));
      node.dispatchEvent?.(new Event('sourcestate', { bubbles: true }));
    }
    toggle.disabled = !alive() || pending > 0 || asking || elsewhere();
    if (backfill) backfill.hidden = !(running && backfillPending(status?.reason));
    const fault = committed && ['error', 'unreachable', 'degraded'].includes(status?.state) ? status.state : null;
    // Sunucuya devredilmiş kaynak: hata değil, kullanıcının yapacağı bir adım (uyarı tonu).
    const reconnect = fault !== null && ownership?.needs_reconnect === true;
    state.textContent = pending ? L('İşlem sürüyor…', 'Working…') : elsewhere() ? L('Başka cihazda', 'On another device') : reconnect ? L('Yeniden bağla', 'Reconnect needed') : fault ? (fault === 'error' ? L('Hata', 'Error') : fault === 'degraded' ? L('Kısmen', 'Partly') : L('Ulaşılamıyor', 'Unreachable')) : committed ? L('Bağlı', 'Connected') : L('Kapalı', 'Off');
    state.setAttribute('data-tone', pending ? 'busy' : elsewhere() ? 'elsewhere' : fault === 'degraded' || reconnect ? 'warn' : fault ? 'bad' : committed ? 'ok' : 'off');
    if (input) input.checked = committed;
    renderElsewhere();
    if (alertStrip) {
      // Tek şerit: önce devir/yeniden bağlanma (eyleme dönük), yoksa durum hatası.
      const handover = ownership?.needs_reconnect === true && !elsewhere();
      const bad = ['error', 'unreachable', 'degraded'].includes(status?.state) && !elsewhere();
      alertStrip.hidden = !(handover || bad);
      if (handover) {
        alertText.textContent = L('Bu kaynak sunucuya devredildi; hesap bilgileri taşınmaz, burada yeniden bağlaman gerekiyor.', 'This source was handed over to the server; account details aren’t transferred, so you need to reconnect here.');
        alertStrip.setAttribute('data-tone', 'warn');
      } else if (bad) {
        alertText.textContent = status.reason ? reasonText(status.reason) : stateLabelText(status.state);
        alertStrip.setAttribute('data-tone', status.state === 'degraded' ? 'warn' : 'bad');
      }
    }
  }
  const stateLabelText = value => value === 'error' ? L('Bağlantıda hata var.', 'There is a connection error.') : value === 'unreachable' ? L('Kaynağa ulaşılamıyor.', 'The source can’t be reached.') : L('Kaynak kısmen çalışıyor.', 'The source is only partly working.');
  // Bu cihaz kaynağı toplamıyorsa kartın görünen yerinde söyle ve ayar/bağlantı eylemlerini kilitle.
  function elsewhereText() {
    if (serverRole) return serverRole.synced ? L('Sunucu rolünde toplanmaz — veriler masaüstünden senkronla gelir.', 'Not collected in the server role — data arrives from the desktop via sync.') : L('Kapalı: sunucu rolünde toplanmaz ve masaüstünden senkronla gelen veri yok.', 'Off: not collected in the server role and no data arrives from the desktop via sync.');
    const collector = ownership?.collector;
    if (ownership?.owner === null) return L('Kaynak devredilmeyi bekliyor; bu cihaz toplamıyor.', 'The source is waiting for handover; this device isn’t collecting.');
    if (collector && collector.is_self === false && collector.name) {
      if (collector.device_id === 'server' && collector.name === 'Sunucu') {
        return L(`Bu kaynağı şu an ${collector.name} topluyor; bu cihaz toplamıyor.`, 'The server is collecting this source right now; this device isn’t collecting.');
      }
      return L(`Bu kaynağı şu an ${collector.name} topluyor; bu cihaz toplamıyor.`, `${collector.name} is collecting this source right now; this device isn’t collecting.`);
    }
    return L(`Bu kaynak ${ownership?.owner_label ?? 'başka bir cihazda'} toplanıyor; bu cihaz toplamıyor.`, `This source is collected ${ownerPhrase(ownership)}; this device isn’t collecting.`);
  }
  function renderElsewhere() {
    if (!node || !body) return;
    if (note) note.hidden = !elsewhere();
    if (note && elsewhere()) note.textContent = elsewhereText();
    node.setAttribute('data-collected-elsewhere', String(elsewhere()));
    const keep = new Set(transfer ? descendants(transfer.node) : []);
    if (elsewhere() && pending === 0) {
      for (const item of descendants(body)) if (['input', 'button', 'select', 'textarea'].includes(tag(item)) && !keep.has(item) && !item.disabled) { item.disabled = true; locked.push(item); }
    } else if (!elsewhere() && locked.length) {
      for (const item of locked) item.disabled = false;
      locked = [];
    }
  }
  function busy(change) {
    if (change > 0 && pending === 0 && body) {
      restore = descendants(body).filter(item => ['input', 'button', 'select', 'textarea'].includes(tag(item))).map(item => [item, item.disabled]);
      for (const [item] of restore) item.disabled = true;
    }
    pending += change;
    if (pending === 0) {
      for (const [item, disabled] of restore) item.disabled = alive() ? disabled : true;
      restore = [];
    }
    render();
  }
  const local = { ...ctx, api: async (url, options) => {
    if (!alive()) throw new DOMException(L('İstek iptal edildi', 'Request cancelled'), 'AbortError');
    busy(1);
    try {
      const response = await ctx.api(url, options);
      if (url === path && response?.ownership) ownership = response.ownership;
      if (url === path && response?.settings && typeof response.settings === 'object' && !Array.isArray(response.settings)) stored = response.settings;
      if (url === path && response?.server_role_disabled === true) serverRole = { synced: response.synced === true };
      if (!alive()) throw new DOMException(L('İstek iptal edildi', 'Request cancelled'), 'AbortError');
      if (url === path && typeof value(response) === 'boolean') committed = value(response);
      if (url === path && response?.status && typeof response.status === 'object') status = response.status;
      return response;
    } finally { busy(-1); }
  } };
  const wipe = () => {
    if (!body) return;
    for (const item of descendants(body)) if (tag(item) === 'input' && attr(item, 'type') === 'password') {
      item.value = '';
      item.removeAttribute('value');
    }
  };
  function wrap(content, { title, description, notice, chip, enabledId, dependency } = {}) {
    node = content;
    const old = Array.from(node.children);
    const heading = old.find(item => tag(item) === 'h2');
    title ??= heading?.textContent ?? name;
    titleText = title;
    body = el('div', { id: `source-${name}-settings`, class: 'source-card-body', hidden: true });
    body.inert = true;
    // İki sütun: solda bilgi (açıklama, uyarı, sahiplik, silme), sağda form(lar).
    // Sıra: tam açıklama → ne saklanır → uyarı → toplayan/sahiplik → diğer bilgi → silme.
    // Kategori/durum satırı (`section-meta`) başlıktaki çip ve grup başlığıyla tekrar olduğu için alınmaz.
    const rest = old.filter(item => item !== heading && attr(item, 'class') !== 'section-meta' && item.className !== 'section-meta');
    const forms = rest.filter(item => tag(item) === 'form');
    const others = rest.filter(item => !forms.includes(item));
    const aboutText = typeof description === 'string' ? description : description?.textContent;
    const about = aboutText ? el('p', { class: 'source-card-about' }, aboutText) : null;
    if (ownership) transfer = ownershipControls(local, name, ownership, value => { ownership = value; committed = false; render(); });
    const noticeText = typeof notice === 'string' ? notice : notice?.text;
    const noticeBox = noticeText ? el('div', { class: 'source-card-notice', role: 'note' }, el('p', {}, noticeText), notice.detail ? el('details', { class: 'more' }, el('summary', {}, L('Ayrıntı', 'Details')), el('p', {}, notice.detail)) : null) : null;
    const lead = others.findIndex(item => tag(item) === 'p' && !item.className && !attr(item, 'class'));
    const intro = lead >= 0 ? others.splice(lead, 1) : [];
    info = el('div', { class: 'source-card-info' }, about, ...intro, noticeBox, transfer?.node, ...others);
    body.append(info);
    if (forms.length) body.append(el('div', { class: 'source-card-form' }, ...forms));
    else body.setAttribute('data-single', 'true');
    input = enabledId ? descendants(body).find(item => item.id === enabledId) : undefined;
    if (input) {
      committed = Boolean(input.checked);
      const wrapper = descendants(body).find(item => String(item.className ?? '').split(' ').includes('check-field') && descendants(item).includes(input));
      if (wrapper) wrapper.hidden = true;
    }
    // Açılış/kapanış animasyonu: yükseklik + opaklık. Animasyon yoksa (veya hareket azaltılmışsa) anında.
    let slider = null;
    const slide = open => {
      slider?.cancel?.();
      slider = null;
      const calm = typeof body.animate !== 'function' || globalThis.matchMedia?.('(prefers-reduced-motion: reduce)')?.matches;
      if (calm) { body.hidden = !open; return; }
      const from = open ? 0 : body.getBoundingClientRect().height;
      body.hidden = false;
      const to = body.offsetHeight;
      body.style.overflow = 'hidden';
      const shut = { height: '0px', paddingTop: '0px', paddingBottom: '0px', borderTopWidth: '0px', opacity: 0, transform: 'translateY(-8px)' };
      const full = { height: `${open ? to : from}px`, opacity: 1, transform: 'none' };
      const frames = open ? [shut, full] : [full, shut];
      const run = body.animate(frames, { duration: open ? 480 : 380, easing: 'cubic-bezier(.22, .9, .3, 1)' });
      slider = run;
      run.onfinish = () => { if (slider !== run) return; slider = null; body.style.overflow = ''; body.hidden = !open; };
      run.oncancel = () => { body.style.overflow = ''; };
    };
    const toggleOpen = () => {
      if (!alive()) return;
      const open = node.getAttribute('data-open') !== 'true';
      if (!open) wipe();
      body.inert = !open;
      // Measure the opening body after the card spans the full row.
      if (open) node.setAttribute('data-open', 'true');
      slide(open);
      disclosure.setAttribute('aria-expanded', String(open));
      if (!open) node.setAttribute('data-open', 'false');
    };
    openCard = focusId => {
      if (node.getAttribute('data-open') !== 'true') toggleOpen();
      const all = descendants(body);
      const target = (focusId && all.find(item => (item.id ?? attr(item, 'id')) === focusId && !item.disabled))
        ?? all.find(item => ['input', 'select', 'textarea'].includes(tag(item)) && !item.disabled && attr(item, 'type') !== 'checkbox' && !item.hidden);
      // Girdi "Gelişmiş" gibi kapalı bir bölümdeyse önce onu aç.
      for (let up = target?.parentElement; up; up = up.parentElement) if (tag(up) === 'details') up.open = true;
      target?.focus?.();
    };
    // Eksik zorunlu ayar: hata yerine kartı aç, ilgili girdiye odaklan ve kısa bir yönlendirme yaz.
    askFor = item => {
      failure.textContent = item.message;
      failure.hidden = false;
      openCard(item.focus);
    };
    const nameId = `source-${name}-title`;
    const descriptionId = `source-${name}-description`;
    const stateId = `source-${name}-state`;
    const describedBy = [input && stateId, description && descriptionId].filter(Boolean).join(' ');
    state = el('span', { id: stateId, class: 'source-card-state', 'aria-live': 'polite' });
    disclosure = el('button', {
      type: 'button', class: 'source-card-disclosure', 'aria-expanded': 'false', 'aria-controls': body.id,
      'aria-labelledby': nameId, 'aria-describedby': describedBy || null, onClick: toggleOpen,
    }, el('span', { class: 'source-card-titleline' }, el('span', { id: nameId, class: 'source-card-name' }, title), input ? state : null));
    const describe = el('div', { class: 'source-card-detail' },
      el('span', { id: descriptionId, class: 'source-card-description' }, description),
      chip ? el('span', { class: 'source-card-chip badge' }, chip) : null);
    const failure = errorBox();
    failure.className += ' source-card-error';
    toggle = input ? el('button', { type: 'button', class: 'source-switch', role: 'switch', 'aria-label': L(`${title} etkin`, `${title} enabled`), onClick: async () => {
      if (!alive() || pending || toggle.disabled) return;
      const desired = !committed;
      failure.hidden = true;
      let extra = {};
      // Eksik zorunlu ayar, geçmiş sorusundan ÖNCE yakalanır (soru yalnız açılabilecek kaynak için sorulur).
      const missing = desired && stored ? required.find(item => !filled(stored[item.key])) : null;
      if (missing) { askFor(missing); return; }
      if (desired && history) {
        asking = true;
        render();
        try {
          extra = await askHistory();
        } catch (error) {
          extra = null;
          if (alive() && error.name !== 'AbortError') { failure.textContent = error.message || L('Kaynak durumu alınamadı. Yeniden dene.', 'Couldn’t read the source status. Try again.'); failure.hidden = false; }
        } finally { asking = false; render(); }
        if (!extra || !alive()) return;
      }
      // Cover media's queued read+write as one operation, including time in queue.
      let ask = null;
      busy(1);
      try {
        if (persist) await persist(desired, local.api);
        else await local.api(path, { method: 'PUT', body: { enabled: desired, ...extra } });
        if (extra.replace_music_source) for (const [other, shell] of liveShells) if (other !== name && MUSIC_SOURCES.includes(other)) shell.reload();
        if (alive()) ctx.refreshOverview?.();
      } catch (error) {
        if (alive() && error.name !== 'AbortError') {
          const entry = error?.status === 400 ? required.find(item => item.reasons?.includes(error.reason)) : null;
          if (entry) ask = entry;
          else { failure.textContent = switchFailureText(error); failure.hidden = false; }
        }
      } finally { busy(-1); }
      // Girdiler `busy` bitmeden etkin olmaz: odaklanma en son yapılır.
      if (ask && alive()) askFor(ask);
    } }, el('span', { class: 'source-switch-thumb', 'aria-hidden': 'true' })) : null;
    const control = input ? el('div', { class: 'source-card-control' }, toggle) : el('span', { class: 'source-card-control source-card-dependency' }, dependency ?? L('Bağlı servis', 'Connected service'));
    node.className += ' source-card';
    node.setAttribute('data-open', 'false');
    if (SOURCE_KIND[name]) node.setAttribute('data-source', SOURCE_KIND[name]);
    note = el('p', { class: 'hint source-card-collector', role: 'status', hidden: true });
    backfill = el('p', { class: 'source-card-backfill', role: 'status', hidden: true }, el('span', { class: 'source-card-backfill-dot', 'aria-hidden': 'true' }), L('Geçmiş arka planda çekiliyor', 'Fetching history in the background'));
    alertText = el('span', {});
    alertStrip = el('div', { class: 'source-card-alert', role: 'status', hidden: true }, alertText, el('button', { type: 'button', class: 'secondary', onClick: () => openCard() }, L('Bağlantı ayarlarını aç', 'Open connection settings')));
    node.replaceChildren(el('div', { class: 'source-card-header' }, sourceIcon(SOURCE_KIND[name]), el('h3', {}, disclosure), control, describe, el('span', { class: 'source-card-chevron', 'aria-hidden': 'true' })), alertStrip, note, backfill, failure, body);
    render();
    return node;
  }
  // Açılışta sorulacak geçmiş seçimi: güncel kaynak listesi handover'ı ve açık müzik kaynağını verir.
  async function askHistory() {
    const list = await ctx.api('/v1/sources');
    if (!alive()) return null;
    const entries = Array.isArray(list) ? list : [];
    const self = entries.find(item => item?.name === name);
    const current = self?.status ?? status ?? {};
    const replacing = MUSIC_SOURCES.includes(name) ? entries.find(item => item?.name !== name && MUSIC_SOURCES.includes(item?.name) && (item.enabled === true || item.status?.enabled === true) && item.ownership?.local !== false)?.name ?? null : null;
    return historyPrompt({ name, title: titleText, rules: history, handover: current.handover, replacing, collected: Boolean(current.last_sync), notify: ctx.notify });
  }
  // Başka bir kart bu kaynağı kapattıysa (müzik geçişi) sunucudaki hali yeniden oku.
  async function reload() {
    if (!alive()) return;
    try {
      const response = await ctx.api(path);
      if (!alive()) return;
      if (typeof value(response) === 'boolean') committed = value(response);
      if (response?.status) status = response.status;
      render();
    } catch { /* Kart bir sonraki işlemde yeniden okur. */ }
  }
  // Canlı durum akışı (`status` SSE): yalnız durum/gerekçe; ayarlar değişmez.
  function update(next) {
    const value = next?.sources?.[name];
    if (!alive() || !value || typeof value !== 'object') return;
    status = value;
    render();
  }
  liveShells.set(name, { reload });
  function dispose() { disposed = true; if (liveShells.get(name)?.reload === reload) liveShells.delete(name); transfer?.dispose(); wipe(); if (disclosure) disclosure.disabled = true; render(); ctx.signal?.removeEventListener('abort', dispose); }
  ctx.signal?.addEventListener('abort', dispose, { once: true });
  return { ctx: local, wrap, dispose, update, reload };
}
