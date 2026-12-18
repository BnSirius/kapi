import { L } from '../i18n.js';
import { query } from '../api.js';
import { duration, date, seconds } from '../format.js';
import { el, text, heading, card, button, actions, bars, empty, errorBox, showError } from './ui.js';

export async function todayView(ctx) {
  let kind = 'app';
  let selected = null;
  let totals = [];
  let hours = [];
  let requestId = 0;
  let disposed = false;
  const error = errorBox();
  const totalList = el('div');
  const strip = el('ol', { class: 'hour-strip', 'aria-label': L('Saatlik kullanım', 'Hourly usage') });
  const amount = el('p', { class: 'usage-total mono' });
  const hourlyTitle = el('h2', {}, L('Saatlik kullanım', 'Hourly usage'));
  const selection = el('p', { class: 'hint' });
  const timeline = el('ol', { class: 'timeline' });
  const all = button(L('Tümünü göster', 'Show all'), () => { selected = null; draw(); }, 'quiet');
  const draw = () => {
    totalList.replaceChildren(bars(totals, { limit: 50, selected, onSelect: name => { selected = selected === name ? null : name; draw(); } }));
    amount.textContent = duration(totals.reduce((sum, item) => sum + seconds(item.seconds), 0));
    selection.textContent = selected ? L(`${selected} · yerel saat`, `${selected} · local time`) : L(`Tüm ${kind === 'app' ? 'uygulamalar' : 'domainler'} · yerel saat`, `All ${kind === 'app' ? 'apps' : 'domains'} · local time`);
    all.hidden = selected === null;
    const buckets = Array(24).fill(0);
    for (const row of hours) {
      if (selected && row.name !== selected) continue;
      const timestamp = new Date(row.hour);
      if (Number.isFinite(timestamp.getTime())) buckets[timestamp.getHours()] += seconds(row.seconds);
    }
    const max = Math.max(1, ...buckets);
    strip.replaceChildren(...buckets.map((value, hour) => {
      const level = value ? Math.max(1, Math.ceil(4 * value / max)) : 0;
      const label = `${String(hour).padStart(2, '0')}:00 · ${duration(value)}`;
      return el('li', { class: `hour-cell intensity-${level}`, title: label, 'aria-label': label }, el('span', { 'aria-hidden': 'true' }, String(hour).padStart(2, '0')));
    }));
    for (const control of [apps, domains]) control.setAttribute('aria-pressed', String(control === (kind === 'app' ? apps : domains)));
  };
  const fetchUsage = async () => {
    const id = ++requestId;
    error.hidden = true;
    totalList.setAttribute('aria-busy', 'true');
    try {
      // No start/end: the server uses "today" in the vault's time zone (P.4).
      const parameters = { kind, limit: 500 };
      const [totalData, hourData] = await Promise.all([
        ctx.api(query('/v1/usage', { ...parameters, group: 'total' })),
        ctx.api(query('/v1/usage', { ...parameters, group: 'hour' })),
      ]);
      if (disposed || id !== requestId) return;
      totals = Array.isArray(totalData) ? totalData.filter(item => item && typeof item.name === 'string') : [];
      hours = Array.isArray(hourData) ? hourData.filter(item => item && typeof item.hour === 'string') : [];
      draw();
    } catch (failure) { if (id === requestId && !disposed && failure.name !== 'AbortError') showError(error, failure); }
    finally { if (id === requestId) totalList.removeAttribute('aria-busy'); }
  };
  const changeKind = next => {
    if (next === kind) return;
    kind = next;
    selected = null;
    totals = []; hours = [];
    draw();
    fetchUsage();
  };
  const apps = button(L('Uygulamalar', 'Apps'), () => changeKind('app'));
  const domains = button(L('Domainler', 'Domains'), () => changeKind('domain'));
  const fetchTimeline = async () => {
    const response = await ctx.api('/v1/timeline?limit=20');
    if (disposed) return;
    const rows = Array.isArray(response?.items) ? response.items : [];
    timeline.replaceChildren(...rows.filter(item => item && typeof item === 'object').slice(0, 20).map(item => el('li', {}, el('span', { class: 'timeline-dot', 'aria-hidden': 'true' }), el('div', {}, el('h3', {}, text(item.title, L('Adsız etkinlik', 'Untitled activity'))), el('p', {}, [text(item.subtitle, ''), text(item.source, '')].filter(Boolean).join(' · ')), el('p', { class: 'hint mono' }, `${date(item.started_at)}${item.duration_s != null ? ` · ${duration(item.duration_s)}` : ''}`)))));
    if (!timeline.childElementCount) timeline.append(el('li', {}, empty(L('Henüz etkinlik yok. ActivityWatch saatlik toplamları bu listede ham olay olarak gösterilmez.', 'No activity yet. ActivityWatch hourly totals aren’t shown in this list as raw events.'))));
  };
  const retry = button(L('Verileri yenile', 'Refresh data'), () => refresh());
  let refreshing = false;
  const refresh = async () => {
    if (refreshing || disposed) return;
    refreshing = true;
    retry.disabled = true;
    try { await Promise.all([fetchUsage(), fetchTimeline()]); }
    catch (failure) { if (!disposed && failure.name !== 'AbortError') showError(error, failure); }
    finally { refreshing = false; retry.disabled = false; }
  };
  const node = el('div', { class: 'page' }, heading(L('Bugün', 'Today'), L('Yerel gününe göre kullanım süreleri ve son etkinlikler.', 'Usage time and recent activity for your local day.'), '05'), el('div', { class: 'section-toolbar' }, el('div', { class: 'segmented', role: 'group', 'aria-label': L('Kullanım türü', 'Usage type') }, apps, domains), retry), error, el('div', { class: 'split today-split' }, card(L('Toplam kullanım', 'Total usage'), amount, el('p', { class: 'hint' }, L('Bir öğeyi seçerek saatlere dağılımını incele.', 'Select an item to see its spread across the hours.')), totalList), el('section', { class: 'card hourly-card' }, hourlyTitle, selection, strip, el('p', { class: 'hint' }, L('00–23 · Koyu hücre daha uzun süreyi gösterir. Süreler hücre etiketlerinde bulunur.', '00–23 · Darker cells mean more time. Durations are in the cell labels.')), all)), card(L('Son 20 etkinlik', 'Last 20 activities'), el('p', { class: 'hint' }, L('Etkinlik akışı tüm geçmişteki en son kayıtları gösterir.', 'The activity feed shows the latest records across all history.')), timeline));
  await refresh();
  return { node, onLive: name => { if (['usage', 'event', 'reconnect'].includes(name)) refresh(); }, dispose: () => { disposed = true; requestId++; } };
}
