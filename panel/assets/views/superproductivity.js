import { L } from '../i18n.js';
import { stateLabel } from '../format.js';
import { el, card, button, actions, check, field, errorBox, submit, confirmAction, more } from './ui.js';
import { reasonText, knownReason, fieldReasonText } from './reasons.js';

// Tarayıcının saat dilimi; yalnız hiç ayarlanmamış (varsayılan UTC) kaynakta öneri olarak kullanılır.
const browserZone = () => {
  try {
    const zone = Intl.DateTimeFormat().resolvedOptions().timeZone;
    return typeof zone === 'string' && /^[A-Za-z][A-Za-z0-9_+-]*(?:\/[A-Za-z0-9_+-]+){0,2}$/.test(zone) ? zone : null;
  } catch { return null; }
};

export async function superproductivityCard(ctx) {
  let response;
  try { response = await ctx.api('/v1/sources/superproductivity'); }
  catch { throw new Error(L('Super Productivity ayarları okunamadı.', 'Super Productivity settings couldn’t be read.')); }
  if (!response?.settings || typeof response.settings !== 'object' || Array.isArray(response.settings)) throw new Error(L('Super Productivity ayarları okunamadı.', 'Super Productivity settings couldn’t be read.'));
  let disposed = false, closeDialog = () => {};
  const pending = new Set();
  const settings = { ...response.settings };
  delete settings.token; delete settings.token_set;
  const enabled = check('sp-enabled', L('Super Productivity’den veri al', 'Collect data from Super Productivity'), settings.enabled, L('Görevler ve günlük çalışma süreleri yalnız okunur.', 'Tasks and daily work time are only read.'));
  const base = el('input', { type: 'text', required: true, value: settings.base_url, placeholder: 'http://127.0.0.1:3876', spellcheck: 'false' });
  const poll = el('input', { type: 'number', min: 15, max: 3600, step: 1, required: true, value: settings.poll_seconds });
  const suggested = !settings.enabled && settings.timezone === 'UTC' ? browserZone() : null;
  const timezone = el('input', { type: 'text', required: true, value: suggested ?? settings.timezone, placeholder: 'Europe/Istanbul' });
  const day = el('input', { type: 'number', min: 0, max: 23, step: 1, required: true, value: settings.day_start_hour });
  const token = el('input', { type: 'password', autocomplete: 'new-password' });
  const badge = el('span', { class: 'badge' });
  const reason = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const saved = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const error = errorBox(), testResult = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  function update(current) {
    const fresh = current?.settings;
    if (!fresh || typeof fresh !== 'object' || Array.isArray(fresh)) throw new Error(L('Super Productivity yanıtı okunamadı.', 'The Super Productivity response couldn’t be read.'));
    Object.assign(settings, fresh); delete settings.token; delete settings.token_set;
    enabled.input.checked = Boolean(settings.enabled); base.value = settings.base_url; poll.value = settings.poll_seconds;
    timezone.value = settings.timezone; day.value = settings.day_start_hour;
    token.placeholder = fresh.token_set ? L('Token kayıtlı', 'Token saved') : L('Token kayıtlı değil', 'No token saved');
    badge.textContent = stateLabel(current.status?.state);
    reason.textContent = current.status?.reason ? reasonText(current.status.reason) : '';
  }
  update(response);
  if (suggested) timezone.value = suggested;
  function wipe(body) { token.value = ''; if (body) delete body.token; }
  function candidate() { const body = {}; if (token.value.trim()) body.token = token.value.trim(); return body; }
  async function request(path, options = {}) {
    if (disposed || ctx.signal?.aborted) { wipe(options.body); throw new DOMException(L('İptal edildi', 'Cancelled'), 'AbortError'); }
    const body = options.body; if (body) pending.add(body);
    try {
      const result = await ctx.api(path, options);
      if (disposed || ctx.signal?.aborted) throw new DOMException(L('İptal edildi', 'Cancelled'), 'AbortError');
      return result;
    } catch (err) {
      if (disposed || ctx.signal?.aborted || err.name === 'AbortError') throw new DOMException(L('İptal edildi', 'Cancelled'), 'AbortError');
      const known = err?.status === 400 ? fieldReasonText(err.reason) : null;
      throw new Error(known ?? L('Super Productivity işlemi tamamlanamadı. Ayarları kontrol edip yeniden dene.', 'The Super Productivity action couldn’t be completed. Check the settings and try again.'));
    } finally { wipe(body); pending.delete(body); }
  }
  const save = el('button', { type: 'submit', class: 'primary' }, L('Ayarları kaydet', 'Save settings'));
  const test = button(L('Bağlantıyı dene', 'Test connection'), () => submit(test, testResult, async () => {
    testResult.hidden = false; testResult.textContent = L('Bağlantı deneniyor…', 'Testing connection…');
    const result = await request('/v1/sources/superproductivity/test', { method: 'POST', body: { base_url: base.value, ...candidate() } });
    testResult.textContent = result?.ok === true ? L('Bağlantı çalışıyor. Ayarlar kaydedilmedi.', 'The connection works. Settings weren’t saved.') : (knownReason(result?.reason) ?? L('Bağlantı kontrol edilemedi. Ayarları kontrol et.', 'Couldn’t check the connection. Check the settings.'));
  }));
  const form = el('form', { class: 'settings-form', onSubmit: event => {
    event.preventDefault(); submit(save, error, async () => {
      saved.textContent = '';
      const body = { ...settings, enabled: enabled.input.checked, base_url: base.value, poll_seconds: Number(poll.value), timezone: timezone.value, day_start_hour: Number(day.value), ...candidate() };
      const current = await request('/v1/sources/superproductivity', { method: 'PUT', body });
      update(current); saved.textContent = L('Ayarlar kaydedildi.', 'Settings saved.'); ctx.refreshOverview();
    });
  } }, enabled.node,
  field('sp-base', L('Yerel API adresi', 'Local API address'), base, L('Örnek: http://127.0.0.1:3876. Yalnız bu bilgisayarın adresi kabul edilir.', 'Example: http://127.0.0.1:3876. Only this computer’s address is accepted.')),
  field('sp-token', 'Token', token, L('Yalnız yazılır; değiştirmeyeceksen boş bırak.', 'Write-only; leave it empty if you’re not changing it.')),
  more(L('Nereden alırım?', 'Where do I get it?'), el('p', {}, L('Super Productivity’nin ayarlarında yerel REST API’yi etkinleştir. Uygulama sana yerel bir adres (genelde http://127.0.0.1:3876) ve gerekiyorsa bir token verir; ikisini buraya gir. Super Productivity açık olmalı.', 'Turn on the local REST API in Super Productivity’s settings. The app gives you a local address (usually http://127.0.0.1:3876) and, if needed, a token; enter both here. Super Productivity must be running.'))),
  more(L('Gelişmiş', 'Advanced'),
    field('sp-poll', L('Yoklama aralığı (saniye)', 'Polling interval (seconds)'), poll, L('15–3600 saniye.', '15–3600 seconds.')),
    field('sp-timezone', L('Saat dilimi', 'Time zone'), timezone, L('Super Productivity ile aynı IANA saat dilimini gir (örnek: Europe/Istanbul). Varsayılan: bu tarayıcının saat dilimi.', 'Enter the same IANA time zone as in Super Productivity (example: Europe/Istanbul). Default: this browser’s time zone.')),
    field('sp-day', L('Gün başlangıcı (saat)', 'Day start (hour)'), day, L('Super Productivity’deki mantıksal gün başlangıcı; 0–23. Varsayılan: 0.', 'The logical day start in Super Productivity; 0–23. Default: 0.'))), error, actions(save, test), testResult, saved);
  const remove = button(L('kapi’deki Super Productivity verisini sil', 'Delete Super Productivity data in kapi'), () => {
    if (disposed) return; closeDialog();
    closeDialog = confirmAction({ title: L('Super Productivity verisi silinsin mi?', 'Delete Super Productivity data?'), description: L('Yalnız kapi’deki görev ve çalışma kayıtları silinir. Super Productivity verileri ve kayıtlı token korunur. Kaynak açıksa kayıtlar yeniden gelebilir.', 'Only the task and work records in kapi are deleted. Super Productivity data and the saved token are kept. If the source is on, the records may come back.'), label: L('Veriyi sil', 'Delete data'), notify: ctx.notify, action: async () => {
      const result = await request('/v1/sources/superproductivity/data', { method: 'DELETE' });
      ctx.notify(L(`${Number.isFinite(result?.deleted) ? result.deleted : 'İlgili'} kayıt silindi.`, `${Number.isFinite(result?.deleted) ? result.deleted : 'The related'} records deleted.`)); ctx.refreshOverview();
    } });
  }, 'danger-outline');
  const dispose = () => { if (disposed) return; disposed = true; wipe(); for (const body of pending) wipe(body); pending.clear(); closeDialog(); ctx.signal?.removeEventListener('abort', dispose); };
  ctx.signal?.addEventListener('abort', dispose, { once: true });
  if (ctx.signal?.aborted) dispose();
  return { node: card('Super Productivity', el('div', { class: 'section-meta' }, el('span', { class: 'eyebrow' }, L('Çalışma', 'Work')), badge), el('p', {}, L('Görevler ve günlük çalışma süreleri kapi’ye aktarılır; Super Productivity’ye yazılmaz.', 'Tasks and daily work time are imported into kapi; nothing is written to Super Productivity.')), reason, form, actions(remove)), dispose };
}
