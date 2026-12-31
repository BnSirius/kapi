import { L, lang } from '../i18n.js';
import { hidingHint, ruleFields as fields } from './view-policy.js';
import { pauseText } from '../format.js';
import { el, heading, card, button, actions, field, empty, errorBox, submit, confirmAction, text } from './ui.js';

export async function privacyView(ctx) {
  const state = el('p', { class: 'pause-state' });
  const pauseError = errorBox();
  const ruleError = errorBox();
  const list = el('ul', { class: 'rule-list' });
  let disposed = false;
  let closeDialog = () => {};
  const alive = () => !disposed && !ctx.signal?.aborted;
  const reload = async () => {
    const rules = await ctx.api('/v1/rules');
    if (!alive()) return;
    const rows = Array.isArray(rules) ? rules : [];
    list.replaceChildren(...rows.filter(rule => rule && typeof rule.field === 'string' && typeof rule.value === 'string').map(rule => el('li', {}, el('div', {}, el('span', { class: 'eyebrow' }, fields[rule.field] || text(rule.field)), el('strong', {}, rule.value)), button(L('Kuralı kaldır', 'Remove rule'), () => {
      closeDialog = confirmAction({ title: L('Saklamama kuralı kaldırılsın mı?', 'Remove this do-not-store rule?'), description: L(`“${rule.value}” için kural kaldırıldığında eşleşen yeni veriler saklanabilir.`, `Once the rule for “${rule.value}” is removed, matching new data may be stored.`), label: L('Kuralı kaldır', 'Remove rule'), notify: ctx.notify, action: async () => {
        await ctx.api('/v1/rules', { method: 'DELETE', body: { field: rule.field, value: rule.value } });
        if (!alive()) return;
        await reload();
        if (alive()) ctx.notify(L('Saklamama kuralı kaldırıldı.', 'Do-not-store rule removed.'));
      } });
    }, 'quiet'))));
    if (!list.childElementCount) list.append(el('li', {}, empty(L('Henüz saklamama kuralı yok.', 'No do-not-store rules yet.'))));
  };
  const pauseButtons = [15, 60, null].map(minutes => {
    const control = button(minutes === 15 ? L('15 dk duraklat', 'Pause 15 min') : minutes === 60 ? L('1 sa duraklat', 'Pause 1 h') : L('Süresiz duraklat', 'Pause indefinitely'), () => submit(control, pauseError, async () => {
      for (const item of pauseButtons) item.disabled = true;
      resume.disabled = true;
      try {
        await ctx.api('/v1/pause', { method: 'POST', body: { minutes } });
        if (!alive()) return;
        await ctx.refreshOverview();
        if (alive()) ctx.notify(L('Veri toplama duraklatıldı.', 'Data collection paused.'));
      } finally { for (const item of pauseButtons) item.disabled = false; resume.disabled = false; }
    }));
    return control;
  });
  const resume = button(L('Toplamayı sürdür', 'Resume collection'), () => submit(resume, pauseError, async () => {
    for (const item of pauseButtons) item.disabled = true;
    try {
      await ctx.api('/v1/resume', { method: 'POST' });
      if (!alive()) return;
      await ctx.refreshOverview();
      if (alive()) ctx.notify(L('Veri toplama sürdürülüyor.', 'Data collection resumed.'));
    } finally { for (const item of pauseButtons) item.disabled = false; }
  }), 'primary');
  const select = el('select', { name: 'field' }, Object.entries(fields).map(([value, label]) => el('option', { value }, label)));
  const value = el('input', { type: 'text', name: 'value', required: true, maxlength: 500, autocomplete: 'off' });
  const add = el('button', { type: 'submit', class: 'primary' }, L('Kural ekle', 'Add rule'));
  const form = el('form', { class: 'rule-form', onSubmit: event => {
    event.preventDefault();
    if (!value.value.trim()) { value.setCustomValidity(L('Eşleşecek değeri yaz.', 'Enter the value to match.')); value.reportValidity(); return; }
    submit(add, ruleError, async () => {
      await ctx.api('/v1/rules', { method: 'POST', body: { field: select.value, value: value.value.trim() } });
      if (!alive()) return;
      value.value = '';
      await reload();
      if (alive()) ctx.notify(L('Saklamama kuralı eklendi.', 'Do-not-store rule added.'));
    });
  } }, field('rule-field', L('Alan', 'Field'), select), field('rule-value', L('Saklanmayacak değer', 'Value not to store'), value), add);
  value.addEventListener('input', () => value.setCustomValidity(''));
  await reload();
  const node = el('div', { class: 'page panel-grid' }, heading(L('Gizlilik', 'Privacy'), L('Veri toplamayı duraklat veya belirli içerikleri girişte ele.', 'Pause data collection or drop specific content on input.'), '03'), card(L('Toplamaya ara ver', 'Take a break from collecting'), state, el('p', {}, L('Duraklatma yeni veri toplamayı durdurur ve anlık durumu temizler. Önceden saklanan geçmiş korunur.', 'Pausing stops new data collection and clears the current status. History already stored is kept.')), actions(...pauseButtons, resume), pauseError), card(L('Hiç saklama', 'Do not store'), el('p', {}, L(`Kurallar verinin girişinde uygulanır: eşleşen yeni veri hiç saklanmaz. Geçmiş kayıtları kendiliğinden silmez. ${hidingHint}`, `Rules apply when data comes in: matching new data is never stored. Existing history isn’t deleted automatically. ${hidingHint}`)), lang === 'en' ? null : el('p', { class: 'hint' }, 'Türkçe I / İ / ı / i varyantları eşleşir; büyük ve küçük harf ayrımı yapılmaz.'), list, el('h3', { class: 'form-heading' }, L('Yeni saklamama kuralı', 'New do-not-store rule')), form, ruleError));
  const update = snapshot => { state.textContent = pauseText(snapshot.status); };
  update(ctx.state);
  return { node, update, dispose: () => { disposed = true; closeDialog(); } };
}
