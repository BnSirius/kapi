import { L } from '../i18n.js';
import { el, text, card, button, actions, field, check, errorBox, confirmAction } from './ui.js';
import { run, explain, roleLabel } from './sync-text.js';
import { sourceLabel } from '../format.js';

// Gruptan ayrılma (üye), ayrılma isteklerini onaylama (owner) ve HTTPS push hedefi.
// Her kart `ctx.api` üzerinden gider (CSRF başlığı ve `no-store` api.js'te); metinler sabit Türkçe.

const RELEASE = '__release';
const nameOf = (status, id, server = false) => text((status.devices || []).find(item => item.device_id === id)?.name, server ? L('Adsız cihaz', 'Unnamed device') : text(id));
// confirmAction shows `error.message`; keep the fixed Turkish text for the API's code.
const guard = async action => {
  try { return await action(); }
  catch (error) { throw error?.name === 'AbortError' ? error : Object.assign(new Error(explain(error)), { code: error?.code }); }
};
const failure = (code, message = L('İşlem tamamlanamadı.', 'The action couldn’t be completed.')) => Object.assign(new Error(message), { code });

/** Üye cihaz: "Gruptan ayrıl" bölümü ya da süren ayrılmanın durumu. */
export function leaveCard(h, status) {
  const state = status.leave, options = status.leave_options;
  if (state) return leaveProgress(state, status);
  if (!options) return null;
  const sources = Array.isArray(options.sources) ? options.sources : [];
  const targets = Array.isArray(options.targets) ? options.targets : [];
  const error = errorBox();
  const plans = sources.map(source => {
    const id = `leave-plan-${source}`;
    const select = el('select', { autocomplete: 'off' },
      el('option', { value: '' }, L('Bir karar seç', 'Choose a decision')),
      targets.map(item => el('option', { value: item.device_id }, L(`Devret: ${text(item.name, 'Adsız cihaz')} (${roleLabel(item.role)})`, `Hand over to: ${text(item.name, 'Unnamed device')} (${roleLabel(item.role)})`))),
      el('option', { value: RELEASE }, L('Bırak (kimseye devretme)', 'Release (hand over to no one)')));
    return { source, select, node: field(id, L(`Kaynak: ${sourceLabel(source)}`, `Source: ${sourceLabel(source)}`), select) };
  });
  const forceBox = check('leave-force', L('Kuyruğu beklemeden ayrıl', 'Leave without waiting for the queue'), false, L('Gönderilmemiş veri diğer cihazlara ulaşmayabilir. Yalnız bu cihaza bir daha erişemeyeceksen veya kuyruk takıldıysa seç.', 'Unsent data may not reach the other devices. Only choose this if you’ll never access this device again or the queue is stuck.'));
  const typed = el('input', { type: 'text', maxlength: 16, autocomplete: 'off', spellcheck: 'false' });
  const typedField = field('leave-typed', L('Onay için “ayrıl” yaz', 'Type “leave” to confirm'), typed, L('Bu işlem geri alınamaz: cihaz gruptan çıkar, grup anahtarlarını unutur ve yeniden katılmak için yeni davet gerekir.', 'This can’t be undone: the device leaves the group, forgets the group keys and needs a new invite to rejoin.'));
  const blocked = typeof options.blocker === 'string' && options.blocker ? options.blocker : null;
  const go = button(L('Gruptan ayrıl', 'Leave the group'), () => {
    if (!h.alive()) return;
    error.hidden = true;
    const handoff = {}, release = [];
    for (const plan of plans) {
      const value = plan.select.value;
      if (!value) { error.textContent = L(`“${sourceLabel(plan.source)}” kaynağı için devret ya da bırak seç.`, `Choose hand over or release for the “${sourceLabel(plan.source)}” source.`); error.hidden = false; return; }
      if (value === RELEASE) release.push(plan.source); else handoff[plan.source] = value;
    }
    if (typed.value.trim().toLocaleLowerCase('tr') !== L('ayrıl', 'leave')) { error.textContent = L('Onay için kutuya “ayrıl” yaz.', 'Type “leave” in the box to confirm.'); error.hidden = false; return; }
    const force = forceBox.input.checked === true;
    const body = { handoff, release };
    if (force) body.force = true;
    h.setDialog(confirmAction({
      title: L('Gruptan ayrılınsın mı?', 'Leave the group?'),
      description: L(`Bu cihaz gruptan ayrılır; kaynaklar ${Object.keys(handoff).length} devir ve ${release.length} bırakma olarak işlenir. Bırakılan kaynakların bağlantı bilgileri bu cihazdan silinir.${force ? ' Kuyruk beklenmeyecek: gönderilmemiş veri diğer cihazlara ulaşmayabilir.' : ' Kuyruk boşalınca ayrılma duyurulur.'} Bu işlem geri alınamaz.`, `This device leaves the group; sources are processed as ${Object.keys(handoff).length} handovers and ${release.length} releases. Connection details of released sources are deleted from this device.${force ? ' The queue won’t be waited for: unsent data may not reach the other devices.' : ' The departure is announced once the queue is empty.'} This can’t be undone.`),
      label: L('Gruptan ayrıl', 'Leave the group'), notify: h.notify, action: () => guard(async () => {
        await h.post('/v1/sync/leave', body);
        if (!h.alive()) return;
        typed.value = '';
        await h.refresh(true);
        h.notify(L('Ayrılma başlatıldı.', 'Leaving started.'));
      }),
    }));
  }, 'danger');
  go.disabled = blocked !== null;
  return card(L('Gruptan ayrıl', 'Leave the group'),
    el('p', {}, L('Bu cihazı senkron grubundan çıkarır. Bu cihazda toplanan her kaynak için ya başka bir etkin cihaza devredersin ya da bırakırsın; bırakılan kaynakların hesap bilgileri bu cihazdan silinir. Veri, kuyruk boşalınca diğer cihazlara ulaşır.', 'Removes this device from the sync group. For each source collected on this device you either hand it over to another active device or release it; account details of released sources are deleted from this device. Data reaches the other devices once the queue is empty.')),
    blocked ? el('p', { class: 'form-error', role: 'status' }, explain({ code: blocked, message: L('Şu an ayrılamazsın.', 'You can’t leave right now.') })) : null,
    sources.length ? el('div', { class: 'leave-plans' }, plans.map(plan => plan.node)) : el('p', { class: 'hint' }, L('Bu cihazda devredilecek kaynak yok.', 'No sources on this device to hand over.')),
    forceBox.node, typedField, actions(go), error);
}

function leaveProgress(state, status) {
  const waiting = state.state === 'draining';
  const lines = [
    waiting
      ? L(`Kuyruk boşalıyor: ${text(state.queue_records, '0')} kayıt bekliyor. Boşalınca ayrılma duyurusu gönderilir.`, `Draining the queue: ${text(state.queue_records, '0')} records waiting. The departure is announced once it’s empty.`)
      : L('Ayrılma duyurusu kuyruğa girdi; yayımlanınca bu cihaz grubu unutur ve sahip üyeyi gruptan çıkarır.', 'The departure notice is queued; once published this device forgets the group and the owner removes the member.'),
    state.baseline_pending ? L('Geçmiş dışa aktarımı sürüyor; bitince devam edilir.', 'History export in progress; it continues when finished.') : null,
    state.force ? L('Force ile ayrılıyorsun: gönderilmemiş veri diğer cihazlara ulaşmayabilir.', 'You’re leaving with force: unsent data may not reach the other devices.') : null,
  ];
  const handoffs = (state.handoffs || []).map(item => el('li', {}, L(`${sourceLabel(item.source)} → ${nameOf(status, item.to_device_id)} cihazına devredilecek`, `${sourceLabel(item.source)} will be handed over to ${nameOf(status, item.to_device_id)}`)));
  const released = (state.released || []).map(name => el('li', {}, L(`${sourceLabel(name)} bırakıldı`, `${sourceLabel(name)} released`)));
  return card(L('Gruptan ayrılma sürüyor', 'Leaving the group'),
    el('div', { class: 'badges' }, el('span', { class: 'badge warn' }, waiting ? L('Bekliyor', 'Waiting') : L('Yayımlanmayı bekliyor', 'Waiting to be published'))),
    lines.filter(Boolean).map(line => el('p', { role: 'status' }, line)),
    handoffs.length || released.length ? el('ul', { class: 'plain-list' }, handoffs, released) : null);
}

/** Owner: ayrılma istekleri (kapi serve kendiliğinden tamamlar) ve otomatik tamamlananlar. */
export function leaveRequestsCard(h, status) {
  const server = h.server?.() === true;
  const list = Array.isArray(status.leave_requests) ? status.leave_requests : [];
  const auto = status.leave_auto && typeof status.leave_auto === 'object' ? status.leave_auto : null;
  const events = Array.isArray(auto?.events) ? auto.events.slice(-5).reverse() : [];
  const failed = auto?.error && typeof auto.error === 'object' ? auto.error : null;
  if (!list.length && !events.length && !failed) return null;
  const rows = list.map(item => {
    const error = errorBox();
    const name = text(item.name, L('Adsız cihaz', 'Unnamed device'));
    const announced = item.state === 'announced';
    const handoffs = (item.pending_handoffs || []).map(entry => el('li', {}, `${sourceLabel(entry.source)} → ${nameOf(status, entry.to_device_id, server)}${entry.grantable ? '' : L(' (henüz verilemez)', ' (can’t be granted yet)')}`));
    // Kurtarma yolu: otomatik tur takılırsa aynı POST elle çağrılır (sonuç aynı fonksiyon).
    const now = button(L('Şimdi tamamla', 'Complete now'), () => {
      if (now.disabled || !h.alive()) return;
      now.disabled = true;
      error.hidden = true;
      return guard(async () => {
        const result = await h.post('/v1/sync/leave-approve', { device_id: item.device_id });
        if (!h.alive()) return;
        await h.refresh(true);
        if (result?.revoked) { h.showRevocation(result.revoked); h.notify(L(`“${name}” gruptan çıkarıldı.`, `“${name}” was removed from the group.`)); }
        else if (result?.already_done) h.notify(L(`“${name}” zaten otomatik tamamlandı.`, `“${name}” was already completed automatically.`));
        else if ((result?.granted || []).length) h.notify(L(`${result.granted.length} kaynak devri verildi.`, `${result.granted.length} source handovers granted.`));
        else h.notify(L('Henüz yapılacak bir şey yok; ayrılma duyurusu gelince kapi tamamlar.', 'Nothing to do yet; kapi completes it when the departure notice arrives.'));
      }).catch(e => { if (e?.name === 'AbortError') return; error.textContent = e.message; error.hidden = false; })
        .finally(() => { now.disabled = false; });
    });
    return el('li', { class: 'token-row' }, el('div', { class: 'token-main' },
      el('h3', {}, name),
      el('div', { class: 'badges' }, el('span', { class: 'badge' }, announced ? L('Ayrılma duyurdu: otomatik tamamlanıyor', 'Announced departure: completing automatically') : L('Devirler otomatik onaylanıyor', 'Handovers are approved automatically'))),
      server ? null : el('p', { class: 'hint mono' }, text(item.device_id)),
      el('p', { class: 'hint' }, L('Bu cihazda kapi çalışırken devirler onaylanır ve ayrılma duyurusu gelince üye gruptan çıkarılır; elle bir şey yapman gerekmez. Takılırsa “Şimdi tamamla” aynı işi hemen dener.', 'While kapi runs on this device the handovers are approved and the member is removed once its departure notice arrives; nothing to do by hand. If it gets stuck, “Complete now” tries the same thing at once.')),
      handoffs.length ? el('ul', { class: 'plain-list' }, handoffs) : null, error),
    el('div', { class: 'actions' }, now));
  });
  const done = events.map(e => {
    const name = text(e.name, server ? L('Adsız cihaz', 'Unnamed device') : text(e.device_id));
    if (e.revoked) return el('li', {}, L(`“${name}” gruptan ayrıldı (otomatik); anahtar dönemi ${text(e.revoked.epoch)}. Kalan cihazlara kapsül gerekir (Gelişmiş > kapsül).`, `“${name}” left the group (automatic); key epoch ${text(e.revoked.epoch)}. The remaining devices need a capsule (Advanced > capsule).`));
    return el('li', {}, L(`“${name}” için ${(e.granted || []).length} kaynak devri otomatik onaylandı.`, `${(e.granted || []).length} source handovers for “${name}” were approved automatically.`));
  });
  return card(L('Ayrılmalar', 'Departures'),
    failed ? el('p', { class: 'form-error', role: 'status' }, explain({ code: 'LEAVE_AUTO_FAILED' })) : null,
    rows.length ? el('ul', { class: 'token-list' }, rows) : null,
    done.length ? el('ul', { class: 'plain-list' }, done) : null);
}

/** HTTPS push hedefi (VDS adresi). */
export function pushCard(h, status) {
  const push = status.push;
  const error = errorBox();
  const url = el('input', { type: 'url', maxlength: 512, autocomplete: 'off', spellcheck: 'false', inputmode: 'url', placeholder: 'https://sunucu.example' });
  const server = el('input', { type: 'text', maxlength: 64, autocomplete: 'off', spellcheck: 'false', class: 'mono' });
  if (push?.url) url.value = push.url;
  const save = el('button', { type: 'submit', class: 'primary' }, push ? L('Hedefi güncelle', 'Update target') : L('Hedefi ayarla', 'Set target'));
  const form = el('form', { onSubmit: event => {
    event.preventDefault();
    return run(save, error, async () => {
      const value = url.value.trim();
      if (!/^https:\/\/[^\s]+$/i.test(value)) throw failure('SYNC_PUSH_URL');
      const body = { url: value };
      if (server.value.trim()) body.server_device_id = server.value.trim();
      await h.api('/v1/sync/push-target', { method: 'PUT', body });
      if (!h.alive()) return;
      await h.refresh(true);
      h.notify(L('Push hedefi kaydedildi.', 'Push target saved.'));
    });
  } },
  field('push-url', L('Sunucu adresi (https)', 'Server address (https)'), url, L('Yalnız https://sunucu[:port][/önek]; kullanıcı bilgisi, sorgu ve parça kabul edilmez. Asıl doğrulama kapi’de yapılır.', 'Only https://server[:port][/prefix]; user info, query and fragment aren’t accepted. The real validation happens in kapi.')),
  field('push-server', L('Sunucu cihaz kimliği (isteğe bağlı)', 'Server device ID (optional)'), server, L('Boş bırakırsan grupta tam bir etkin sunucu üye aranır.', 'If left empty, exactly one active server member is looked up in the group.')),
  actions(save), error);
  const clear = push ? button(L('Hedefi temizle', 'Clear target'), () => {
    if (!h.alive()) return;
    h.setDialog(confirmAction({ title: L('Push hedefi temizlensin mi?', 'Clear the push target?'), description: L('Paketler yeniden yalnız klasör üzerinden taşınır. Kuyruk korunur; veri kaybolmaz.', 'Packages go back to being moved only through the folder. The queue is kept; no data is lost.'), label: L('Temizle', 'Clear'), notify: h.notify, action: () => guard(async () => {
      await h.api('/v1/sync/push-target', { method: 'DELETE' });
      if (!h.alive()) return;
      await h.refresh(true);
      h.notify(L('Push hedefi temizlendi.', 'Push target cleared.'));
    }) }));
  }, 'danger-outline') : null;
  const info = push ? el('dl', { class: 'kv' }, [
    [L('Adres', 'Address'), text(push.url)], [L('Sunucu cihaz kimliği', 'Server device ID'), text(push.server_device_id)],
    [L('Sunucu durumu', 'Server status'), ({ active: L('Etkin', 'Active'), revoked: L('İptal edildi', 'Revoked'), pending: L('Bekliyor', 'Waiting') })[push.server_status] || text(push.server_status, L('bilinmiyor', 'unknown'))], [L('Onaylanan konum (seq)', 'Acknowledged position (seq)'), text(push.acked_through, '0')],
  ].map(([term, value]) => el('div', {}, el('dt', {}, term), el('dd', {}, value)))) : el('p', { class: 'hint' }, L('Push hedefi ayarlı değil; paketler yalnız klasör üzerinden taşınır.', 'No push target set; packages are only moved through the folder.'));
  return card(L('Sunucuya gönder (HTTPS)', 'Send to a server (HTTPS)'), el('p', {}, L('Ayarlarsan paketler klasör yerine VDS/sunucuya gider. Kuyruk korunur; hedefi temizlersen klasör taşıyıcısı sürer.', 'If set, packages go to your server (VPS/VDS) instead of the folder. The queue is kept; if you clear the target, the folder carrier continues.')), info, form, clear ? actions(clear) : null);
}
