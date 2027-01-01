import { L } from '../i18n.js';
import { el, text, button, actions, errorBox, field, submit, explain, wipeInput, createWipeScope } from './ui.js';
import { fingerprintBlock, messageBox } from './sync-text.js';
import { createCancelSlot } from './sync-wizards.js';

/** Docker kurulumunda veri dizini `/data`; grup kurulurken önerilen senkron klasörü. */
export const DEFAULT_FOLDER = '/data/senkron';
const POLL_MS = 3000;
/**
 * Eşleştirmede iki ekranda (bu panel ve bilgisayardaki kapi uygulaması) karşılaştırılan parmak izlerinin adları.
 * Uygulamadaki `fingerprintNames` (app/src/pages/vds/vdsText.ts) ile birebir aynı olmalı (test sınar).
 */
export const FINGERPRINT_NAMES = {
  device: () => L('Bilgisayarın parmak izi', 'Your computer’s fingerprint'),
  server: () => L('VDS’nin (sunucunun) parmak izi', 'Your server’s fingerprint'),
};

/**
 * Eşleştirme durumundan ekran aşaması (saf; test edilir). `status`: `GET /v1/sync/status` gövdesi,
 * `memory.approved`: bu sayfada onay verildi ya da sunucu `approved` dedi.
 * setup (grup yok) · left · member · review (bilgisayarın isteği geldi) · waiting (davet açık) · approved ·
 * connected (onaydan sonra davet kapandı) · idle.
 */
export function connectPhase(status, memory = {}) {
  if (!status || status.enabled !== true) return status?.left_group === true ? 'left' : 'setup';
  if (status.left_group === true) return 'left';
  if (status.owner === false) return 'member';
  const pairing = status.pairing;
  if (pairing && typeof pairing === 'object') {
    if (pairing.state === 'requested') return 'review';
    if (pairing.state === 'approved' || memory.approved) return 'approved';
    return 'waiting';
  }
  if (memory.approved) return 'connected';
  return memory.expired ? 'expired' : 'idle';
}

/**
 * "Bilgisayarını bağla" (K59): VDS panelinde tek bağlantı kodu oluşturur, bilgisayarın isteğini yoklar, iki parmak izini
 * yan yana gösterip tek tıkla onaylar. Sihirbazın 5. adımı ve sunucu rolündeki Senkron sayfası aynı bileşeni kullanır.
 * Grup henüz yoksa önce (kurtarma anahtarıyla, bir kez) kurulur; anahtar alan değerinde kalır ve gönderince silinir.
 * `api`: kapsamlı istemci (path, options). `poll()` bir yoklama turunu hemen çalıştırır (testler için).
 */
export function connectComputer({ api, signal, origin = () => globalThis.location?.origin, onConnected = () => {}, pollMs = POLL_MS } = {}) {
  let disposed = false, status = null, invite = null, timer = null, polling = false, signature = '';
  const memory = { approved: false, expired: false };
  const boxes = [];
  const alive = () => !disposed && !signal?.aborted;
  const cancelSlot = createCancelSlot({ alive });
  const host = el('div', { class: 'stack wz-connect' });
  const note = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const secret = (label, hint) => { const box = messageBox(label, hint); boxes.push(box); return box; };
  const wipe = () => { for (const box of boxes) box.wipe(); boxes.length = 0; };

  let generation = 0;
  let clearRecovery = () => {};
  const forget = () => { generation++; invite = null; clearRecovery(); wipe(); };
  const wipeScope = createWipeScope();
  wipeScope.add(forget);
  const post = (path, body = {}) => api(path, { method: 'POST', body });
  const cancelPairing = (targetPairId, btn, error, doneNote) => submit(btn, error, () => cancelSlot.run(
    signal => api('/v1/sync/reject', { method: 'POST', body: targetPairId ? { pair_id: targetPairId } : {}, signal }),
    async () => {
      invite = null;
      memory.approved = false;
      memory.expired = false;
      wipe();
      note.textContent = doneNote;
      await pollOnce();
    },
  ), { explain });
  const devices = () => (Array.isArray(status?.devices) ? status.devices.filter(item => item && item.is_self !== true && item.status === 'active') : []);
  const deviceList = () => (devices().length
    ? el('div', {}, el('p', { class: 'eyebrow' }, L('Bağlı bilgisayarlar', 'Connected computers')), el('ul', { class: 'wz-devices' }, devices().map(item => el('li', {}, el('strong', {}, text(item.name, L('Adsız cihaz', 'Unnamed device'))), ' ', el('span', { class: 'badge good' }, L('bağlı', 'connected'))))))
    : null);

  function setup() {
    const key = el('input', { type: 'password', name: 'connect-recovery', autocomplete: 'new-password', spellcheck: 'false', maxlength: 1024 });
    clearRecovery = () => wipeInput(key);
    const folder = el('input', { type: 'text', name: 'connect-folder', autocomplete: 'off', spellcheck: 'false', maxlength: 4096, value: DEFAULT_FOLDER });
    const error = errorBox();
    const go = el('button', { type: 'submit', class: 'primary' }, L('Bağlanmaya hazırla', 'Get ready to connect'));
    const form = el('form', { class: 'settings-form', onSubmit: event => {
      event.preventDefault();
      return submit(go, error, async () => {
        if (!key.value.trim() || !folder.value.trim()) throw Object.assign(new Error(L('Alan boş.', 'The field is empty.')), { code: 'SYNC_INPUT' });
        const payload = { folder: folder.value.trim(), recovery_key: key.value.trim() };
        clearRecovery();
        let next;
        try { next = await post('/v1/sync/enable', payload); }
        finally { payload.recovery_key = null; }
        if (!alive()) return;
        status = next && typeof next === 'object' && 'enabled' in next ? next : await api('/v1/sync/status');
        render(true);
      }, { explain });
    } },
    field('connect-recovery', L('Kurtarma anahtarı', 'Recovery key'), key, L('Kurulumda gösterilen anahtar; grubu kurmak için bir kez gerekir ve kaydedilmez.', 'The key shown during setup; it’s needed once to create the group and isn’t saved.')),
    el('details', { class: 'more' }, el('summary', {}, L('Gelişmiş: senkron klasörü', 'Advanced: sync folder')), field('connect-folder', L('Klasör (sunucuda)', 'Folder (on the server)'), folder, L('Sunucunun kendi diskinde; yoksa oluşturulur. Docker kurulumunda varsayılan uygundur.', 'On the server’s own disk; created if missing. The default suits the Docker setup.'))),
    error, actions(go));
    return [el('p', {}, L('Bilgisayarını bağlamadan önce bu sunucuda bir grup kurulur; sunucu grubun sahibi olur. Bu adım kurtarma anahtarını bir kez ister.', 'Before your computer can connect, a group is created on this server and the server becomes its owner. This step asks for the recovery key once.')), form];
  }

  function idle(reason) {
    const error = errorBox();
    const create = button(invite ? L('Yeni kod oluştur', 'Create a new code') : L('Bağlantı kodu oluştur', 'Create a connection code'), () => submit(create, error, async () => {
      const started = generation;
      if (reason === 'stale') {
        const stalePairId = status?.pairing?.pair_id;
        await post('/v1/sync/reject', stalePairId ? { pair_id: stalePairId } : {});
      }
      if (!alive() || started !== generation) return;
      const result = await post('/v1/sync/invite', { url: origin() });
      if (!alive() || started !== generation) return;
      cancelSlot.invalidate();
      memory.approved = false;
      memory.expired = false;
      note.textContent = '';
      wipe();
      invite = { pair_id: result?.pair_id, connect: result?.connect, expires_at: result?.expires_at, owner_fingerprint: result?.owner_fingerprint };
      status = await api('/v1/sync/status');
      render(true);
    }, { explain }), 'primary');
    const lead = reason === 'stale'
      ? L('Açık bir davet var ama kodu bu sayfada yok (kod yalnız bir kez gösterilir). Yeni kod için eskisini kapatabilirsin.', 'There’s an open invite but its code isn’t on this page (the code is shown only once). Close it and create a new one.')
      : reason === 'expired' ? L('Davetin süresi doldu. Yeni bir kod oluştur.', 'The invite expired. Create a new code.')
        : L('Tek bir bağlantı kodu yeter: kodu bilgisayarındaki kapi uygulamasına yapıştır, sonra burada iki parmak izini karşılaştırıp onayla.', 'A single connection code is enough: paste it into the kapi app on your computer, then compare the two fingerprints here and approve.');
    return [el('p', {}, lead), deviceList(), error, actions(create)];
  }

  function waiting(pairing) {
    if (!invite?.connect) return idle('stale');
    const box = secret(L('Bağlantı kodu', 'Connection code'), L('Gizli kod içerir; yalnız kendi bilgisayarına ver. 10 dakika geçerli, tek kullanımlık.', 'Contains a secret code; give it only to your own computer. Valid for 10 minutes, single use.'));
    box.show(invite.connect);
    const owner = pairing?.owner_fingerprint ?? invite?.owner_fingerprint;
    const error = errorBox();
    const targetPairId = pairing?.pair_id ?? invite?.pair_id;
    const cancel = button(L('Eşleştirmeyi iptal et', 'Cancel pairing'), () => cancelPairing(targetPairId, cancel, error, L('Eşleştirme iptal edildi; bu kodla artık bağlanılamaz.', 'Pairing cancelled; this code can no longer be used.')), 'danger-outline');
    return [
      el('ol', { class: 'wz-howto' },
        el('li', {}, L('Bilgisayarında kapi uygulamasını aç; uygulamada VDS sayfasında “Bağlan”a bas (ilk kurulumdaysan “VDS’ye bağla”yı seç).', 'On your computer open the kapi app; on its Server page press “Connect” (if you’re in first-time setup, choose “Connect to your server”).')),
        el('li', {}, L('Aşağıdaki kodu kopyalayıp oraya yapıştır.', 'Copy the code below and paste it there.')),
        el('li', {}, L('İsteği burada görünce parmak izlerini karşılaştırıp onayla.', 'When the request shows up here, compare the fingerprints and approve.'))),
      box.node,
      owner ? fingerprintBlock(FINGERPRINT_NAMES.server(), owner) : null,
      typeof invite.expires_at === 'number' ? el('p', { class: 'hint' }, L(`Davet ${new Date(invite.expires_at * 1000).toLocaleTimeString('tr-TR')} saatine kadar geçerli.`, `The invite is valid until ${new Date(invite.expires_at * 1000).toLocaleTimeString('en-US')}.`)) : null,
      el('p', { class: 'wz-wait', role: 'status' }, L('Bilgisayarın isteği bekleniyor…', 'Waiting for your computer’s request…')),
      error, actions(cancel),
    ];
  }

  function review(pairing) {
    const error = errorBox();
    const approve = button(L('Onayla', 'Approve'), () => submit(approve, error, async () => {
      await post('/v1/sync/approve', { pair_id: pairing.pair_id, fingerprint: pairing.device_fingerprint });
      if (!alive()) return;
      memory.approved = true;
      await pollOnce();
    }, { explain }), 'primary');
    const reject = button(L('Reddet', 'Reject'), () => cancelPairing(pairing.pair_id, reject, error, L('İstek reddedildi; bu kodla artık bağlanılamaz.', 'The request was rejected; this code can no longer be used.')), 'danger-outline');
    return [
      el('p', { class: 'wz-lead2' }, L(`“${text(pairing.device_name, L('Adsız cihaz', 'Unnamed device'))}” bağlanmak istiyor.`, `“${text(pairing.device_name, L('Adsız cihaz', 'Unnamed device'))}” wants to connect.`)),
      el('div', { class: 'wz-compare' },
        fingerprintBlock(FINGERPRINT_NAMES.device(), pairing.device_fingerprint),
        fingerprintBlock(FINGERPRINT_NAMES.server(), pairing.owner_fingerprint)),
      el('p', { class: 'hint' }, L('Bilgisayarının ekranında da aynı iki parmak izi yazıyor mu? Aynıysa onayla; farklıysa hemen reddet: kodu başkası kullanmış olabilir.', 'Does your computer’s screen show the same two fingerprints? If so, approve; if they differ, reject right away: someone else may have used the code.')),
      error, actions(approve, reject),
    ];
  }

  function approved(pairing) {
    const error = errorBox();
    const targetPairId = pairing?.pair_id ?? invite?.pair_id;
    const cancel = targetPairId
      ? button(L('Eşleştirmeyi iptal et', 'Cancel pairing'), () => cancelPairing(targetPairId, cancel, error, L('Eşleştirme iptal edildi; bu kodla artık bağlanılamaz.', 'Pairing cancelled; this code can no longer be used.')), 'danger-outline')
      : null;
    return [
      el('p', { class: 'wz-wait', role: 'status' }, L('Onaylandı. Bilgisayar bağlantıyı tamamlıyor…', 'Approved. Your computer is finishing the connection…')),
      el('p', { class: 'hint' }, L('Birkaç saniye sürer; bilgisayardaki uygulama açık kalmalı.', 'This takes a few seconds; keep the app open on your computer.')),
      cancel ? error : null,
      cancel ? actions(cancel) : null,
    ];
  }

  function draw() {
    const phase = connectPhase(status, memory);
    const pairing = status?.pairing;
    const parts = ({
      setup,
      left: () => [el('p', {}, L('Bu kasa daha önce bir gruptan ayrılmış; yeni bilgisayar bağlanamaz.', 'This vault left a group earlier; no new computer can be connected.'))],
      member: () => [el('p', {}, L('Bu sunucu başka bir cihazın grubunda; bilgisayar bağlama daveti o grubun sahibinden yapılır.', 'This server is in another device’s group; connecting a computer is done by that group’s owner.'))],
      idle: () => idle(pairing ? 'stale' : ''),
      expired: () => idle('expired'),
      waiting: () => waiting(pairing),
      review: () => review(pairing),
      approved: () => approved(pairing),
      connected: () => [el('p', { class: 'wz-done', role: 'status' }, L('Bilgisayar bağlandı. Veri artık bu sunucuya gönderilecek.', 'The computer is connected. Its data will now be sent to this server.')), deviceList(), actions(button(L('Başka bir bilgisayar bağla', 'Connect another computer'), () => { memory.approved = false; invite = null; status = { ...status, pairing: null }; render(true); }))],
    })[phase]();
    return { phase, parts: parts.filter(Boolean) };
  }

  function render(force = false) {
    if (!alive()) return;
    const sig = JSON.stringify([connectPhase(status, memory), status?.pairing, status?.enabled, devices().map(item => item.device_id), Boolean(invite?.connect)]);
    if (!force && sig === signature) return;
    signature = sig;
    wipe();
    clearRecovery();
    clearRecovery = () => {};
    const next = draw();
    host.replaceChildren(...next.parts, note);
    if (next.phase === 'connected') onConnected(devices());
    schedule(next.phase);
  }

  function schedule(phase) {
    const need = phase === 'waiting' || phase === 'review' || phase === 'approved';
    if (need && !timer) { timer = setInterval(() => { poll(); }, pollMs); timer.unref?.(); }
    if (!need && timer) { clearInterval(timer); timer = null; }
  }

  async function pollOnce() {
    const next = await api('/v1/sync/status');
    if (!alive()) return;
    const previous = connectPhase(status, memory);
    status = next;
    if (next?.pairing?.state === 'approved') memory.approved = true;
    if (!next?.pairing && invite?.connect && (previous === 'waiting' || previous === 'review') && !memory.approved) { memory.expired = true; invite = null; }
    render();
  }

  /** Bir yoklama turu; ağ hatası sessizce yutulur (sonraki tur yeniden dener). */
  async function poll() {
    if (polling || !alive()) return;
    polling = true;
    try { await pollOnce(); } catch (error) { if (error?.name === 'AbortError') return; } finally { polling = false; }
  }

  const ready = (async () => {
    try { status = await api('/v1/sync/status'); if (alive()) render(true); }
    catch (error) {
      if (error?.name === 'AbortError' || !alive()) return;
      const failure = errorBox();
      failure.textContent = error.message || L('Durum okunamadı.', 'The status couldn’t be read.');
      failure.hidden = false;
      host.replaceChildren(failure);
    }
  })();
  const dispose = () => {
    disposed = true;
    cancelSlot.abort();
    clearInterval(timer);
    timer = null;
    wipeScope.dispose();
  };
  return { node: host, ready, poll, dispose, get phase() { return connectPhase(status, memory); }, get devices() { return devices(); } };
}
