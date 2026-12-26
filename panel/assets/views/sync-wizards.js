import { L, locale } from '../i18n.js';
import { el, text, card, button, actions, field, errorBox, submit, explain } from './ui.js';
import { fingerprintBlock, pasteField } from './sync-text.js';

export const FOLDER_NOTE = L('Klasör yolu, kapi’yi çalıştıran bilgisayardadır; tarayıcıyı açtığın cihazdaki bir yol değildir. Tam (mutlak) bir yol yaz, örneğin /home/kullanıcı/Syncthing/kapi. Klasör yoksa oluşturulur.', 'The folder path is on the computer running kapi, not on the device where you opened the browser. Enter a full (absolute) path, for example /home/user/Syncthing/kapi. The folder is created if it doesn’t exist.');

/** Single-slot cancellable action with epoch invalidation so stale/aborted calls never mutate state. */
export function createCancelSlot({ alive = () => true, track } = {}) {
  let seq = 0;
  let active = null;
  const abort = () => {
    if (active) {
      active.controller.abort();
      active.done();
      active = null;
    }
  };
  const invalidate = () => {
    abort();
    seq += 1;
  };
  async function run(fn, onSuccess, guard = () => true) {
    abort();
    const mySeq = seq;
    const tracked = track ? track() : { controller: new AbortController(), done: () => {} };
    active = tracked;
    try {
      await fn(tracked.controller.signal);
    } catch (error) {
      if (error?.name === 'AbortError' || !alive() || mySeq !== seq || !guard()) return;
      throw error;
    } finally {
      tracked.done();
      if (active === tracked) active = null;
    }
    if (!alive() || mySeq !== seq || !guard()) return;
    await onSuccess?.();
  }
  return { invalidate, run, abort };
}

// ---- owner: invite → approve → finalize ----------------------------------------------------------
export function ownerWizard({ ctx, status, alive, trackAbort, secret, post, refreshQuiet }) {
  let pairId = status?.pairing?.pair_id ?? null;
  let pairState = status?.pairing?.state ?? null;
  const cancelSlot = createCancelSlot({ alive, track: trackAbort });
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
  const cancelPair = (targetPairId, btn, errBox, doneMessage) => submit(btn, errBox, () => cancelSlot.run(
    signal => ctx.api('/v1/sync/reject', { method: 'POST', body: targetPairId ? { pair_id: targetPairId } : {}, signal }),
    () => {
      clearPairUi();
      ctx.notify(doneMessage);
      refreshQuiet();
    },
    () => !targetPairId || pairId === targetPairId,
  ), { explain });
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
    cancelSlot.invalidate();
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
    if (result.pair_id !== pairId) cancelSlot.invalidate();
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
    cancelSlot.invalidate();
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
export function joinWizard({ ctx, status, alive, trackAbort, secret, post, refresh, refreshQuiet }) {
  const pending = status?.join;
  let joinPairId = pending?.pair_id ?? null;
  let joinState = pending?.state ?? null;
  const cancelSlot = createCancelSlot({ alive, track: trackAbort });
  const folder = el('input', { type: 'text', id: 'join-folder', maxlength: 4096, autocomplete: 'off', spellcheck: 'false', placeholder: L('/home/kullanıcı/Syncthing/kapi', '/home/user/Syncthing/kapi') });
  const name = el('input', { type: 'text', id: 'join-name', maxlength: 48, autocomplete: 'off', placeholder: L('Örn. Dizüstü', 'E.g. Laptop') });
  const invite = pasteField('join-invite', L('Davet', 'Invite'), L('Sahip cihazda “Davet oluştur” çıktısı. Gizli kod içerir.', 'Output of “Create invite” on the owner device. Contains a secret code.'));
  const ownerFp = el('input', { type: 'text', id: 'join-owner-fp', maxlength: 256, autocomplete: 'off', spellcheck: 'false', class: 'mono' });
  const requestBox = secret(L('İstek', 'Request'), L('Sahip cihazda “Yeni cihazın isteğini onayla” alanına yapıştır.', 'Paste it into “Approve the new device’s request” on the owner device.'));
  const ownFps = el('div', { class: 'stack' });
  const err1 = errorBox(), err2 = errorBox(), err3 = errorBox(), errCancel = errorBox();
  const waitingHost = el('div', { class: 'stack', hidden: true });
  const cancelJoin = button(L('Eşleştirmeyi iptal et', 'Cancel pairing'), () => submit(cancelJoin, errCancel, () => {
    if (!joinPairId) return;
    const targetPairId = joinPairId;
    return cancelSlot.run(
      signal => ctx.api('/v1/sync/join-cancel', { method: 'POST', body: { pair_id: targetPairId }, signal }),
      () => {
        requestBox.wipe();
        ownFps.replaceChildren();
        confirmBox.wipe();
        joinPairId = null;
        joinState = null;
        updateWaiting();
        ctx.notify(L('Eşleştirme iptal edildi.', 'Pairing cancelled.'));
        refreshQuiet();
      },
      () => joinPairId === targetPairId,
    );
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
    cancelSlot.invalidate();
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
    cancelSlot.invalidate();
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
