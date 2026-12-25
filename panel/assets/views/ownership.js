import { L } from '../i18n.js';
import { el, field, button, actions, errorBox, confirmAction } from './ui.js';

/** Server `owner_label` values are generated in Turkish; map known values in English mode. */
export function ownerLabel(info) {
  const raw = typeof info?.owner_label === 'string' ? info.owner_label : '';
  if (raw === 'Devredilmeyi bekliyor' || (!raw && info?.owner === null)) return L('Devredilmeyi bekliyor', 'Waiting for handover');
  if (raw === 'Bu cihazda toplanıyor' || (!raw && info?.local === true)) return L('Bu cihazda toplanıyor', 'Collected on this device');
  if (raw === 'Sunucuda' || (!raw && info?.owner === 'server')) return L('Sunucuda', 'On the server');
  const match = raw.match(/^(.+) cihazında$/);
  if (match) return L(raw, `On ${match[1]}`);
  return raw;
}

/** Sentence-embedded form for `source-card.js` (“This source is collected …”). */
export function ownerPhrase(info) {
  const raw = typeof info?.owner_label === 'string' ? info.owner_label : '';
  if (raw === 'Devredilmeyi bekliyor' || (!raw && info?.owner === null)) return L(raw || 'devredilmeyi bekliyor', 'waiting for handover');
  if (raw === 'Bu cihazda toplanıyor' || (!raw && info?.local === true)) return L(raw || 'bu cihazda', 'on this device');
  if (raw === 'Sunucuda' || (!raw && info?.owner === 'server')) return L(raw || 'Sunucuda', 'on the server');
  const match = raw.match(/^(.+) cihazında$/);
  if (match) return L(raw, `on ${match[1]}`);
  return raw || L('başka bir cihazda', 'on another device');
}

export function ownershipControls(ctx, name, initial, changed) {
  let info = initial, close = () => {}, disposed = false;
  const alive = () => !disposed && !ctx.signal?.aborted;
  const owner = el('strong', {}, ownerLabel(info));
  const label = el('p', { class: 'source-owner', role: 'status' }, L('Toplayan: ', 'Collected by: '), owner);
  const node = el('div', {}, label);
  if (name === 'activitywatch') return { node, dispose() {} };
  const target = el('input', { type: 'text', maxlength: 36, autocomplete: 'off' });
  const record = el('textarea', { rows: 3, spellcheck: 'false' });
  const error = errorBox();
  const path = `/v1/sources/${name}`;
  const release = button(L('Kaynağı bırak', 'Release source'), () => {
    if (!alive()) return;
    close = confirmAction({ title: L('Kaynak bırakılsın mı?', 'Release this source?'), description: L(`Bu cihazdaki ${name} bağlantı bilgileri silinecek. Toplama duracak; hedef cihazda yeniden bağlanman gerekecek.`, `The ${name} connection details on this device will be deleted. Collection stops; you’ll need to reconnect on the target device.`), label: L('Bağlantıyı sil ve bırak', 'Delete connection and release'), notify: ctx.notify, action: async () => {
      const result = await ctx.api(`${path}/release`, { method: 'POST', body: { target: target.value.trim() } });
      if (!alive()) return;
      record.value = JSON.stringify(result);
      info = { local: false, owner_label: L('Devredilmeyi bekliyor', 'Waiting for handover') };
      draw(); changed(info); ctx.refreshOverview?.();
    } });
  }, 'danger-outline');
  const claim = button(L('Kaynağı devral', 'Take over source'), () => {
    if (!alive()) return;
    close = confirmAction({ title: L('Kaynak devralınsın mı?', 'Take over this source?'), description: L('Yalnız bu cihazı hedefleyen güncel devir kaydı kabul edilir. Ardından aynı kaynak hesabını yeniden bağla ve etkinleştir.', 'Only a current handover record targeting this device is accepted. Then reconnect the same source account and enable it.'), label: L('Devral', 'Take over'), notify: ctx.notify, action: async () => {
      let body;
      try { body = JSON.parse(record.value); } catch { throw new Error(L('Devir kaydı geçerli JSON olmalı.', 'The handover record must be valid JSON.')); }
      const result = await ctx.api(`${path}/claim`, { method: 'POST', body });
      if (!alive()) return;
      info = result;
      record.value = ''; draw(); changed(info); ctx.refreshOverview?.();
    } });
  });
  function draw() { owner.textContent = ownerLabel(info); release.disabled = !info.local; }
  node.append(el('details', {}, el('summary', {}, L('Kaynak sahipliğini aktar', 'Transfer source ownership')), field(`${name}-target`, L('Hedef cihaz kimliği', 'Target device ID'), target, L('Hedef panelindeki cihaz kimliğini kullan. Sunucu modeli için server değeri ayrılmıştır.', 'Use the device ID shown in the target’s panel. The value server is reserved for the server model.')), field(`${name}-handoff`, L('Devir kaydı', 'Handover record'), record, L('Bıraktıktan sonra bu kaydı hedef cihaza kopyala. Sır içermez; geçmiş ve hesap bağlamı nedeniyle özel tut.', 'After releasing, copy this record to the target device. It contains no secrets; keep it private because of history and account context.')), actions(release, claim), error));
  draw();
  return { node, dispose: () => { disposed = true; close(); } };
}
