import { L } from '../i18n.js';
import { ago, date, duration, pauseText, seconds, sourceLabel, stateLabel } from '../format.js';
import { el, text, card, button, actions, bars, sourceEntries, errorBox, submit, field, more } from './ui.js';
import { reasonText } from './reasons.js';

const icons = {
  lock: 'M8 10V7a4 4 0 0 1 8 0v3M6 10h12v10H6z',
  music: 'M9 18V6l10-2v12M9 18a3 3 0 1 1-3-3 3 3 0 0 1 3 3zM19 16a3 3 0 1 1-3-3 3 3 0 0 1 3 3z',
  watch: 'M3 5h18v13H3zM12 18v3M9 21h6',
  usage: 'M3 5h18v14H3zM3 9h18',
  games: 'M7 8h10a4 4 0 0 1 4 4v4a2 2 0 0 1-3.4 1.4L15 15H9l-2.6 2.4A2 2 0 0 1 3 16v-4a4 4 0 0 1 4-4zM8 10v4M6 12h4m6-1h.1m2 2h.1',
};
const sourceHealthOrder = ['activitywatch', 'lastfm', 'trakt', 'steam', 'hardcover', 'superproductivity'];
const sourceHealthRank = name => {
  const index = sourceHealthOrder.indexOf(name.toLowerCase());
  return index < 0 ? sourceHealthOrder.length : index;
};

function icon(name) {
  if (typeof document.createElementNS !== 'function') return null;
  const ns = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(ns, 'svg');
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('class', 'nav-icon');
  svg.setAttribute('aria-hidden', 'true');
  const path = document.createElementNS(ns, 'path');
  path.setAttribute('d', icons[name]);
  svg.append(path);
  return svg;
}

export function generalView(ctx) {
  let disposed = false;
  const dot = el('span', { class: 'status-dot', 'aria-hidden': 'true' });
  const state = el('span', { class: 'state-title' });
  const status = el('div', { class: 'state-display', role: 'status' }, dot, state);
  const stateSummary = el('p', { class: 'state-summary' });
  const stats = el('div', { class: 'stat-grid', 'aria-label': L('Bugünün özeti', 'Today’s summary') });
  const now = el('div', { class: 'now-grid' });
  const sourceHealth = el('ul', { class: 'health-list source-health' });
  const awRows = el('div', { class: 'health-list' });
  const apps = el('div');
  const domains = el('div');
  const error = errorBox();
  const device = el('div', { class: 'overview-device' }, el('p', { class: 'hint' }, L('Cihaz bilgisi alınıyor…', 'Loading device information…')));
  ctx.api('/v1/device').then(value => {
    if (disposed || ctx.signal?.aborted) return;
    const deviceName = el('strong', {}, value.name);
    const deviceId = text(value.id);
    const shortId = deviceId.length > 12 ? `${deviceId.slice(0, 8)}…` : deviceId;
    const name = el('input', { type: 'text', maxlength: 48, value: value.name, required: true });
    const deviceError = errorBox();
    const save = el('button', { type: 'submit', class: 'secondary' }, L('Cihaz adını kaydet', 'Save device name'));
    const form = el('form', { class: 'device-form', onSubmit: event => {
      event.preventDefault();
      return submit(save, deviceError, async () => {
        const result = await ctx.api('/v1/device', { method: 'PUT', body: { name: name.value } });
        if (disposed || ctx.signal?.aborted) return;
        name.value = result.name;
        deviceName.textContent = result.name;
        ctx.notify(L('Cihaz adı kaydedildi.', 'Device name saved.'));
      });
    } }, field('device-name', L('Cihaz adı', 'Device name'), name), save, deviceError,
    el('p', { class: 'hint device-id' }, L('Cihaz kimliği', 'Device ID'), ' ', el('code', {}, deviceId)));
    device.replaceChildren(more([icon('watch'), el('span', {}, L('Bu cihaz', 'This device')), deviceName, el('code', {}, shortId)], form));
  }).catch(() => {
    if (!disposed && !ctx.signal?.aborted) device.textContent = L('Cihaz bilgisi alınamadı.', 'Couldn’t load device information.');
  });
  const lock = button([icon('lock'), L('kapi’yi kilitle', 'Lock kapi')], () => submit(lock, error, async () => {
    await ctx.api('/v1/lock', { method: 'POST' });
    ctx.locked();
  }), 'overview-lock');
  const awNote = el('p', { class: 'hint' }, L('Uygulama ve domain süreleri saatlik toplam olarak saklanır; pencere başlığı ve tam URL tutulmaz.', 'App and domain time is stored as hourly totals; window titles and full URLs aren’t kept.'), ' ', el('a', { href: '#/gizlilik', class: 'text-link' }, L('Gizlilik ayarları →', 'Privacy settings →')));
  // Hiç kaynak açık değilken: ne yapılacağını söyle ve Kaynaklar sayfasına götür.
  const noSources = el('section', { class: 'card empty-sources', 'aria-label': L('Henüz kaynak yok', 'No sources yet'), hidden: true },
    el('h2', {}, L('Henüz kaynak bağlamadın', 'You haven’t connected a source yet')),
    el('p', {}, ctx.role === 'server' ? L('Bu sunucu bulut kaynaklarından (Last.fm, Trakt, Steam…) veri toplar; bilgisayarındaki veri ise bağladığın bilgisayardan gelir. Başlamak için bir kaynak aç ya da Senkron sayfasından bilgisayarını bağla.', 'This server collects data from cloud sources (Last.fm, Trakt, Steam…); data on your computer comes from the computer you connect. Turn on a source or connect your computer on the Sync page to begin.') : L('kapi, bağladığın kaynaklardan (ActivityWatch, Last.fm, Trakt, Steam…) veri toplar. Başlamak için en az birini aç.', 'kapi collects data from the sources you connect (ActivityWatch, Last.fm, Trakt, Steam…). Turn on at least one to begin.')),
    el('a', { href: '#/kaynaklar', class: 'text-link' }, L('Kaynaklara git →', 'Go to Sources →')));
  const awHealth = el('section', { class: 'card overview-aw' }, more(L('ActivityWatch sağlığı', 'ActivityWatch health'), awRows, awNote));
  const node = el('div', { class: 'page overview-page' },
    el('section', { class: 'state-band', 'aria-labelledby': 'overview-title' },
      el('div', { class: 'hero-copy' },
        el('h1', { id: 'overview-title', class: 'eyebrow', tabindex: '-1' }, L('Kasa durumu · SQLCipher', 'Vault status · SQLCipher')),
        status, stateSummary),
      actions(lock, el('a', { href: '#/kaynaklar', class: 'overview-sources' }, L('Kaynaklara git', 'Go to Sources')))),
    error,
    stats,
    el('div', { class: 'split overview-primary' },
      card(L('Şu an akışı', 'Right now'), now),
      card(L('Kaynak sağlığı ve bu cihaz', 'Source health and this device'), sourceHealth, device)),
    noSources, awHealth,
    el('div', { class: 'split' }, card(L('Bugün · uygulamalar', 'Today · apps'), apps), card(L('Bugün · domainler', 'Today · domains'), domains)));
  const update = snapshot => {
    const paused = Boolean(snapshot.status?.kapi?.paused);
    const locked = Boolean(snapshot.status?.kapi?.locked);
    status.setAttribute('data-state', paused || locked ? 'paused' : snapshot.status ? 'active' : 'pending');
    const list = value => Array.isArray(value) ? value.filter(item => item && typeof item.name === 'string') : [];
    const top = value => list(value).sort((a, b) => seconds(b.seconds) - seconds(a.seconds))[0];
    const total = list(snapshot.today?.apps).reduce((sum, item) => sum + seconds(item.seconds), 0);
    const topApp = top(snapshot.today?.apps), topDomain = top(snapshot.today?.domains);
    const entries = sourceEntries(snapshot.status?.sources).filter(source => source.state !== 'off')
      .sort((a, b) => sourceHealthRank(a.name) - sourceHealthRank(b.name));
    const healthy = entries.filter(source => source.state === 'ok');
    const unhealthy = entries.filter(source => source.state !== 'ok');
    let currentState = L('Kasa durumu alınıyor…', 'Loading vault status…');
    if (paused || locked) currentState = pauseText(snapshot.status);
    else if (snapshot.status) currentState = entries.length ? L('Veri toplanıyor', 'Collecting data') : L('Kaynak bekleniyor', 'Waiting for sources');
    if (state.textContent !== currentState) state.textContent = currentState;
    const latestSync = entries.reduce((latest, source) => {
      const time = Date.parse(source.last_sync);
      return Number.isFinite(time) ? Math.max(latest, time) : latest;
    }, -Infinity);
    const lastSync = ago(Number.isFinite(latestSync) ? new Date(latestSync) : null);
    const healthCount = L(`${healthy.length} / ${entries.length} kaynak sağlıklı`, `${healthy.length} / ${entries.length} sources healthy`);
    stateSummary.textContent = snapshot.status ? L(`Son eşitleme: ${lastSync} · ${healthCount}`, `Last sync: ${lastSync} · ${healthCount}`) : '';
    noSources.hidden = entries.length > 0;
    // Sorunlu kaynaklar ayrı kısa satırlar: ad + kısa durum (uzun gerekçe ipucu olarak); bağlantı kendi satırında.
    const attention = list => el('span', { class: 'stat-issues' },
      ...list.map(source => el('span', { class: 'stat-issue', title: source.reason ? reasonText(source.reason) : null }, el('strong', {}, sourceLabel(source.name)), ' · ', stateLabel(source.state))),
      el('a', { href: '#/kaynaklar', class: 'text-link' }, L('Kaynaklara bak →', 'See Sources →')));
    const stat = (label, value, sub) => el('div', { class: 'stat' }, el('p', { class: 'stat-label' }, label), el('p', { class: 'stat-value' }, value), el('p', { class: 'stat-sub' }, sub));
    stats.replaceChildren(
      stat(L('Bugün ekran süresi', 'Screen time today'), total ? duration(total) : '—', total ? L('uygulama toplamı', 'app total') : L('henüz veri yok', 'no data yet')),
      stat(L('En çok kullanılan uygulama', 'Most used app'), topApp ? topApp.name : '—', topApp ? duration(topApp.seconds) : L('henüz veri yok', 'no data yet')),
      stat(L('En çok açılan domain', 'Most visited domain'), topDomain ? topDomain.name : '—', topDomain ? duration(topDomain.seconds) : L('henüz veri yok', 'no data yet')),
      stat(L('Açık kaynaklar', 'Active sources'), entries.length ? L(`${healthy.length} / ${entries.length} sağlıklı`, `${healthy.length} / ${entries.length} healthy`) : '—', unhealthy.length ? attention(unhealthy) : entries.length ? L('hepsi çalışıyor', 'all working') : L('kaynak açık değil', 'no source is on')),
    );
    now.replaceChildren(...[
      ['music', L('Müzik', 'Music'), snapshot.now?.listening, item => [text(item.title), text(item.artist, '')].filter(Boolean).join(' · ')],
      ['watch', L('Dizi / film', 'Show / movie'), snapshot.now?.watching, item => [text(item.title), text(item.episode, '')].filter(Boolean).join(' · ')],
      ['usage', L('Uygulama', 'App'), snapshot.now?.app, item => text(item.name)],
      ['games', L('Oyun', 'Game'), snapshot.now?.game, item => text(item.name)],
    ].map(([kind, label, item, describe]) => el('div', { class: item ? 'now-item is-active' : 'now-item', 'data-source': kind },
      el('h3', {}, icon(kind), label),
      el('p', { class: 'now-title' }, item ? describe(item) : L('Şu an etkinlik yok', 'No activity right now'), item?.since ? el('time', { class: 'now-since', datetime: item.since }, ' · ', date(item.since)) : null))));
    sourceHealth.replaceChildren(...entries.map(source => {
      const good = source.state === 'ok';
      const receiving = good && source.name.toLowerCase() === 'activitywatch' && !paused && !locked;
      const label = receiving ? L('Veri geliyor', 'Data coming in') : good ? L('Sağlıklı', 'Healthy') : L('Uyarı', 'Warning');
      const detail = source.reason ? reasonText(source.reason) : good ? null : stateLabel(source.state);
      return el('li', { class: 'health-row' }, el('span', { class: 'health-name' }, sourceLabel(source.name)),
        el('span', { class: `badge ${good ? 'good' : 'warn'}`, title: detail }, label));
    }));
    sourceHealth.hidden = entries.length === 0;
    const aw = sourceEntries(snapshot.status?.sources).find(source => source.name.toLowerCase() === 'activitywatch') || {};
    const watchers = aw.watchers || {};
    // ActivityWatch açık değilse sağlık kartı anlamsız: gizle (kaynak kapalıysa "Durum bilinmiyor" satırları yanıltır).
    awHealth.hidden = ctx.role === 'server' || !(aw.state && aw.state !== 'off');
    const rows = [[L('Sunucu', 'Server'), stateLabel(aw.state), aw.last_sync, aw.state === 'ok'], ...[['window', L('Pencere', 'Window')], ['afk', 'AFK'], ['web', 'Firefox']].map(([key, label]) => [label, watchers[key]?.ok === true ? L('Veri geliyor', 'Data coming in') : watchers[key]?.ok === false ? L('Veri yok', 'No data') : L('Durum bilinmiyor', 'Status unknown'), watchers[key]?.last_seen, watchers[key]?.ok === true])];
    awRows.replaceChildren(...rows.map(([label, value, seen, good]) => el('div', { class: 'health-row' }, el('div', {}, el('span', { class: 'health-name' }, label), el('span', { class: 'hint' }, L(`son veri: ${ago(seen)}`, `last data: ${ago(seen)}`))), el('span', { class: `badge ${good ? 'good' : ''}` }, value))));
    if (aw.reason) awRows.append(el('p', { class: 'hint' }, reasonText(aw.reason)));
    apps.replaceChildren(bars(snapshot.today?.apps));
    domains.replaceChildren(bars(snapshot.today?.domains));
  };
  update(ctx.state);
  const timer = setInterval(() => { if (node.isConnected) update(ctx.state); }, 30000);
  return { node, update, dispose: () => { disposed = true; clearInterval(timer); } };
}
