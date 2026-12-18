import { L } from '../i18n.js';
import { ago, date, duration, pauseText, seconds, sourceLabel, stateLabel } from '../format.js';
import { el, text, card, heading, button, actions, bars, sourceEntries, errorBox, submit, field } from './ui.js';
import { reasonText } from './reasons.js';

export function generalView(ctx) {
  let disposed = false;
  const state = el('div', { class: 'state-display' });
  const stats = el('div', { class: 'stat-grid', 'aria-label': L('Bugünün özeti', 'Today’s summary') });
  const now = el('div', { class: 'now-grid' });
  const health = el('div', { class: 'health-list' });
  const apps = el('div');
  const domains = el('div');
  const error = errorBox();
  const device = el('div');
  ctx.api('/v1/device').then(value => {
    if (disposed || ctx.signal?.aborted) return;
    const name = el('input', { type: 'text', maxlength: 48, value: value.name });
    const save = button(L('Cihaz adını kaydet', 'Save device name'), () => submit(save, error, async () => {
      const result = await ctx.api('/v1/device', { method: 'PUT', body: { name: name.value } });
      if (disposed || ctx.signal?.aborted) return;
      name.value = result.name; ctx.notify(L('Cihaz adı kaydedildi.', 'Device name saved.'));
    }));
    device.append(field('device-name', L('Cihaz adı', 'Device name'), name), save, el('p', { class: 'hint device-id' }, L('Cihaz kimliği', 'Device ID'), ' ', el('code', {}, value.id)));
  }).catch(() => {});
  const lock = button(L('kapi’yi kilitle', 'Lock kapi'), () => submit(lock, error, async () => {
    await ctx.api('/v1/lock', { method: 'POST' });
    ctx.locked();
  }));
  const awNote = el('p', { class: 'hint' }, L('Uygulama ve domain süreleri saatlik toplam olarak saklanır; pencere başlığı ve tam URL tutulmaz.', 'App and domain time is stored as hourly totals; window titles and full URLs aren’t kept.'), ' ', el('a', { href: '#/gizlilik', class: 'text-link' }, L('Gizlilik ayarları →', 'Privacy settings →')));
  // Hiç kaynak açık değilken: ne yapılacağını söyle ve Kaynaklar sayfasına götür.
  const noSources = el('section', { class: 'card empty-sources', 'aria-label': L('Henüz kaynak yok', 'No sources yet'), hidden: true },
    el('h2', {}, L('Henüz kaynak bağlamadın', 'You haven’t connected a source yet')),
    el('p', {}, ctx.role === 'server' ? L('Bu sunucu bulut kaynaklarından (Last.fm, Trakt, Steam…) veri toplar; bilgisayarındaki veri ise bağladığın bilgisayardan gelir. Başlamak için bir kaynak aç ya da Senkron sayfasından bilgisayarını bağla.', 'This server collects data from cloud sources (Last.fm, Trakt, Steam…); data on your computer comes from the computer you connect. Turn on a source or connect your computer on the Sync page to begin.') : L('kapi, bağladığın kaynaklardan (ActivityWatch, Last.fm, Trakt, Steam…) veri toplar. Başlamak için en az birini aç.', 'kapi collects data from the sources you connect (ActivityWatch, Last.fm, Trakt, Steam…). Turn on at least one to begin.')),
    el('a', { href: '#/kaynaklar', class: 'text-link' }, L('Kaynaklara git →', 'Go to Sources →')));
  const awHealth = card(L('ActivityWatch sağlığı', 'ActivityWatch health'), health, awNote);
  const node = el('div', { class: 'page' },
    heading(L('Genel bakış', 'Overview'), L('Veri akışı, kaynak sağlığı ve bugünün özeti.', 'Data flow, source health and today’s summary.'), '01'),
    el('section', { class: 'state-band', 'aria-label': L('kapi durumu', 'kapi status') }, state, actions(lock)), error,
    stats, noSources,
    card(L('Şu an', 'Right now'), now),
    el('div', { class: 'split' }, awHealth, card(L('Bu cihaz', 'This device'), device)),
    el('div', { class: 'split' }, card(L('Bugün · uygulamalar', 'Today · apps'), apps), card(L('Bugün · domainler', 'Today · domains'), domains)));
  const update = snapshot => {
    const paused = Boolean(snapshot.status?.kapi?.paused);
    state.replaceChildren(el('span', { class: `status-dot ${paused ? 'is-paused' : ''}`, 'aria-hidden': 'true' }), el('div', {}, el('p', { class: 'eyebrow' }, el('span', { lang: 'en' }, 'kapi'), L(' durumu', ' status')), el('p', { class: 'state-title' }, pauseText(snapshot.status))));
    const list = value => Array.isArray(value) ? value.filter(item => item && typeof item.name === 'string') : [];
    const top = value => list(value).sort((a, b) => seconds(b.seconds) - seconds(a.seconds))[0];
    const total = list(snapshot.today?.apps).reduce((sum, item) => sum + seconds(item.seconds), 0);
    const topApp = top(snapshot.today?.apps), topDomain = top(snapshot.today?.domains);
    const entries = sourceEntries(snapshot.status?.sources).filter(source => source.state !== 'off');
    const healthy = entries.filter(source => source.state === 'ok');
    const unhealthy = entries.filter(source => source.state !== 'ok');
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
      [L('Müzik', 'Music'), snapshot.now?.listening, item => [text(item.title), text(item.artist, '')].filter(Boolean).join(' · ')],
      [L('Dizi / film', 'Show / movie'), snapshot.now?.watching, item => [text(item.title), text(item.episode, '')].filter(Boolean).join(' · ')],
      [L('Uygulama', 'App'), snapshot.now?.app, item => text(item.name)],
      [L('Oyun', 'Game'), snapshot.now?.game, item => text(item.name)],
    ].map(([label, item, describe]) => el('div', { class: `now-item ${item ? 'is-active' : ''}` }, el('h3', {}, label), el('p', { class: 'now-title' }, item ? describe(item) : L('Şu an etkinlik yok', 'No activity right now')), item?.since ? el('p', { class: 'hint' }, L(`${date(item.since)} başlangıçlı`, `started ${date(item.since)}`)) : null)));
    const aw = sourceEntries(snapshot.status?.sources).find(source => source.name.toLowerCase() === 'activitywatch') || {};
    const watchers = aw.watchers || {};
    // ActivityWatch açık değilse sağlık kartı anlamsız: gizle (kaynak kapalıysa "Durum bilinmiyor" satırları yanıltır).
    awHealth.hidden = ctx.role === 'server' || !(aw.state && aw.state !== 'off');
    const rows = [[L('Sunucu', 'Server'), stateLabel(aw.state), aw.last_sync, aw.state === 'ok'], ...[['window', L('Pencere', 'Window')], ['afk', 'AFK'], ['web', 'Firefox']].map(([key, label]) => [label, watchers[key]?.ok === true ? L('Veri geliyor', 'Data coming in') : watchers[key]?.ok === false ? L('Veri yok', 'No data') : L('Durum bilinmiyor', 'Status unknown'), watchers[key]?.last_seen, watchers[key]?.ok === true])];
    health.replaceChildren(...rows.map(([label, value, seen, good]) => el('div', { class: 'health-row' }, el('div', {}, el('span', { class: 'health-name' }, label), el('span', { class: 'hint' }, L(`son veri: ${ago(seen)}`, `last data: ${ago(seen)}`))), el('span', { class: `badge ${good ? 'good' : ''}` }, value))));
    if (aw.reason) health.append(el('p', { class: 'hint' }, reasonText(aw.reason)));
    apps.replaceChildren(bars(snapshot.today?.apps));
    domains.replaceChildren(bars(snapshot.today?.domains));
  };
  update(ctx.state);
  const timer = setInterval(() => { if (node.isConnected) update(ctx.state); }, 30000);
  return { node, update, dispose: () => { disposed = true; clearInterval(timer); } };
}
