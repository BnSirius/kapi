import { L } from '../i18n.js';
import { duration } from '../format.js';
import { summaryRequests } from './summary-jobs.js';
import { el, heading, card, button, actions, field, empty, more } from './ui.js';

const kinds = { listen: L('Dinleme', 'Listening'), watch: L('İzleme', 'Watching'), read: L('Okuma', 'Reading'), game: L('Oyun', 'Game'), achievement: L('Başarım', 'Achievement'), rating: L('Puanlama', 'Rating'), work: L('Çalışma kaydı', 'Work record') };
const rankings = { tracks: L('Parçalar', 'Tracks'), artists: L('Sanatçılar', 'Artists'), albums: L('Albümler', 'Albums'), movies: L('Filmler', 'Movies'), shows: L('Diziler', 'Shows'), books: L('Kitaplar', 'Books'), games: L('Oyunlar', 'Games'), apps: L('Uygulamalar', 'Apps'), domains: L('Domainler', 'Domains'), tasks: L('Görevler', 'Tasks'), projects: L('Projeler', 'Projects') };
const number = value => Number.isFinite(value) && value >= 0 ? value : 0;
const time = value => value == null ? L('Bilinmiyor', 'Unknown') : duration(value);
/** `partial` (yanıttaki `comparison.partial`): süren dönem, önceki dönemin yalnız aynı günleriyle karşılaştırıldı; `unit` 'month' ya da 'year'. */
const comparison = (current, previous, format = String, partial = false, unit = 'month') => {
  const a = number(current), b = number(previous);
  const delta = b ? ` · ${a >= b ? '+' : ''}${Math.round((a - b) / b * 100)}%` : '';
  if (partial) {
    return unit === 'year'
      ? L(`Geçen yılın aynı günlerine göre: ${format(b)}${delta}`, `Vs the same days last year: ${format(b)}${delta}`)
      : L(`Geçen ayın aynı günlerine göre: ${format(b)}${delta}`, `Vs the same days last month: ${format(b)}${delta}`);
  }
  return L(`Önceki: ${format(b)}${delta}`, `Previous: ${format(b)}${delta}`);
};

export function summariesView(ctx) {
  const now = new Date();
  let year = Math.min(9998, Math.max(1970, now.getUTCFullYear())), month = now.getUTCMonth() + 1;
  let mode = 'month', kind = 'listen', data = null, request = 0, controller, disposed = false;
  const zoneName = () => (typeof data?.period?.timezone === 'string' && data.period.timezone) || 'UTC';
  const jobs = summaryRequests(ctx);
  const cancel = () => {
    controller?.abort();
    jobs.cancel();
  };
  const modeInput = el('select', { id: 'summary-mode' }, el('option', { value: 'month' }, L('Ay', 'Month')), el('option', { value: 'year' }, L('Yıl', 'Year')));
  const yearInput = el('input', { id: 'summary-year', type: 'number', min: 1970, max: 9998, value: year });
  const monthInput = el('input', { id: 'summary-month', type: 'number', min: 1, max: 12, value: month });
  const kindInput = el('select', { id: 'summary-kind' }, Object.entries(kinds).map(([value, label]) => el('option', { value }, label)));
  const status = el('p', { role: 'status', 'aria-live': 'polite' });
  const results = el('div', { class: 'summary-results panel-grid' });
  const chart = el('div');
  const monthField = field('summary-month', L('Ay', 'Month'), monthInput);
  const drawChart = () => {
    const rows = Array.isArray(data?.series) ? data.series : [];
    const max = Math.max(1, ...rows.map(row => number(row?.counts?.[kind])));
    chart.replaceChildren(rows.length ? el('ol', { class: 'summary-series', 'aria-label': L(`${kinds[kind]} dağılımı, ${kind === 'work' ? 'kaynak takvimi' : zoneName()}`, `${kinds[kind]} distribution, ${kind === 'work' ? 'source calendar' : zoneName()}`) }, rows.map(row => {
      const count = number(row?.counts?.[kind]);
      return el('li', {}, el('span', {}, String(row?.date ?? '—')), el('meter', { min: 0, max, value: count, 'aria-label': `${row?.date ?? '—'}: ${count}` }), el('span', { class: 'mono' }, String(count)));
    })) : empty(L('Bu dönem için dağılım yok.', 'No distribution for this period.')));
  };
  const draw = () => {
    const totals = data?.totals ?? {}, previous = data?.comparison?.totals ?? {}, partial = data?.comparison?.partial === true;
    const metrics = Object.entries(kinds).map(([key, label]) => {
      const item = totals[key] ?? {}, old = previous[key] ?? {};
      return el('div', { class: 'summary-metric' }, el('h3', {}, label), el('p', { class: 'summary-value mono' }, `${number(item.count)} ${key === 'work' ? L('görev-gün', 'task-days') : L('olay', 'events')}`), el('p', { class: 'hint' }, comparison(item.count, old.count, String, partial, mode)), el('p', {}, L(`Bilinen süre: ${time(item.duration_s)} · ${number(item.duration_known_count)} kayıtta`, `Known duration: ${time(item.duration_s)} · in ${number(item.duration_known_count)} records`)), item.duration_s != null && old.duration_s != null ? el('p', { class: 'hint' }, comparison(item.duration_s, old.duration_s, duration, partial, mode)) : null, number(item.estimated_count) ? el('p', { class: 'hint' }, L(`${number(item.estimated_count)} tahminî olay`, `${number(item.estimated_count)} estimated events`)) : null);
    });
    const usage = ['app', 'domain'].map(key => el('div', { class: 'summary-metric' }, el('h3', {}, key === 'app' ? L('Uygulama', 'App') : L('Domain', 'Domain')), el('p', { class: 'summary-value mono' }, duration(data?.usage?.[key])), el('p', { class: 'hint' }, comparison(data?.usage?.[key], data?.comparison?.usage?.[key], duration, partial, mode))));
    const lists = Object.entries(rankings).filter(([key]) => Array.isArray(data?.rankings?.[key]) && data.rankings[key].length).map(([key, label]) => {
      const rows = data.rankings[key];
      return card(label, rows.length ? el('ol', { class: 'summary-ranking' }, rows.map(row => el('li', {}, el('span', {}, typeof row.name === 'string' ? row.name : L('Adsız', 'Untitled')), el('span', { class: 'hint' }, L(`${number(row.count)} ${['apps', 'domains'].includes(key) ? 'saatlik kayıt' : ['tasks', 'projects'].includes(key) ? 'görev-gün' : 'olay'} · ${time(row.seconds)}${number(row.estimated_count) ? ` · ${number(row.estimated_count)} tahminî` : ''}`, `${number(row.count)} ${['apps', 'domains'].includes(key) ? 'hourly records' : ['tasks', 'projects'].includes(key) ? 'task-days' : 'events'} · ${time(row.seconds)}${number(row.estimated_count) ? ` · ${number(row.estimated_count)} estimated` : ''}`))))) : empty(L('Bu dönemde kayıt yok.', 'No records in this period.')));
    });
    results.replaceChildren(card(L('Olaylar', 'Events'), el('div', { class: 'summary-metrics' }, metrics), more(L('Sayılar nasıl okunur?', 'How to read these numbers'), L('Çalışma kaydı görev-gün sayısıdır; tamamlanan görev veya oturum sayısı değildir. Çalışma günleri kaynak takvimine, diğer olaylar kasanın saat dilimine (Veri sayfası) göre atanır; çalışma süreleri duvar saati veya kullanım süresine eklenecek süre değildir. İzleme süresi içerik süresi olabilir. Tahminî oyun olaylarının dağılımı gerçek oturum saatleri değildir.', 'A work record is a task-day count, not the number of finished tasks or sessions. Work days follow the source calendar, other events follow the vault time zone (Data page); work time isn’t wall-clock time and isn’t added to usage time. Watch time may be content length. The distribution of estimated game events isn’t real session hours.'))), card(L('Kullanım', 'Usage'), el('p', { class: 'hint' }, L('Uygulama ve domain süreleri ayrı gösterilir; çok cihazlı toplam duvar saati değildir.', 'App and domain time are shown separately; a multi-device total isn’t wall-clock time.')), el('div', { class: 'summary-metrics' }, usage)), card(L('Dönem dağılımı', 'Period distribution'), field('summary-kind', L('Olay türü', 'Event type'), kindInput), chart), lists.length ? el('div', { class: 'summary-rankings' }, lists) : card(L('Sıralamalar', 'Rankings'), empty(L('Bu dönemde kayıt yok.', 'No records in this period.'))));
    drawChart();
  };
  const load = async () => {
    if (disposed || ctx.signal?.aborted) return;
    cancel(); controller = new AbortController();
    const signal = controller.signal;
    const id = ++request;
    status.textContent = L('Özet yükleniyor…', 'Loading recap…'); results.replaceChildren();
    results.setAttribute('aria-busy', 'true');
    try {
      const params = new URLSearchParams({ year: String(year), limit: '10' });
      if (mode === 'month') params.set('month', String(month));
      const response = await jobs.load(`/v1/summary?${params}`, signal, () => { status.textContent = L('Özet hesaplanıyor…', 'Calculating recap…'); });
      if (disposed || id !== request || ctx.signal?.aborted) return;
      data = response; status.textContent = L(`${year}${mode === 'month' ? ` / ${String(month).padStart(2, '0')}` : ''} · ${zoneName()} / çalışma: kaynak takvimi`, `${year}${mode === 'month' ? ` / ${String(month).padStart(2, '0')}` : ''} · ${zoneName()} / work: source calendar`); draw();
    } catch (error) {
      if (disposed || id !== request || ctx.signal?.aborted || error.name === 'AbortError') return;
      data = null; cancel(); status.textContent = error.status === 422 ? L('Özetin işlem sınırı aşıldı. Yıllık görünüm yerine bir ay seçerek yeniden dene.', 'The recap exceeded the processing limit. Pick a month instead of the yearly view and try again.') : error.status === 409 ? L('Veri veya gizlilik ayarı değişti. Yenile düğmesiyle tekrar hesapla.', 'Data or a privacy setting changed. Recalculate with the Refresh button.') : error.status === 429 ? L('Özet hesabı meşgul. Biraz sonra Yenile düğmesini kullan.', 'The recap calculation is busy. Use Refresh in a moment.') : L('Özet yüklenemedi. Yeniden deneyebilirsin.', 'The recap couldn’t be loaded. You can try again.');
    } finally { if (!disposed && id === request) results.setAttribute('aria-busy', 'false'); }
  };
  const apply = (fetch = true) => {
    const y = Number(yearInput.value), m = Number(monthInput.value);
    if (!Number.isInteger(y) || y < 1970 || y > 9998 || (modeInput.value === 'month' && (!Number.isInteger(m) || m < 1 || m > 12))) { status.textContent = L('1970–9998 arasında yıl ve 1–12 arasında ay gir.', 'Enter a year between 1970–9998 and a month between 1–12.'); return false; }
    year = y; if (Number.isInteger(m) && m >= 1 && m <= 12) month = m;
    mode = modeInput.value === 'year' ? 'year' : 'month'; monthField.hidden = mode === 'year'; monthInput.disabled = monthField.hidden;
    if (fetch) load(); return true;
  };
  const move = delta => {
    if (!apply(false)) return;
    let y = year, m = month;
    if (mode === 'year') y += delta;
    else { m += delta; if (m < 1) { m = 12; y--; } if (m > 12) { m = 1; y++; } }
    if (y < 1970 || y > 9998) return;
    year = y; month = m; yearInput.value = String(y); monthInput.value = String(m); load();
  };
  modeInput.addEventListener('change', () => apply());
  kindInput.addEventListener('change', () => { if (Object.hasOwn(kinds, kindInput.value)) { kind = kindInput.value; drawChart(); } });
  const form = el('form', { class: 'summary-controls', onSubmit: event => { event.preventDefault(); apply(); } }, field('summary-mode', L('Dönem', 'Period'), modeInput), field('summary-year', L('Yıl', 'Year'), yearInput), monthField, el('button', { type: 'submit', class: 'primary' }, L('Dönemi göster', 'Show period')));
  const node = el('div', { class: 'page' }, heading(L('Özetler', 'Recaps'), L('Olaylar kasanın saat dilimine, çalışma kayıtları kaynağın mantıksal gün takvimine göre dönemlenir.', 'Events are grouped by the vault’s time zone; work records by the source’s logical day calendar.'), '07'), card(L('Dönem seçimi', 'Period selection'), form, actions(button(L('Önceki dönem', 'Previous period'), () => move(-1)), button(L('Sonraki dönem', 'Next period'), () => move(1)), button(L('Yenile', 'Refresh'), () => load()))), status, results);
  const dispose = () => { disposed = true; request++; cancel(); ctx.signal?.removeEventListener('abort', dispose); };
  ctx.signal?.addEventListener('abort', dispose, { once: true });
  load();
  return { node, dispose, onLive: name => {
    if (!disposed && ['usage', 'event', 'productivity', 'reconnect'].includes(name)) {
      request++; cancel(); data = null; results.replaceChildren(); results.setAttribute('aria-busy', 'false');
      status.textContent = L('Veriler değişti. Güncel özeti görmek için Yenile düğmesini kullan.', 'The data changed. Use Refresh to see the current recap.');
    }
  } };
}
