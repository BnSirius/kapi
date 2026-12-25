import { L, locale } from '../i18n.js';
import { ago } from '../format.js';
import { el, text, heading, card, button, actions, field, empty, errorBox, submit, explain, confirmAction, more } from './ui.js';
import { leaveCard, leaveRequestsCard, pushCard } from './sync-leave.js';
import { fingerprintBlock, groupFingerprint, messageBox, pasteField, roleLabel } from './sync-text.js';
import { connectComputer } from './connect-computer.js';

const FOLDER_NOTE = L('Klasör yolu, kapi’yi çalıştıran bilgisayardadır; tarayıcıyı açtığın cihazdaki bir yol değildir. Tam (mutlak) bir yol yaz, örneğin /home/kullanıcı/Syncthing/kapi. Klasör yoksa oluşturulur.', 'The folder path is on the computer running kapi, not on the device where you opened the browser. Enter a full (absolute) path, for example /home/user/Syncthing/kapi. The folder is created if it doesn’t exist.');
const post = (ctx, path, body = {}) => ctx.api(path, { method: 'POST', body });
const modeOf = status => (status?.left_group === true ? 'left' : !status?.enabled ? 'off' : status.owner ? 'owner' : 'member');

function pairs(items) {
  return el('dl', { class: 'kv' }, items.filter(Boolean).map(([term, value]) => el('div', {}, el('dt', {}, term), el('dd', {}, value))));
}

const num = n => (Number(n) || 0).toLocaleString(locale());

function bytesText(n) {
  const v = Number(n) || 0;
  if (v < 1024) return L(`${v} bayt`, `${v} bytes`);
  if (v < 1024 * 1024) return `${(v / 1024).toLocaleString(locale(), { maximumFractionDigits: 1 })} KB`;
  if (v < 1073741824) return `${(v / 1048576).toLocaleString(locale(), { maximumFractionDigits: 1 })} MB`;
  return `${(v / 1073741824).toLocaleString(locale(), { maximumFractionDigits: 1 })} GB`;
}

/** Ö4 (K47): VDS'nin diğer cihazlardan sakladığı veri; `status.relay` yoksa (sunucu rolü değil) bölüm çizilmez. */
export function relayCard(relay) {
  if (!relay || typeof relay !== 'object') return null;
  const total = Number(relay.disk_total_bytes), free = Number(relay.disk_free_bytes);
  const hasDisk = relay.disk_total_bytes != null && relay.disk_free_bytes != null && total > 0 && free >= 0;
  const used = hasDisk ? Math.min(total, Math.max(0, total - free)) : 0;
  const full = relay.near_full === true;
  const kids = [
    el('h2', {}, L('VDS’de saklanan veri', 'Data stored on your server (VPS/VDS)')),
    el('p', { class: 'relay-stored' }, L(`Diğer cihazlardan saklanan veri: ${bytesText(relay.bytes)} (${num(relay.packets)} paket)`, `Data stored from other devices: ${bytesText(relay.bytes)} (${num(relay.packets)} packets)`)),
  ];
  if (full) kids.push(el('p', { class: 'relay-warning source-card-notice', role: 'alert' }, L('VDS diski dolmak üzere; veri kendiliğinden silinmez. Yer açmazsan yeni paketler kabul edilemeyebilir.', 'Your server’s disk is almost full; data is not deleted automatically. If you do not free up space, new packages may not be accepted.')));
  if (hasDisk) kids.push(el('div', { class: 'relay-disk', 'data-full': full ? 'true' : 'false' },
    el('meter', { min: 0, max: total, value: used, 'aria-label': L('VDS disk doluluğu', 'Server disk usage') }),
    el('p', { class: 'hint' }, L(`Disk: ${bytesText(used)} dolu, ${bytesText(free)} boş (toplam ${bytesText(total)})`, `Disk: ${bytesText(used)} used, ${bytesText(free)} free (${bytesText(total)} total)`))));
  return el('section', { class: 'card relay-card', 'data-relay': full ? 'near-full' : 'ok' }, ...kids);
}

/** Senkron kuyruğunun üst sınırı (sunucu tarafı, kayıt). */
export const QUEUE_LIMIT = 100000;
const STALE_SCAN_S = 15 * 60;

/**
 * Senkronun sağlık özeti: en kötü düzey ve okunur nedenler. Saf işlev (test edilir); `now` saniye.
 * Her neden isteğe bağlı bir eylem taşır: `resume` (çalıştırıcıyı sürdür), `capsule`, `requests`, `activitywatch`.
 */
export function syncHealth(s, now = Date.now() / 1000) {
  const items = [];
  const add = (level, message, action) => items.push({ level, message, action });
  if (!s?.enabled) return { level: 'off', items };
  const queue = s.queue || {};
  if (s.fork_revision != null) add('bad', L(`Kontrol zincirinde çatallanma var (revizyon ${text(s.fork_revision)}); yeni veri uygulanmıyor.`, `The control chain has forked (revision ${text(s.fork_revision)}); new data isn’t applied.`));
  if (s.worker?.error) add('bad', L(`Eşitleme hata verdi: ${s.worker.error}.`, `The worker reported an error: ${s.worker.error}.`));
  if (queue.privacy_blocked) add('bad', L('Bir mahremiyet işlemi nedeniyle dışa yazma durdu.', 'Export stopped because of a privacy action.'));
  const nameOf = id => (s.devices || []).find(d => d.device_id === id)?.name || id;
  for (const item of s.halted || []) add('bad', L(`“${text(nameOf(item.author))}” cihazının paketleri durduruldu (${text(item.code)}).`, `Packages from “${text(nameOf(item.author))}” were stopped (${text(item.code)}).`));
  if (!s.worker_on) add('warn', L('Eşitleme durduruldu: bu cihaz klasöre yazmıyor ve okumuyor; kayıtlar kuyrukta birikiyor.', 'The worker is stopped: this device neither writes to nor reads the folder; records pile up in the queue.'), 'resume');
  else if (typeof s.worker?.scan_at !== 'number') add('warn', L('Henüz tarama yapılmadı; kapi çalışırken klasör taranır.', 'No scan yet; the folder is scanned while kapi runs.'));
  else if (now - s.worker.scan_at > STALE_SCAN_S) add('warn', L(`Son tarama ${ago(s.worker.scan_at * 1000)}; kapi çalışıyor mu?`, `Last scan ${ago(s.worker.scan_at * 1000)}; is kapi running?`));
  const waiting = Object.values(s.waits || {}).reduce((a, n) => a + (Number(n) || 0), 0);
  if (waiting > 0) add('warn', L(`${waiting} paket sırasını bekliyor; klasör diğer cihazlardan eşitlenince uygulanır.`, `${waiting} packages are waiting their turn; they apply once the folder syncs from the other devices.`));
  if ((queue.records || 0) >= QUEUE_LIMIT * 0.8) add('warn', L(`Kuyruk dolmak üzere (${num(queue.records)} / ${num(QUEUE_LIMIT)} kayıt); eşitlemeyi sürdürüp klasörün eşitlenmesini bekle.`, `The queue is nearly full (${num(queue.records)} / ${num(QUEUE_LIMIT)} records); resume the worker and let the folder sync.`));
  for (const item of s.baseline || []) add('info', L(`Geçmiş aktarımı sürüyor: ${text(item.source)} (${text(item.phase)}); bu sürede kaynak toplayıcı duraklar.`, `History export in progress: ${text(item.source)} (${text(item.phase)}); the source collector pauses meanwhile.`));
  if (s.push && s.push.server_status && s.push.server_status !== 'active') add('warn', L('Gönderim hedefi olan sunucu grupta etkin değil.', 'The push target server isn’t active in the group.'));
  if (s.owner && (s.leave_requests || []).length) add('info', L(`${s.leave_requests.length} cihazın ayrılması otomatik tamamlanıyor.`, `${s.leave_requests.length} ${s.leave_requests.length === 1 ? 'device’s departure is' : 'devices’ departures are'} being completed automatically.`), 'requests');
  if (s.owner && s.leave_auto?.error) add('warn', L('Bir üyenin ayrılması otomatik tamamlanamadı; kapi yeniden dener, takılırsa “Şimdi tamamla”.', 'A member’s departure couldn’t be completed automatically; kapi retries, use “Complete now” if it stays stuck.'), 'requests');
  if (s.owner && s.activitywatch_missing > 0) add('warn', L(`${text(s.activitywatch_missing)} cihazın ActivityWatch kaynağı yok.`, `${text(s.activitywatch_missing)} devices have no ActivityWatch source.`), 'activitywatch');
  const level = items.some(i => i.level === 'bad') ? 'bad' : items.some(i => i.level === 'warn') ? 'warn' : 'ok';
  return { level, items };
}

/** Kayıtların yolculuğu: kuyruk başı → mühürlendi → klasöre yayımlandı → (varsa) sunucu aldı. */
export function syncPipeline(s) {
  const q = s?.queue || {};
  const head = Number(q.head) || 0;
  const steps = [
    { key: 'written', label: L('Kaydedildi', 'Recorded'), seq: head },
    { key: 'sealed', label: L('Şifrelendi', 'Sealed'), seq: Number(q.sealed_through) || 0 },
    { key: 'published', label: L('Klasöre yazıldı', 'In the folder'), seq: Number(q.published_through) || 0 },
  ];
  if (s?.push) steps.push({ key: 'server', label: L('Sunucu aldı', 'Server has it'), seq: Number(s.push.acked_through) || 0 });
  return steps.map(step => ({ ...step, behind: Math.max(0, head - step.seq) }));
}

function scanText(worker) {
  if (!worker || typeof worker.scan_at !== 'number') return L('henüz yok (kapi çalışırken taranır)', 'not yet (scanned while kapi is running)');
  return new Date(worker.scan_at * 1000).toLocaleString(locale());
}

export async function syncView(ctx) {
  let disposed = false, status = await ctx.api('/v1/sync/status', {}), mode = modeOf(status);
  let closeDialog = () => {}, timer = null;
  const alive = () => !disposed && !ctx.signal?.aborted;
  const boxes = [];
  const abortControllers = new Set();
  const trackAbort = () => {
    const controller = new AbortController();
    abortControllers.add(controller);
    return { controller, done: () => abortControllers.delete(controller) };
  };
  const abortAll = () => { for (const controller of abortControllers) controller.abort(); abortControllers.clear(); };
  const secret = (label, hint) => { const box = messageBox(label, hint); boxes.push(box); return box; };
  const wipeAll = () => { abortAll(); for (const box of boxes) box.wipe(); boxes.length = 0; };

  const statusHost = el('div', { class: 'stack' });
  const body = el('div', { class: 'stack' });
  const root = el('div', { class: 'page' });

  // `devices`: also redraw the device list (after an action that changes it); the periodic
  // refresh leaves it alone so a shown capsule is never wiped under the user's hands.
  async function refresh(devices = false) {
    const next = await ctx.api('/v1/sync/status', {});
    if (!alive()) return;
    status = next;
    if (modeOf(next) !== mode) { mode = modeOf(next); draw(); } else { drawStatus(devices); drawExtras(false); }
  }
  const refreshQuiet = devices => refresh(devices).catch(() => {});
  const statusCardHost = el('div', {});
  const deviceHost = el('div', {});
  const revocationHost = el('div', { class: 'stack' });
  statusHost.append(statusCardHost, deviceHost, revocationHost);
  // Ayrılma / push kartları form taslağı taşır: yalnız içerikleri değişince yeniden çizilir (15 sn'lik yenileme taslağı silmez).
  const leaveHost = el('div', { class: 'stack' }), requestsHost = el('div', { class: 'stack' }), pushHost = el('div', { class: 'stack' });
  let extrasSig = '';
  const handle = {
    server: () => isServer(), alive, notify: (...args) => ctx.notify(...args), post: (path, payload) => post(ctx, path, payload), api: (path, options) => ctx.api(path, options),
    refresh: devices => refresh(devices), setDialog: close => { closeDialog = close; }, showRevocation: result => showRevocation(revocationHost, result),
  };
  function drawExtras(force) {
    const s = status;
    const sig = JSON.stringify([mode, s?.leave, s?.leave_options, s?.leave_requests, s?.leave_auto, s?.push, (s?.devices || []).map(d => [d.device_id, d.name])]);
    if (!force && sig === extrasSig) return;
    extrasSig = sig;
    const active = mode === 'owner' || mode === 'member';
    requestsHost.replaceChildren(...(active && mode === 'owner' ? [leaveRequestsCard(handle, s)] : []).filter(Boolean));
    leaveHost.replaceChildren(...(active && mode === 'member' ? [leaveCard(handle, s)] : []).filter(Boolean));
    // Sunucu rolünde (VDS) "sunucuya gönderme" anlamsızdır: bu sunucu gönderilen verinin kendisini saklar.
    pushHost.replaceChildren(...(active && !isServer() ? [pushCard(handle, s)] : []));
  }

  // ---- status ------------------------------------------------------------------------------
  function drawStatus(devices = true) {
    const s = status;
    relayHost.replaceChildren(...[isServer() ? relayCard(s?.relay) : null].filter(Boolean));
    if (!s?.enabled || mode === 'left') { statusCardHost.replaceChildren(); deviceHost.replaceChildren(); return; }
    const toggleError = errorBox();
    const toggle = button(s.worker_on ? L('Eşitlemeyi durdur', 'Stop the worker') : L('Eşitlemeyi sürdür', 'Resume the worker'), () => submit(toggle, toggleError, async () => {
      await post(ctx, s.worker_on ? '/v1/sync/disable' : '/v1/sync/resume');
      await refresh();
      ctx.notify(s.worker_on ? L('Eşitleme bu cihazda durduruldu.', 'The sync worker was stopped on this device.') : L('Eşitleme sürdürüldü.', 'The sync worker was resumed.'));
    }, { explain }), s.worker_on ? 'secondary' : 'primary');
    const folder = el('input', { type: 'text', id: 'sync-folder', maxlength: 4096, autocomplete: 'off', spellcheck: 'false', value: s.folder || '' });
    const folderError = errorBox();
    const save = el('button', { type: 'submit', class: 'secondary' }, L('Klasörü değiştir', 'Change folder'));
    const folderForm = el('form', { onSubmit: event => {
      event.preventDefault();
      return submit(save, folderError, async () => {
        const value = folder.value.trim();
        if (!value) { folder.setCustomValidity?.(L('Klasör yolunu yaz.', 'Enter the folder path.')); folder.reportValidity?.(); return; }
        await ctx.api('/v1/sync/folder', { method: 'PUT', body: { folder: value } });
        await refresh();
        ctx.notify(L('Senkron klasörü güncellendi.', 'Sync folder updated.'));
      }, { explain });
    } }, field('sync-folder-field', L('Senkron klasörü', 'Sync folder'), folder, FOLDER_NOTE), actions(save), folderError);
    folder.addEventListener('input', () => folder.setCustomValidity?.(''));
    const queue = s.queue || {};
    const waits = Object.entries(s.waits || {});
    const health = syncHealth(s);
    const self = s.devices?.find(d => d.is_self);
    const badges = [el('span', { class: s.worker_on ? 'badge good' : 'badge warn' }, s.worker_on ? L('Eşitleme açık', 'Worker active') : L('Eşitleme durduruldu', 'Worker stopped')), el('span', { class: 'badge' }, s.owner ? L('Bu cihaz grubun sahibi', 'This device is the owner') : L('Bu cihaz üye', 'This device is a member'))];
    const refreshButton = button(L('Şimdi yenile', 'Refresh now'), () => submit(refreshButton, toggleError, async () => { await refresh(true); ctx.notify(L('Senkron durumu yenilendi.', 'Sync status refreshed.')); }, { explain }));
    const jump = { resume: () => toggle.handlers?.click?.() ?? toggle.click?.(), requests: () => requestsHost.scrollIntoView?.({ behavior: 'smooth', block: 'start' }), activitywatch: () => body.querySelector?.('.sync-aw')?.scrollIntoView?.({ behavior: 'smooth' }) };
    const actionLabel = { resume: L('Sürdür', 'Resume'), requests: L('Onaylara git', 'Go to approvals'), activitywatch: L('Kaynağı ver', 'Grant source') };
    const headline = { ok: L('Senkron sağlıklı', 'Sync is healthy'), warn: L('Dikkat gerekiyor', 'Needs attention'), bad: L('Senkron durdu', 'Sync is blocked') }[health.level];
    const sub = [
      L(`Son tarama ${typeof s.worker?.scan_at === 'number' ? ago(s.worker.scan_at * 1000) : 'henüz yok'}`, `Last scan ${typeof s.worker?.scan_at === 'number' ? ago(s.worker.scan_at * 1000) : 'not yet'}`),
      L(`bu oturumda ${text(s.worker?.applied_total, '0')} paket uygulandı`, `${text(s.worker?.applied_total, '0')} packages applied this session`),
      L(`${(s.devices || []).filter(d => d.status === 'active').length} etkin cihaz`, `${(s.devices || []).filter(d => d.status === 'active').length} active devices`),
    ].join(' · ');
    const healthBand = el('section', { class: 'card sync-health', 'data-level': health.level, 'aria-labelledby': 'sync-health-title' },
      el('div', { class: 'sync-health__head' },
        el('span', { class: 'sync-health__dot', 'aria-hidden': 'true' }),
        el('div', { class: 'sync-health__text' }, el('h2', { id: 'sync-health-title' }, headline), el('p', { class: 'hint' }, sub)),
        el('div', { class: 'actions sync-health__actions' }, refreshButton, toggle)),
      el('div', { class: 'badges' }, badges),
      health.items.length ? el('ul', { class: 'sync-issues' }, health.items.map(item => el('li', { class: 'sync-issue', 'data-level': item.level },
        el('span', { class: 'sync-issue__mark', 'aria-hidden': 'true' }, item.level === 'bad' ? '!' : item.level === 'warn' ? '•' : 'i'),
        el('span', {}, item.message),
        item.action && jump[item.action] ? button(actionLabel[item.action], () => jump[item.action]()) : null))) : el('p', { class: 'sync-ok' }, L('Her şey yolunda: kayıtlar klasöre yazılıyor ve diğer cihazlardan gelenler uygulanıyor.', 'All good: records are written to the folder and those from other devices are applied.')),
      toggleError);

    // Cihaz haritası: bu cihaz → ortak klasör → diğer cihazlar (ve varsa gönderim sunucusu).
    const others = (s.devices || []).filter(d => !d.is_self);
    const node = (d, extra) => el('li', { class: 'sync-node', 'data-state': d.status !== 'active' ? 'revoked' : d.left ? 'left' : 'active' },
      el('span', { class: 'sync-node__dot', 'aria-hidden': 'true' }),
      el('span', { class: 'sync-node__text' }, el('strong', {}, text(d.name, L('Adsız cihaz', 'Unnamed device'))), el('span', { class: 'hint' }, [d.role === 'server' ? L('sunucu', 'server') : L('masaüstü', 'desktop'), d.status !== 'active' ? L('iptal edildi', 'revoked') : d.left ? L('ayrıldı', 'left') : L('etkin', 'active'), extra].filter(Boolean).join(' · '))));
    const pushServer = s.push ? others.find(d => d.device_id === s.push.server_device_id) : null;
    const map = el('section', { class: 'card sync-map-card' }, el('h2', {}, L('Cihaz haritası', 'Device map')),
      el('div', { class: 'sync-map', role: 'group', 'aria-label': L('Bu cihaz, ortak klasör ve diğer cihazlar', 'This device, the shared folder and other devices') },
        el('ul', { class: 'sync-map__col sync-map__self' }, node(self || { name: L('Bu cihaz', 'This device'), status: 'active', role: 'desktop' }, s.owner ? L('sahip', 'owner') : L('üye', 'member'))),
        el('div', { class: 'sync-map__folder', 'data-on': s.worker_on ? 'true' : 'false' },
          el('span', { class: 'sync-map__folder-icon', 'aria-hidden': 'true' }),
          el('strong', {}, L('Ortak klasör', 'Shared folder')),
          el('span', { class: 'hint mono' }, text(s.folder)),
          el('span', { class: 'hint' }, s.worker_on ? L('akış açık', 'flowing') : L('akış durdu', 'paused'))),
        el('ul', { class: 'sync-map__col' }, others.length ? others.map(d => node(d, pushServer && d.device_id === pushServer.device_id ? L('gönderim hedefi', 'push target') : null)) : el('li', { class: 'sync-node', 'data-state': 'empty' }, el('span', { class: 'hint' }, s.owner ? L('Henüz başka cihaz yok; aşağıdan ekle.', 'No other device yet; add one below.') : L('Başka cihaz görünmüyor.', 'No other device visible.'))))));

    // Kayıtların yolculuğu ve kuyruk doluluğu.
    const steps = syncPipeline(s);
    const head = Math.max(1, steps[0].seq);
    const meter = (value, max, label, opts = {}) => el('meter', { min: 0, max, value, low: opts.low, high: opts.high, optimum: opts.optimum, 'aria-label': label });
    const pipeline = el('section', { class: 'card sync-flow-card' }, el('h2', {}, L('Kayıtların yolculuğu', 'Where your records are')),
      el('p', { class: 'hint' }, L('Her kayıt sırayla şifrelenir, klasöre yazılır ve klasör eşitlenince diğer cihazlara ulaşır.', 'Each record is sealed (encrypted), written to the folder and reaches the other devices once the folder syncs.')),
      el('ol', { class: 'sync-flow' }, steps.map(step => el('li', { class: 'sync-flow__step', 'data-behind': step.behind > 0 ? 'true' : 'false' },
        el('span', { class: 'sync-flow__label' }, step.label),
        el('strong', { class: 'sync-flow__value mono' }, `#${num(step.seq)}`),
        meter(step.seq, head, L(`${step.label}: ${step.seq} / ${head}`, `${step.label}: ${step.seq} / ${head}`)),
        el('span', { class: 'hint' }, step.key === 'written' ? L('son kayıt', 'latest') : step.behind > 0 ? L(`${num(step.behind)} kayıt geride`, `${num(step.behind)} behind`) : L('güncel', 'up to date'))))),
      el('div', { class: 'sync-queue' },
        el('span', { class: 'sync-flow__label' }, L('Kuyruk', 'Queue')),
        meter(Number(queue.records) || 0, QUEUE_LIMIT, L('Kuyruk doluluğu', 'Queue fill'), { low: QUEUE_LIMIT * 0.5, high: QUEUE_LIMIT * 0.8, optimum: 0 }),
        el('span', { class: 'hint' }, L(`${num(queue.records)} kayıt · ${bytesText(queue.bytes)} · sınır ${num(QUEUE_LIMIT)}`, `${num(queue.records)} records · ${bytesText(queue.bytes)} · limit ${num(QUEUE_LIMIT)}`))));

    const server = isServer();
    const technical = (...lead) => more(L('Teknik ayrıntılar', 'Technical details'), ...lead, el('div', { class: 'status-fingerprint' }, fingerprintBlock(L('Grup parmak izi', 'Group fingerprint'), s.fingerprint)), pairs([
        [L('Bu cihaz', 'This device'), server ? text(self?.name, L('Bu sunucu', 'This server')) : `${text(self?.name, L('Bu cihaz', 'This device'))} · ${text(s.device_id)}`],
        [L('Son tarama', 'Last scan'), scanText(s.worker)],
        [L('Kontrol revizyonu / anahtar dönemi', 'Control revision / key epoch'), `${text(s.control_revision)} / ${text(s.key_epoch)}`],
        [L('Kuyruk', 'Queue'), L(`${text(queue.records)} kayıt · ${text(queue.bytes)} bayt · son sıra ${text(queue.head)}`, `${text(queue.records)} records · ${text(queue.bytes)} bytes · last seq ${text(queue.head)}`)],
        [L('Şifrelenen / yayımlanan sıra', 'Sealed / published seq'), `${text(queue.sealed_through)} / ${text(queue.published_through)}`],
        [L('Bu oturumda uygulanan paket', 'Packages applied this session'), text(s.worker?.applied_total, '0')],
        [L('Bekleyen paketler', 'Pending packages'), waits.length ? waits.map(([name, count]) => `${name}=${count}`).join(', ') : L('yok', 'none')],
      ]), L('Eşitlemeyi durdurmak grubu, anahtarları, klasörü ve veriyi silmez; yalnız bu cihazda klasöre yazmayı/okumayı bırakır. Kayıtlar kuyrukta birikir (sınır 100.000 kayıt).', 'Stopping the worker doesn’t delete the group, keys, folder or data; it only stops writing to/reading from the folder on this device. Records pile up in the queue (limit 100,000 records).'));
    // Sunucu rolü: durum bandı görünür kalır; klasör, akış haritası ve eşitleme satırları "Teknik ayrıntılar" altındadır.
    statusCardHost.replaceChildren(...(server
      ? [healthBand, el('section', { class: 'card sync-technical' }, technical(el('div', { class: 'sync-grid' }, map, pipeline), folderForm))]
      : [healthBand, el('div', { class: 'sync-grid' }, map, pipeline), card(L('Klasör ve ayrıntılar', 'Folder and details'), folderForm, technical())]));
    if (devices) deviceHost.replaceChildren(deviceCard());
  }

  function leftCard() {
    return card(L('Bu cihaz gruptan ayrıldı', 'This device left the group'), el('p', { role: 'status' }, L('Ayrılma yayımlandı; bu cihaz grubu ve grup anahtarlarını unuttu. Kaynak devirleri diğer cihazlarda sürer. Yeniden eşitlemek istersen aşağıdan yeni bir grup başlat ya da başka bir grubun davetiyle katıl.', 'The departure was published; this device forgot the group and its keys. Source handovers continue on the other devices. To sync again, start a new group below or join another group with an invite.')));
  }

  // ---- devices, revoke, capsules ------------------------------------------------------------------
  function deviceCard() {
    const s = status;
    const rows = (s.devices || []).map(device => {
      const capsuleBox = secret(L('Kapsül', 'Capsule'), L('Bu cihazda “Anahtar kapsülü kur” alanına yapıştır. 10 dakika geçerli.', 'Paste it into “Install key capsule” on this device. Valid for 10 minutes.'));
      const error = errorBox();
      const controls = [];
      if (s.owner && device.status === 'active' && !device.is_self) {
        const make = button(L('Kapsül üret', 'Generate capsule'), () => submit(make, error, async () => {
          const result = await post(ctx, '/v1/sync/capsule', { device_id: device.device_id });
          if (alive()) capsuleBox.show(result.capsule);
        }, { explain }));
        const revoke = button(L('Cihazı iptal et', 'Revoke device'), () => {
          if (!alive()) return;
          closeDialog = confirmAction({ title: L('Cihaz iptal edilsin mi?', 'Revoke this device?'), description: L(`“${text(device.name, 'Adsız cihaz')}” gruptan çıkarılır ve anahtar dönemi yenilenir. İptal edilen cihaz aynı kimlikle yeniden eklenemez ve elindeki eski veriyi geri almazsın. Kalan cihazlar için kapsül üretilecek; her birinde yapıştırman gerekir.`, `“${text(device.name, 'Unnamed device')}” is removed from the group and the key epoch is renewed. A revoked device can’t be re-added with the same ID and you don’t get back the old data it holds. Capsules are generated for the remaining devices; you need to paste them on each one.`), label: L('Cihazı iptal et', 'Revoke device'), notify: ctx.notify, explain, action: async () => {
            const result = await post(ctx, '/v1/sync/revoke', { device_id: device.device_id });
            if (!alive()) return;
            showRevocation(revocationHost, result);
            await refresh(true);
            ctx.notify(L('Cihaz iptal edildi.', 'Device revoked.'));
          } });
        }, 'danger-outline');
        controls.push(make, revoke);
      }
      return el('li', { class: 'token-row' }, el('div', { class: 'token-main' },
        el('h3', {}, text(device.name, L('Adsız cihaz', 'Unnamed device'))),
        el('div', { class: 'badges' }, el('span', { class: 'badge' }, roleLabel(device.role)), el('span', { class: device.status === 'active' ? 'badge good' : 'badge bad' }, device.status === 'active' ? L('Etkin', 'Active') : L('İptal edildi', 'Revoked')), device.is_self ? el('span', { class: 'badge' }, L('Bu cihaz', 'This device')) : null, device.left ? el('span', { class: 'badge warn' }, L('Ayrıldı', 'Left')) : null),
        isServer() ? null : el('p', { class: 'hint mono' }, text(device.device_id)),
        el('p', { class: 'hint mono' }, L(`İmza parmak izi: ${groupFingerprint(device.fingerprint)}`, `Signing fingerprint: ${groupFingerprint(device.fingerprint)}`)),
        capsuleBox.node, error), el('div', { class: 'actions' }, controls));
    });
    return card(L('Cihazlar', 'Devices'), el('ul', { class: 'token-list' }, rows.length ? rows : [el('li', {}, empty(L('Cihaz yok.', 'No devices.')))]));
  }

  function showRevocation(host, result) {
    const list = (result.capsules || []).map(item => {
      const box = secret(L(`Kapsül · ${text(item.name, 'Adsız cihaz')} (${text(item.device_id)})`, `Capsule · ${text(item.name, 'Unnamed device')} (${text(item.device_id)})`), L('O cihazda “Anahtar kapsülü kur” alanına yapıştır. 10 dakika geçerli; süresi dolarsa cihaz satırından yenisini üret.', 'Paste it into “Install key capsule” on that device. Valid for 10 minutes; if it expires, generate a new one from the device row.'));
      box.show(item.capsule);
      return box.node;
    });
    host.replaceChildren(el('section', { class: 'message-group' }, el('h3', {}, L(`Anahtar dönemi ${text(result.new_epoch)} başladı`, `Key epoch ${text(result.new_epoch)} started`)),
      el('p', {}, L('Yeni anahtar klasöre konmaz. Kalan her cihazda aşağıdaki kapsülü yapıştırmadan o cihaz yeni paket üretemez/okuyamaz.', 'The new key isn’t put in the folder. Each remaining device can’t produce/read new packages until the capsule below is pasted on it.')),
      ...(list.length ? list : [empty(L('Kapsül gerekecek başka cihaz yok.', 'No other device needs a capsule.'))])));
  }

  // ---- owner: invite → approve → finalize ----------------------------------------------------------
  function ownerWizard() {
    let pairId = status?.pairing?.pair_id ?? null;
    let pairState = status?.pairing?.state ?? null;
    let pairSeq = 0;
    let cancelController = null;
    const abortCancel = () => {
      if (cancelController) { cancelController.abort(); abortControllers.delete(cancelController); cancelController = null; }
    };
    const inviteBox = secret(L('Davet', 'Invite'), L('Gizli kod içerir; yalnız yeni cihaza ver. 10 dakika geçerli, tek kullanımlık.', 'Contains a secret code; only give it to the new device. Valid for 10 minutes, single use.'));
    const ownerFp = el('div', { class: 'stack' });
    const expiry = el('p', { class: 'hint', role: 'status' });
    const err1 = errorBox(), err2 = errorBox(), err3 = errorBox(), errCancel = errorBox();
    const waitingBanner = el('div', { class: 'stack', hidden: true });
    const waitingText = el('p', { class: 'hint', role: 'status' });
    const clearPairUi = () => {
      inviteBox.wipe();
      ownerFp.replaceChildren();
      expiry.textContent = '';
      offerBox.wipe();
      info.hidden = true;
      typed.value = '';
      pairId = null;
      pairState = null;
      updateWaiting();
    };
    const cancelPair = (targetPairId, btn, errBox, doneMessage) => submit(btn, errBox, async () => {
      abortCancel();
      const mySeq = pairSeq;
      const { controller, done } = trackAbort();
      cancelController = controller;
      try {
        await ctx.api('/v1/sync/reject', { method: 'POST', body: targetPairId ? { pair_id: targetPairId } : {}, signal: controller.signal });
      } catch (error) {
        if (error?.name === 'AbortError' || !alive() || mySeq !== pairSeq || (targetPairId && pairId !== targetPairId)) return;
        throw error;
      } finally {
        done();
        if (cancelController === controller) cancelController = null;
      }
      if (!alive() || mySeq !== pairSeq || (targetPairId && pairId !== targetPairId)) return;
      clearPairUi();
      ctx.notify(doneMessage);
      refreshQuiet();
    }, { explain });
    const cancelInvite = button(L('Eşleştirmeyi iptal et', 'Cancel pairing'), () => cancelPair(pairId, cancelInvite, errCancel, L('Eşleştirme iptal edildi; bu davetle hiçbir cihaz eklenemez.', 'Pairing cancelled; no device can be added with this invite.')), 'danger-outline');
    waitingBanner.append(waitingText, actions(cancelInvite), errCancel);
    const updateWaiting = () => {
      if (!pairId) { waitingBanner.hidden = true; errCancel.hidden = true; return; }
      waitingText.textContent = pairState === 'approved'
        ? L('Teklif onaylandı; yeni cihazın doğrulaması bekleniyor. Vazgeçtiysen iptal edebilirsin.', 'Offer approved; waiting for the new device’s confirmation. You can cancel if you changed your mind.')
        : pairState === 'requested'
          ? L('Yeni cihazın isteği geldi; aşağıda parmak izini karşılaştırıp onayla ya da eşleştirmeyi iptal et.', 'A request arrived from the new device; compare the fingerprint below and approve, or cancel pairing.')
          : L('Açık bir davet var; yeni cihazın isteği bekleniyor. Vazgeçtiysen iptal edebilirsin.', 'There’s an open invite; waiting for the new device’s request. You can cancel if you changed your mind.');
      waitingBanner.hidden = false;
    };
    const create = button(L('Davet oluştur', 'Create invite'), () => submit(create, err1, async () => {
      const result = await post(ctx, '/v1/sync/invite');
      if (!alive()) return;
      abortCancel();
      pairSeq++;
      pairId = result.pair_id ?? null;
      pairState = 'open';
      inviteBox.show(result.invite);
      ownerFp.replaceChildren(fingerprintBlock(L('Sahip parmak izi · yeni cihaz bunu yazmanı isteyecek; başka bir kanaldan (yüz yüze, telefon) ilet', 'Owner fingerprint · the new device will ask you to type it; pass it over another channel (in person, phone)'), result.owner_fingerprint));
      expiry.textContent = typeof result.expires_at === 'number' ? L(`Davet ${new Date(result.expires_at * 1000).toLocaleTimeString('tr-TR')} saatine kadar geçerli.`, `The invite is valid until ${new Date(result.expires_at * 1000).toLocaleTimeString(locale())}.`) : '';
      updateWaiting();
      refreshQuiet();
    }, { explain }), 'primary');

    const request = pasteField('pair-request', L('Yeni cihazdan gelen istek', 'Request from the new device'), L('Yeni cihazda “İsteği oluştur” adımının çıktısı.', 'Output of the “Create request” step on the new device.'));
    const info = el('div', { class: 'stack', hidden: true });
    const typed = el('input', { type: 'text', id: 'pair-typed', maxlength: 256, autocomplete: 'off', spellcheck: 'false', class: 'mono' });
    const offerBox = secret(L('Teklif', 'Offer'), L('Yeni cihazda “Teklifi yapıştır” alanına koy.', 'Put it into “Paste the offer” on the new device.'));
    const open = button(L('İsteği aç', 'Open request'), () => submit(open, err2, async () => {
      const value = request.read();
      if (!value) throw Object.assign(new Error(L('İstek boş.', 'The request is empty.')), { code: 'SYNC_INPUT' });
      const result = await post(ctx, '/v1/sync/request', { request: value });
      if (!alive()) return;
      if (result.pair_id !== pairId) { abortCancel(); pairSeq++; }
      pairId = result.pair_id;
      pairState = 'requested';
      const targetPairId = result.pair_id;
      const reject = button(L('Reddet', 'Reject'), () => cancelPair(targetPairId, reject, err2, L('Eşleştirme reddedildi; bu davetle hiçbir cihaz eklenemez.', 'Pairing rejected; no device can be added with this invite.')), 'danger-outline');
      offerBox.wipe();
      info.replaceChildren(
        el('p', {}, L(`Yeni cihaz eşleşmek istiyor: “${text(result.device_name)}” (${text(result.device_id)}).`, `A new device wants to pair: “${text(result.device_name)}” (${text(result.device_id)}).`)),
        fingerprintBlock(L('İmza parmak izi', 'Signing fingerprint'), result.sign_fingerprint),
        fingerprintBlock(L('Anahtar anlaşması parmak izi', 'Key agreement fingerprint'), result.kx_fingerprint),
        el('p', { class: 'hint' }, L('Bu değerler yeni cihazın ekranındakiyle birebir aynı mı? Aynıysa o ekrandaki imza parmak izini oradan okuyup aşağıya yaz. Kopyala-yapıştır yapma: gözle karşılaştırman güvenliğin kendisidir.', 'Are these values exactly the same as on the new device’s screen? If so, read the signing fingerprint from that screen and type it below. Don’t copy and paste: comparing by eye is the security itself.')),
        field('pair-typed-field', L('Yeni cihazın ekranındaki imza parmak izi', 'Signing fingerprint on the new device’s screen'), typed),
        actions(approve, reject));
      info.hidden = false;
      updateWaiting();
      typed.focus?.();
    }, { explain }));
    const approve = button(L('Parmak izi aynı: onayla', 'Fingerprint matches: approve'), () => submit(approve, err2, async () => {
      const result = await post(ctx, '/v1/sync/approve', { pair_id: pairId, fingerprint: typed.value.trim() });
      if (!alive()) return;
      typed.value = '';
      request.clear();
      pairState = 'approved';
      offerBox.show(result.offer);
      updateWaiting();
      refreshQuiet();
    }, { explain }), 'primary');

    const confirm = pasteField('pair-confirm', L('Yeni cihazdan gelen doğrulama', 'Confirmation from the new device'), L('Yeni cihazda “Doğrulamayı üret” adımının çıktısı.', 'Output of the “Generate confirmation” step on the new device.'));
    const completeBox = secret(L('Tamamlama', 'Completion'), L('Yeni cihazda “Tamamlamayı yapıştır” alanına koy.', 'Put it into “Paste the completion” on the new device.'));
    const finalize = button(L('Cihazı gruba ekle', 'Add device to group'), () => submit(finalize, err3, async () => {
      const value = confirm.read();
      if (!value) throw Object.assign(new Error(L('Doğrulama boş.', 'The confirmation is empty.')), { code: 'SYNC_INPUT' });
      const result = await post(ctx, '/v1/sync/finalize', { confirm: value });
      if (!alive()) return;
      abortCancel();
      pairSeq++;
      confirm.clear();
      pairId = null;
      pairState = null;
      updateWaiting();
      completeBox.show(result.complete);
      ctx.notify(L('Cihaz gruba eklendi. Tamamlama mesajını yeni cihaza ver.', 'Device added to the group. Give the completion message to the new device.'));
      refreshQuiet(true);
    }, { explain }), 'primary');
    updateWaiting();

    return card(L('İkinci cihaz ekle', 'Add a second device'), el('p', {}, L('Altı kopyala-yapıştır adımı; mesajları iki cihaz arasında sen taşırsın. Her iki cihazda da kapi çalışırken veri klasör üzerinden akar.', 'Six copy-paste steps; you carry the messages between the two devices. While kapi runs on both, data flows through the folder.')),
      el('ol', { class: 'pair-steps' },
        el('li', {}, el('h3', {}, L('1 · Davet oluştur', '1 · Create invite')), el('p', { class: 'hint' }, L('Davet 10 dakika geçerli, tek kullanımlıktır ve gizli kod içerir.', 'The invite is valid for 10 minutes, single use, and contains a secret code.')), actions(create), err1, inviteBox.node, ownerFp, expiry, waitingBanner),
        el('li', {}, el('h3', {}, L('2 · Yeni cihazın isteğini onayla', '2 · Approve the new device’s request')), request.node, actions(open), err2, info, offerBox.node),
        el('li', {}, el('h3', {}, L('3 · Doğrulamayı yapıştır ve tamamla', '3 · Paste the confirmation and finish')), confirm.node, actions(finalize), err3, completeBox.node)));
  }

  // ---- joiner: join → confirm → finish ----------------------------------------------------------------
  function joinWizard() {
    const pending = status?.join;
    let joinPairId = pending?.pair_id ?? null;
    let joinState = pending?.state ?? null;
    let joinSeq = 0;
    let cancelController = null;
    const abortCancel = () => {
      if (cancelController) { cancelController.abort(); abortControllers.delete(cancelController); cancelController = null; }
    };
    const folder = el('input', { type: 'text', id: 'join-folder', maxlength: 4096, autocomplete: 'off', spellcheck: 'false', placeholder: L('/home/kullanıcı/Syncthing/kapi', '/home/user/Syncthing/kapi') });
    const name = el('input', { type: 'text', id: 'join-name', maxlength: 48, autocomplete: 'off', placeholder: L('Örn. Dizüstü', 'E.g. Laptop') });
    const invite = pasteField('join-invite', L('Davet', 'Invite'), L('Sahip cihazda “Davet oluştur” çıktısı. Gizli kod içerir.', 'Output of “Create invite” on the owner device. Contains a secret code.'));
    const ownerFp = el('input', { type: 'text', id: 'join-owner-fp', maxlength: 256, autocomplete: 'off', spellcheck: 'false', class: 'mono' });
    const requestBox = secret(L('İstek', 'Request'), L('Sahip cihazda “Yeni cihazın isteğini onayla” alanına yapıştır.', 'Paste it into “Approve the new device’s request” on the owner device.'));
    const ownFps = el('div', { class: 'stack' });
    const err1 = errorBox(), err2 = errorBox(), err3 = errorBox(), errCancel = errorBox();
    const waitingHost = el('div', { class: 'stack', hidden: true });
    const cancelJoin = button(L('Eşleştirmeyi iptal et', 'Cancel pairing'), () => submit(cancelJoin, errCancel, async () => {
      if (!joinPairId) return;
      abortCancel();
      const targetPairId = joinPairId;
      const mySeq = joinSeq;
      const { controller, done } = trackAbort();
      cancelController = controller;
      try {
        await ctx.api('/v1/sync/join-cancel', { method: 'POST', body: { pair_id: targetPairId }, signal: controller.signal });
      } catch (error) {
        if (error?.name === 'AbortError' || !alive() || mySeq !== joinSeq || joinPairId !== targetPairId) return;
        throw error;
      } finally {
        done();
        if (cancelController === controller) cancelController = null;
      }
      if (!alive() || mySeq !== joinSeq || joinPairId !== targetPairId) return;
      requestBox.wipe();
      ownFps.replaceChildren();
      confirmBox.wipe();
      joinPairId = null;
      joinState = null;
      updateWaiting();
      ctx.notify(L('Eşleştirme iptal edildi.', 'Pairing cancelled.'));
      refreshQuiet();
    }, { explain }), 'danger-outline');
    const updateWaiting = () => {
      if (joinState !== 'requested' && joinState !== 'confirmed') {
        waitingHost.hidden = true;
        errCancel.hidden = true;
        waitingHost.replaceChildren();
        return;
      }
      const message = joinState === 'requested'
        ? L('Bu cihazın isteği oluşturuldu; sahipten teklifi bekliyorsun. İstek metni aşağıda yeniden gösterilir; süresi dolduysa sahipte yeni bir davet oluşturup baştan başla.', 'This device’s request was created; you’re waiting for the owner’s offer. The request text is shown again below; if it expired, create a new invite on the owner and start over.')
        : L('Doğrulama üretildi; sahipten tamamlama mesajını bekliyorsun.', 'Confirmation generated; you’re waiting for the owner’s completion message.');
      waitingHost.replaceChildren(...[
        el('p', { class: 'hint', role: 'status' }, message),
        joinPairId ? actions(cancelJoin) : null,
        errCancel,
      ].filter(Boolean));
      waitingHost.hidden = false;
    };
    // The request and fingerprints are public keys sealed to the owner; the server re-gives them
    // while the join is `requested`, so leaving the page does not lose them (nothing is stored here).
    const showRequest = result => {
      requestBox.show(result.request);
      ownFps.replaceChildren(el('p', { class: 'hint' }, L('Sahip cihaz bu değerleri gösterecek; ikisini karşılaştır. Onay için sahibe imza parmak izini yaz/oku.', 'The owner device will show these values; compare them. To approve, type/read the signing fingerprint to the owner.')), fingerprintBlock(L('Bu cihazın imza parmak izi', 'This device’s signing fingerprint'), result.sign_fingerprint), fingerprintBlock(L('Anahtar anlaşması parmak izi', 'Key agreement fingerprint'), result.kx_fingerprint));
    };
    if (pending?.state === 'requested' && typeof pending.request === 'string') showRequest(pending);
    updateWaiting();
    const begin = button(L('İsteği oluştur', 'Create request'), () => submit(begin, err1, async () => {
      const value = invite.read();
      if (!value || !folder.value.trim() || !ownerFp.value.trim()) throw Object.assign(new Error(L('Alan boş.', 'The field is empty.')), { code: 'SYNC_INPUT' });
      const payload = { folder: folder.value.trim(), invite: value, fingerprint: ownerFp.value.trim() };
      if (name.value.trim()) payload.name = name.value.trim();
      const result = await post(ctx, '/v1/sync/join', payload);
      if (!alive()) return;
      abortCancel();
      joinSeq++;
      joinPairId = result.pair_id ?? null;
      joinState = 'requested';
      invite.clear();
      ownerFp.value = '';
      showRequest(result);
      updateWaiting();
      refreshQuiet();
    }, { explain }), 'primary');
    const offer = pasteField('join-offer', L('Sahip cihazdan gelen teklif', 'Offer from the owner device'), L('Sahip cihazda “Parmak izi aynı: onayla” çıktısı.', 'Output of “Fingerprint matches: approve” on the owner device.'));
    const confirmBox = secret(L('Doğrulama', 'Confirmation'), L('Sahip cihazda “Cihazı gruba ekle” alanına yapıştır.', 'Paste it into “Add device to group” on the owner device.'));
    const confirm = button(L('Doğrulamayı üret', 'Generate confirmation'), () => submit(confirm, err2, async () => {
      const value = offer.read();
      if (!value) throw Object.assign(new Error(L('Teklif boş.', 'The offer is empty.')), { code: 'SYNC_INPUT' });
      const result = await post(ctx, '/v1/sync/join-confirm', { offer: value });
      if (!alive()) return;
      offer.clear();
      joinState = 'confirmed';
      confirmBox.show(result.confirm);
      updateWaiting();
      refreshQuiet();
    }, { explain }), 'primary');
    const complete = pasteField('join-complete', L('Sahip cihazdan gelen tamamlama', 'Completion from the owner device'), L('Sahip cihazda “Cihazı gruba ekle” çıktısı.', 'Output of “Add device to group” on the owner device.'));
    const finish = button(L('Katılımı tamamla', 'Finish joining'), () => submit(finish, err3, async () => {
      const value = complete.read();
      if (!value) throw Object.assign(new Error(L('Tamamlama boş.', 'The completion is empty.')), { code: 'SYNC_INPUT' });
      const result = await post(ctx, '/v1/sync/join-finish', { complete: value });
      if (!alive()) return;
      abortCancel();
      joinSeq++;
      joinPairId = null;
      joinState = null;
      updateWaiting();
      complete.clear();
      ctx.notify(L(`Senkron grubuna katıldın (revizyon ${text(result.head_revision)}, anahtar dönemi ${text(result.key_epoch)}). Veri kapi çalışırken klasörden akar.`, `You joined the sync group (revision ${text(result.head_revision)}, key epoch ${text(result.key_epoch)}). Data flows through the folder while kapi runs.`));
      await refresh();
    }, { explain }), 'primary');
    return card(L('Başka bir cihazın grubuna katıl', 'Join another device’s group'), el('p', {}, L('Bu cihaz ikinci cihaz olacaksa buradan başla. Önce sahip cihazın Senkron sayfasında davet oluştur. Bu kasa yalnız kendi kasasıyla eşleşmelidir; bir kasayı kopyalayıp ikinci cihaz yapma.', 'Start here if this will be the second device. First create an invite on the owner device’s Sync page. This vault must only pair with its own vault; don’t copy a vault to make a second device.')), waitingHost,
      el('ol', { class: 'pair-steps' },
        el('li', {}, el('h3', {}, L('1 · Daveti gir', '1 · Enter the invite')), field('join-folder-field', L('Senkron klasörü', 'Sync folder'), folder, FOLDER_NOTE), field('join-name-field', L('Bu cihazın adı (isteğe bağlı)', 'This device’s name (optional)'), name), invite.node, field('join-owner-fp-field', L('Sahip cihazın gösterdiği sahip parmak izi', 'Owner fingerprint shown on the owner device'), ownerFp, L('Sahibin ekranından gözle oku ve yaz; davetteki değerle eşleşmezse işlem ilerlemez.', 'Read it by eye from the owner’s screen and type it; if it doesn’t match the invite, nothing proceeds.')), actions(begin), err1, requestBox.node, ownFps),
        el('li', {}, el('h3', {}, L('2 · Teklifi yapıştır', '2 · Paste the offer')), offer.node, actions(confirm), err2, confirmBox.node),
        el('li', {}, el('h3', {}, L('3 · Tamamlamayı yapıştır', '3 · Paste the completion')), complete.node, actions(finish), err3)));
  }

  // ---- capsule install, ActivityWatch ----------------------------------------------------------------------
  function capsuleCard() {
    const capsule = pasteField('capsule-text', L('Anahtar kapsülü', 'Key capsule'), L('Sahip cihazda cihaz iptali sonrası veya cihaz satırından üretilen kapsül (10 dakika geçerli).', 'A capsule generated on the owner after revoking a device or from the device row (valid for 10 minutes).'));
    const error = errorBox();
    const install = button(L('Kapsülü kur', 'Install capsule'), () => submit(install, error, async () => {
      const value = capsule.read();
      if (!value) throw Object.assign(new Error(L('Kapsül boş.', 'The capsule is empty.')), { code: 'SYNC_INPUT' });
      const result = await post(ctx, '/v1/sync/capsule-install', { capsule: value });
      if (!alive()) return;
      capsule.clear();
      ctx.notify(result.installed ? L(`Anahtar dönemi ${text(result.epoch)} kuruldu.`, `Key epoch ${text(result.epoch)} installed.`) : L(`Anahtar dönemi ${text(result.epoch)} zaten kuruluydu.`, `Key epoch ${text(result.epoch)} was already installed.`));
      refreshQuiet();
    }, { explain }), 'primary');
    return card(L('Anahtar kapsülü kur', 'Install key capsule'), el('p', {}, L('Bir cihaz iptal edilince anahtar dönemi yenilenir. Yeni anahtar klasöre konmaz; kalan her cihaza sahipten kapsülle gelir. Kapsülü kurmayan cihaz yeni paket üretemez/okuyamaz.', 'When a device is revoked, the key epoch is renewed. The new key isn’t put in the folder; it reaches each remaining device from the owner in a capsule. A device without the capsule can’t produce/read new packages.')), capsule.node, actions(install), error);
  }

  function activityWatchCard() {
    const error = errorBox();
    const grant = button(L('ActivityWatch kaynağını ver', 'Grant the ActivityWatch source'), () => submit(grant, error, async () => {
      const result = await post(ctx, '/v1/sync/grant-activitywatch');
      if (!alive()) return;
      ctx.notify(L(`${text(result.granted, '0')} cihaza ActivityWatch kaynağı verildi.`, `ActivityWatch source granted to ${text(result.granted, '0')} devices.`));
      await refresh();
    }, { explain }), 'primary');
    return el('section', { class: 'card sync-aw' }, el('h2', {}, L('ActivityWatch kaynağı eksik', 'ActivityWatch source missing')), el('p', {}, L(`${text(status.activitywatch_missing)} etkin cihazın kendi ActivityWatch kaynağı yok (ActivityWatch cihaza özgü hale gelmeden önce eşleşmiş eski grup). Sahip olarak tek bir kontrol revizyonuyla hepsine verebilirsin.`, `${text(status.activitywatch_missing)} active devices don’t have their own ActivityWatch source (an older group paired before ActivityWatch became per-device). As the owner you can grant it to all of them with one control revision.`)), actions(grant), error);
  }

  // ---- off: enable ------------------------------------------------------------------------------------------
  function enableCard() {
    const folder = el('input', { type: 'text', id: 'enable-folder', maxlength: 4096, autocomplete: 'off', spellcheck: 'false', placeholder: L('/home/kullanıcı/Syncthing/kapi', '/home/user/Syncthing/kapi') });
    const recovery = el('input', { type: 'password', id: 'enable-recovery', maxlength: 1024, autocomplete: 'off', spellcheck: 'false' });
    const error = errorBox();
    const go = el('button', { type: 'submit', class: 'primary' }, L('Senkronu aç', 'Turn on sync'));
    const form = el('form', { onSubmit: event => {
      event.preventDefault();
      return submit(go, error, async () => {
        if (!folder.value.trim() || !recovery.value.trim()) throw Object.assign(new Error(L('Alan boş.', 'The field is empty.')), { code: 'SYNC_INPUT' });
        const payload = { folder: folder.value.trim(), recovery_key: recovery.value.trim() };
        recovery.value = '';
        await post(ctx, '/v1/sync/enable', payload);
        payload.recovery_key = null;
        if (!alive()) return;
        ctx.notify(L('Senkron açıldı; bu cihaz grubun sahibi. Geçmiş kapi çalışırken parça parça kuyruğa alınır.', 'Sync turned on; this device is the group owner. History is queued piece by piece while kapi runs.'));
        await refresh();
      }, { explain });
    } }, field('enable-folder-field', L('Senkron klasörü', 'Sync folder'), folder, FOLDER_NOTE), field('enable-recovery-field', L('Kurtarma anahtarı', 'Recovery key'), recovery, L('Sahip anahtarı kurtarma anahtarınla sarılıdır; kurulumda bir kez gerekir ve kaydedilmez. Yanlış denemeler giriş denemeleri gibi sınırlanır.', 'The owner key is wrapped with your recovery key; it’s needed once during setup and isn’t saved. Wrong attempts are rate-limited like sign-in attempts.')), actions(go), error);
    return card(L('Bu cihaz sahip olsun (yeni grup)', 'Make this device the owner (new group)'), el('p', {}, L('Senkron kapalı başlar; sen açmadıkça kapi hiçbir klasör oluşturmaz, hiçbir şey yazmaz. Açtığında bu cihaz grubun sahibi olur, yeni cihazları sen eklersin ve iptal edersin. Kapi klasöre yalnız şifreli paketler ve imzalı kontrol belgeleri yazar.', 'Sync starts off; unless you turn it on, kapi creates no folder and writes nothing. When on, this device becomes the group owner; you add and revoke new devices. kapi only writes encrypted packages and signed control documents to the folder.')), form);
  }

  const introHost = el('div', {});
  // Sunucu rolü (ctx.role ya da durumdaki instance_role): yerel/gönderim bölümleri gizlenir.
  const isServer = () => (status?.instance_role ?? ctx.role) === 'server';
  // Ö4 kancası: `status.relay` (saklanan veri) bölümü ayrı pakette gelir; yer burada ayrıldı.
  const relayHost = el('div', { class: 'stack', 'data-slot': 'relay' });
  // "Bilgisayarını bağla" tek örnektir: mod değişince (grup kurulunca) yeniden çizim yarım kalan kodu silmesin.
  let connect = null;
  const connectCard = () => {
    connect ??= connectComputer({ api: ctx.api, signal: ctx.signal, onConnected: () => { refreshQuiet(true); } });
    return card(L('Bilgisayarını bağla', 'Connect your computer'), connect.node);
  };
  function intro(collapsed) {
    return (collapsed ? (...parts) => more(L('Senkron nedir?', 'What is sync?'), ...parts) : (...parts) => card(L('Senkron nedir?', 'What is sync?'), ...parts))(el('p', {}, L('kapi cihazları ortak bir klasör üzerinden eşitler (Syncthing, Nextcloud/Dropbox istemcisi, USB…). Klasörü kendin eşitlersin. Eşitlenir: etkinlikler, kullanım saatleri, kaynak anlık görüntüleri, cihaz adı, silme kararları. Eşitlenmez: parola, kurtarma anahtarı, kaynak API anahtarları ve token’ları, panel oturumları, ActivityWatch ham deposu, görünümler ve token ayarları.', 'kapi syncs devices through a shared folder (Syncthing, a Nextcloud/Dropbox client, USB…). You sync the folder yourself. Synced: activity, usage hours, source snapshots, device name, deletion decisions. Not synced: password, recovery key, source API keys and tokens, panel sessions, the raw ActivityWatch store, views and token settings.')),
      el('p', { class: 'hint' }, L('Kurtarma anahtarını kaybedersen sahip anahtarı kurtarılamaz: yeni cihaz ekleyemez, iptal edemezsin. Sahip cihaz kaybolursa grup yönetilemez. Ayrıntı: docs/SENKRON-KULLANIM.md.', 'If you lose the recovery key, the owner key can’t be recovered: you can’t add or revoke devices. If the owner device is lost, the group can’t be managed. Details: docs/SENKRON-KULLANIM.md.')));
  }

  function draw() {
    wipeAll();
    revocationHost.replaceChildren();
    const advanced = (...cards) => el('details', { class: 'more advanced' }, el('summary', {}, L('Gelişmiş: sunucuya gönderme ve anahtar kapsülü', 'Advanced: sending to a server and key capsules')), el('div', { class: 'stack' }, ...cards));
    if (isServer()) {
      // Sunucu rolü: grup başlat / davetle katıl / gönderim hedefi yok; yerine "Bilgisayarını bağla" (tek kod, K59).
      const manual = more(L('Gelişmiş: elle eşleştirme ve anahtar kapsülü', 'Advanced: manual pairing and key capsules'), ...(mode === 'owner' ? [ownerWizard()] : []), capsuleCard());
      // Sıra: bilgisayar bağla → istekler → saklanan veri → durum (+ teknik ayrıntılar).
      const serverParts = mode === 'left' ? [leftCard()] : mode === 'member' ? [connectCard(), relayHost, statusHost, manual, leaveHost] : mode === 'owner' ? [connectCard(), requestsHost, relayHost, statusHost, status.activitywatch_missing > 0 ? activityWatchCard() : null, manual] : [connectCard()];
      introHost.replaceChildren();
      body.replaceChildren(...serverParts.filter(Boolean));
      drawStatus(true);
      drawExtras(true);
      return;
    }
    const parts = mode === 'left' ? [leftCard(), enableCard(), joinWizard()] : mode === 'off' ? [enableCard(), joinWizard()] : mode === 'owner' ? [statusHost, requestsHost, ownerWizard(), status.activitywatch_missing > 0 ? activityWatchCard() : null, advanced(pushHost, capsuleCard())] : [statusHost, advanced(pushHost, capsuleCard()), leaveHost];
    introHost.replaceChildren(intro(mode === 'owner' || mode === 'member'));
    body.replaceChildren(...parts.filter(Boolean));
    drawStatus(true);
    drawExtras(true);
  }
  draw();
  const lead = isServer()
    ? L('Bilgisayarlarını bu sunucuya bağla; onlardan gelen veri burada şifreli saklanır.', 'Connect your computers to this server; the data they send is stored here, encrypted.')
    : L('Cihazlarını ortak bir klasör üzerinden eşitle ve eşleştir. Panel, `kapi sync` komutlarının birebir karşılığıdır.', 'Sync and pair your devices through a shared folder. The panel mirrors the `kapi sync` commands one to one.');
  root.append(heading(L('Senkron', 'Sync'), lead, '08'), introHost, body);
  timer = setInterval(() => { if (alive() && !document.hidden) refreshQuiet(); },  15000);
  timer?.unref?.();
  const dispose = () => { disposed = true; clearInterval(timer); connect?.dispose(); wipeAll(); closeDialog(); window.removeEventListener?.('pagehide', wipeAll); };
  window.addEventListener?.('pagehide', wipeAll);
  return { node: root, dispose, onLive: () => refreshQuiet(), explain };
}
