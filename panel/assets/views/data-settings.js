import { L } from '../i18n.js';
import { download } from '../api.js';
import { el, card, button, actions, field, errorBox, showError, submit, more } from './ui.js';

// ---- time zone (GET/PUT /v1/settings) ---------------------------------------------------------

const TIMEZONE_MESSAGES = {
  TIMEZONE_INVALID: L('Bu saat dilimi adı tanınmıyor. “Europe/Istanbul” gibi bir IANA adı yaz ya da listeden seç.', 'This time zone name isn’t recognised. Enter an IANA name like “Europe/Istanbul” or pick one from the list.'),
  TIMEZONE_UNAVAILABLE: L('Kayıtlı saat dilimi bu bilgisayarda yüklenemiyor (saat dilimi veritabanı eksik olabilir). Geçici olarak UTC seçebilirsin.', 'The saved time zone can’t be loaded on this computer (the time zone database may be missing). You can choose UTC for now.'),
};

/** Turkish text for a settings failure; unknown codes keep the generic message. */
export function timezoneError(error) {
  const code = typeof error?.code === 'string' ? error.code : '';
  return Object.hasOwn(TIMEZONE_MESSAGES, code) ? TIMEZONE_MESSAGES[code] : (error?.message || L('İşlem tamamlanamadı.', 'The action couldn’t be completed.'));
}

/** The browser's IANA zone names (plus UTC), or null when `Intl.supportedValuesOf` is missing. */
export function browserZones() {
  try {
    const list = typeof Intl.supportedValuesOf === 'function' ? Intl.supportedValuesOf('timeZone') : null;
    return Array.isArray(list) && list.length ? [...new Set(['UTC', ...list])] : null;
  } catch { return null; }
}

export function browserZone() {
  try { return Intl.DateTimeFormat().resolvedOptions().timeZone || ''; } catch { return ''; }
}

export function timezoneCard(ctx) {
  const alive = () => !ctx.signal?.aborted;
  const input = el('input', { type: 'text', maxlength: 128, autocomplete: 'off', spellcheck: 'false', autocapitalize: 'off', placeholder: 'Europe/Istanbul' });
  const zones = browserZones();
  const nodes = [];
  if (zones) {
    input.setAttribute('list', 'timezone-options');
    nodes.push(el('datalist', { id: 'timezone-options' }, zones.map(zone => el('option', { value: zone }))));
  }
  const error = errorBox();
  const current = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' }, L('Kayıtlı saat dilimi okunuyor…', 'Reading the saved time zone…'));
  const save = el('button', { type: 'submit', class: 'primary' }, L('Saat dilimini kaydet', 'Save time zone'));
  const useBrowser = button(L('Tarayıcımın saat dilimini kullan', 'Use my browser’s time zone'), () => {
    const zone = browserZone();
    if (!zone) { error.textContent = L('Tarayıcı saat dilimini bildirmiyor; adı elle yaz.', 'The browser doesn’t report its time zone; type the name.'); error.hidden = false; return; }
    error.hidden = true;
    input.value = zone;
    current.textContent = L(`Tarayıcı saat dilimi: ${zone}. Kullanmak için kaydet.`, `Browser time zone: ${zone}. Save to use it.`);
  });
  const form = el('form', { onSubmit: event => {
    event.preventDefault();
    return submit(save, error, async () => {
      const name = input.value.trim();
      if (!name) throw new Error(TIMEZONE_MESSAGES.TIMEZONE_INVALID);
      let result;
      try { result = await ctx.api('/v1/settings', { method: 'PUT', body: { timezone: name } }); }
      catch (failure) { throw failure.name === 'AbortError' ? failure : new Error(timezoneError(failure)); }
      if (!alive()) return;
      const saved = typeof result?.timezone === 'string' ? result.timezone : name;
      input.value = saved;
      current.textContent = L(`Kayıtlı saat dilimi: ${saved}`, `Saved time zone: ${saved}`);
      ctx.notify(L(`Saat dilimi kaydedildi: ${saved}. Özetler ve bugünkü sayılar yeni dilime göre yenileniyor.`, `Time zone saved: ${saved}. Recaps and today’s numbers are refreshing for the new zone.`));
      // Period boundaries come from the server; refresh what is already on screen.
      try { await ctx.refreshOverview?.(); } catch { /* the overview shows its own error */ }
    });
  } }, field('timezone-name', L('Saat dilimi (IANA adı)', 'Time zone (IANA name)'), input, zones ? L('Yazmaya başla; liste tarayıcının bildiği adları önerir.', 'Start typing; the list suggests names your browser knows.') : L('Tarayıcın listeyi vermiyor; adı elle yaz.', 'Your browser doesn’t provide the list; type the name.')), nodes, actions(save, useBrowser), current, error);
  ctx.api('/v1/settings').then(value => {
    if (!alive()) return;
    const zone = typeof value?.timezone === 'string' ? value.timezone : '';
    input.value = zone;
    current.textContent = zone ? L(`Kayıtlı saat dilimi: ${zone}`, `Saved time zone: ${zone}`) : '';
  }).catch(failure => {
    if (failure?.name === 'AbortError' || !alive()) return;
    current.textContent = '';
    showError(error, new Error(L(`Kayıtlı saat dilimi okunamadı. ${timezoneError(failure)}`, `Couldn’t read the saved time zone. ${timezoneError(failure)}`)));
  });
  return { node: card(L('Saat dilimi', 'Time zone'), el('p', {}, L('Günlük, haftalık, aylık ve yıllık dönem sınırları ve “bugün” bu saat dilimine göre hesaplanır. Olaylar her zaman UTC saklanır; yalnız sınırlar çevrilir.', 'Daily, weekly, monthly and yearly period boundaries and “today” are calculated in this time zone. Events are always stored in UTC; only the boundaries are converted.')), el('p', { class: 'hint' }, L('Varsayılan UTC’dir. Bu ayar senkronla diğer cihazlara taşınmaz; her cihazda ayrıca seç.', 'The default is UTC. This setting isn’t carried to other devices by sync; choose it on each device.')), form), input, save, useBrowser };
}

// ---- data export (GET /v1/export) ------------------------------------------------------------

export const EXPORT_KINDS = [
  ['event', L('Olaylar (dinleme, izleme, okuma, oyun…)', 'Events (listening, watching, reading, games…)')],
  ['usage', L('Saatlik uygulama ve domain kullanımı', 'Hourly app and domain usage')],
  ['snapshot', L('Anlık görüntüler (ör. Super Productivity görevleri)', 'Snapshots (e.g. Super Productivity tasks)')],
  ['source', L('Kaynaklar ve sır olmayan ayarları', 'Sources and non-secret settings')],
  ['setting', L('Kasa ayarları (saat dilimi)', 'Vault settings (time zone)')],
  ['view', L('Görünümler', 'Views')],
  ['view_rule', L('Görünüm kuralları', 'View rules')],
  ['store_rule', L('Saklamama kuralları', 'Do-not-store rules')],
  ['token', L('Token’lar (yalnız meta veri)', 'Tokens (metadata only)')],
  ['device', L('Cihazlar', 'Devices')],
  ['sync_device', L('Senkron cihazları', 'Sync devices')],
  ['pause', L('Duraklatma aralıkları', 'Pause periods')],
  ['media', L('Medya önbelleği (görsel baytları yok)', 'Media cache (no image bytes)')],
];
const RANGE_KINDS = new Set(['event', 'usage', 'pause']);

const EXPORT_MESSAGES = {
  EXPORT_BUSY: L('Başka bir dışa aktarma sürüyor. O bitince yeniden dene.', 'Another export is running. Try again when it finishes.'),
  EXPORT_FORMAT: L('Biçim geçersiz; NDJSON ya da CSV seç.', 'Invalid format; choose NDJSON or CSV.'),
  EXPORT_KIND: L('Kayıt türü geçersiz. CSV için tek bir tür seçmelisin.', 'Invalid record type. CSV needs exactly one type.'),
  EXPORT_RANGE: L('Tarih aralığı geçersiz; başlangıç bitişten önce olmalı.', 'Invalid date range; the start must be before the end.'),
};

/** Turkish text for an export failure (code first, then HTTP status). */
export function exportError(error) {
  const code = typeof error?.code === 'string' ? error.code : '';
  if (Object.hasOwn(EXPORT_MESSAGES, code)) return EXPORT_MESSAGES[code];
  if (error?.status === 429) return L(`Dakikada en fazla 5 dışa aktarma yapılabilir. ${Math.max(1, Number(error.retryAfter) || 60)} saniye sonra yeniden dene.`, `At most 5 exports per minute. Try again in ${Math.max(1, Number(error.retryAfter) || 60)} seconds.`);
  return error?.message || L('Dışa aktarma tamamlanamadı. Yeniden dene.', 'The export couldn’t be completed. Try again.');
}

const DAY = /^(\d{4})-(\d{2})-(\d{2})$/;
function dayStart(value, plusDays = 0) {
  const match = DAY.exec(value || '');
  if (!match) return null;
  const [year, month, day] = match.slice(1).map(Number);
  const check = new Date(Date.UTC(year, month - 1, day));
  if (check.getUTCFullYear() !== year || check.getUTCMonth() !== month - 1 || check.getUTCDate() !== day) return null; // e.g. 02-30
  return new Date(Date.UTC(year, month - 1, day + plusDays)).toISOString().replace('.000Z', 'Z');
}

/** Build the export URL from the form choices; throws `{code}` errors for choices the API would refuse.
 * `start` is the first day (UTC 00:00, inclusive); `end` is the last day, inclusive, so the API
 * receives the next UTC midnight (its `end` is exclusive). Dates apply to event/usage/pause only. */
export function exportUrl({ format = 'ndjson', kind = '', start = '', end = '' } = {}) {
  const fail = code => Object.assign(new Error(EXPORT_MESSAGES[code]), { code });
  if (!['ndjson', 'csv'].includes(format)) throw fail('EXPORT_FORMAT');
  if (kind && !EXPORT_KINDS.some(([value]) => value === kind)) throw fail('EXPORT_KIND');
  if (format === 'csv' && !kind) throw fail('EXPORT_KIND');
  const params = new URLSearchParams();
  if (format !== 'ndjson') params.set('format', format);
  if (kind) params.set('kind', kind);
  // The API ignores a range on other kinds, so it is not sent for them.
  if ((start || end) && (!kind || RANGE_KINDS.has(kind))) {
    const from = start ? dayStart(start) : null, to = end ? dayStart(end, 1) : null;
    if ((start && !from) || (end && !to) || (from && to && from >= to)) throw fail('EXPORT_RANGE');
    if (from) params.set('start', from);
    if (to) params.set('end', to);
  }
  const text = params.toString();
  return text ? `/v1/export?${text}` : '/v1/export';
}

function fileName(response, fallback) {
  const header = response.headers?.get?.('Content-Disposition') || '';
  const match = /filename="([A-Za-z0-9._-]{1,120})"/.exec(header);
  return match ? match[1] : fallback;
}

export function exportCard(ctx) {
  const alive = () => !ctx.signal?.aborted;
  const format = el('select', {}, el('option', { value: 'ndjson' }, L('NDJSON (tüm veri, tek dosya)', 'NDJSON (all data, one file)')), el('option', { value: 'csv' }, L('CSV (tek tür, tablo)', 'CSV (one type, table)')));
  const kind = el('select', {});
  const start = el('input', { type: 'date' });
  const end = el('input', { type: 'date' });
  const error = errorBox();
  const status = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const rangeHint = el('p', { class: 'hint' });
  const run = el('button', { type: 'submit', class: 'primary' }, L('Verimi indir', 'Download my data'));
  const rangeFields = el('div', { class: 'summary-controls' }, field('export-start', L('Başlangıç günü', 'Start day'), start), field('export-end', L('Bitiş günü (dahil)', 'End day (inclusive)'), end));
  const sync = () => {
    const csv = format.value === 'csv';
    const previous = kind.value;
    const options = csv ? EXPORT_KINDS : [['', L('Tümü', 'All')], ...EXPORT_KINDS];
    kind.replaceChildren(...options.map(([value, label]) => el('option', { value }, label)));
    kind.value = options.some(([value]) => value === previous) ? previous : options[0][0];
    const ranged = !kind.value || RANGE_KINDS.has(kind.value);
    start.disabled = end.disabled = !ranged;
    rangeFields.hidden = !ranged;
    rangeHint.textContent = !kind.value
      ? L('Tarih aralığı yalnız olaylara, kullanım saatlerine ve duraklatmalara uygulanır; diğer kayıtlar her zaman tam çıkar. Günler UTC’ye göredir. Boş bırakırsan hepsi gelir.', 'The date range only applies to events, usage hours and pauses; other records are always exported in full. Days are in UTC. Leave empty to get everything.')
      : ranged ? L('Günler UTC’ye göredir; boş bırakırsan tüm kayıtlar gelir.', 'Days are in UTC; leave empty to get all records.') : L('Bu tür için tarih aralığı yoktur; kayıtların tamamı çıkar.', 'This type has no date range; all records are exported.');
  };
  format.addEventListener('change', sync);
  kind.addEventListener('change', sync);
  const form = el('form', { onSubmit: event => {
    event.preventDefault();
    return submit(run, error, async () => {
      status.textContent = '';
      const url = exportUrl({ format: format.value, kind: kind.value, start: start.value, end: end.value });
      status.textContent = L('Dışa aktarma hazırlanıyor…', 'Preparing the export…');
      let blob, name;
      try {
        const response = await (ctx.download ?? download)(url, { signal: ctx.signal });
        name = fileName(response, `kapi-export.${format.value}`);
        blob = await response.blob();
      } catch (failure) {
        status.textContent = '';
        throw failure.name === 'AbortError' ? failure : Object.assign(new Error(exportError(failure)), { code: failure.code });
      }
      if (!alive()) return;
      const objectUrl = URL.createObjectURL(blob);
      const link = el('a', { href: objectUrl, download: name, hidden: true });
      document.body.append(link);
      link.click();
      link.remove();
      setTimeout(() => URL.revokeObjectURL(objectUrl), 60000);
      status.textContent = L(`${name} indirildi.${format.value === 'ndjson' ? ' Son satırı {"type":"end"} değilse dosya eksiktir.' : ''}`, `${name} downloaded.${format.value === 'ndjson' ? ' If the last line isn’t {"type":"end"}, the file is incomplete.' : ''}`);
    });
  } }, field('export-format', L('Biçim', 'Format'), format, L('NDJSON: satır başına bir kayıt, ilk satır özet, son satır bitiş işareti. CSV: Excel ve tablolar için, tek tür.', 'NDJSON: one record per line, the first line is a summary, the last line an end marker. CSV: for Excel and spreadsheets, one type.')), field('export-kind', L('Kayıt türü', 'Record type'), kind), rangeFields, rangeHint, actions(run), status, error);
  sync();
  return { node: card(L('Verimi indir', 'Download my data'), el('p', {}, L('Kasandaki okunabilir veriyi bir dosyaya al: olaylar, kullanım saatleri, kaynak ve görünüm ayarları, token meta verisi, cihazlar. Bu tam bir yedek değildir; kasa dosyası ve anahtar dosyası yedeğin yerini tutar.', 'Save the readable data in your vault to a file: events, usage hours, source and view settings, token metadata, devices. This isn’t a full backup; the vault file and the key file are your backup.')), more(L('Neler dosyaya girmez?', 'What isn’t included?'), L('Parolalar, kurtarma anahtarı, API anahtarları ve OAuth token’ları, senkron anahtarları, oturum çerezleri, token özetleri ve görsel baytları hiçbir biçimde çıkmaz. Zaman damgaları UTC kalır. Aynı anda tek dışa aktarma çalışır, dakikada en fazla 5 istek yapılabilir; dosya indirme bitene kadar tarayıcı belleğinde toplanır.', 'Passwords, the recovery key, API keys and OAuth tokens, sync keys, session cookies, token hashes and image bytes are never exported. Timestamps stay in UTC. Only one export runs at a time, at most 5 requests per minute; the file is assembled in browser memory until the download finishes.')), form), format, kind, start, end, run };
}
