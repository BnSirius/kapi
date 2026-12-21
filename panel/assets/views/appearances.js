import { L } from '../i18n.js';
import { el, text, heading, card, button, field, check, empty, errorBox, showError, confirmAction } from './ui.js';
import { viewList, eventTypes, nowSlots, usageKinds, ruleFields } from './view-policy.js';

// İzinler API'de üç listede durur (event_types / now_slots / usage_kinds); arayüzde kaynak kaynak gruplanır.
// Her öğe: [liste, değer, etiket]. Girdi kimlikleri `view-<liste>-<değer>` olarak kalır.
const GROUPS = [
  { source: 'music', label: L('Müzik', 'Music'), items: [['event_types', 'listen', L('Dinleme geçmişi', 'Listening history')], ['now_slots', 'listening', L('Şu an çalan', 'Now playing')]] },
  { source: 'watch', label: L('İzleme', 'Watching'), items: [['event_types', 'watch', L('İzleme geçmişi', 'Watch history')], ['now_slots', 'watching', L('Şu an izlenen', 'Now watching')]] },
  { source: 'games', label: L('Oyunlar', 'Games'), items: [['event_types', 'game', L('Oyun geçmişi', 'Game history')], ['now_slots', 'game', L('Şu an oynanan', 'Playing now')], ['event_types', 'achievement', L('Başarımlar', 'Achievements')]] },
  { source: 'books', label: L('Kitaplar', 'Books'), items: [['event_types', 'read', L('Okunan kitaplar', 'Books read')]] },
  { source: 'books', label: L('Puanlar', 'Ratings'), items: [['event_types', 'rating', L('Verdiğin puanlar', 'Your ratings')]] },
  { source: 'work', label: L('Çalışma', 'Work'), items: [['event_types', 'work', L('Görev ve proje süreleri', 'Task and project time')]] },
  { source: 'usage', label: L('Bilgisayar kullanımı', 'Computer usage'), items: [['usage_kinds', 'app', L('Uygulama süreleri', 'App time')], ['usage_kinds', 'domain', L('Site süreleri', 'Website time')], ['now_slots', 'app', L('Şu an açık uygulama', 'Current app')]] },
];
const LISTS = { event_types: eventTypes, now_slots: nowSlots, usage_kinds: usageKinds };
const PUBLIC_ENDPOINTS = [L('/public/now · Anlık durum', '/public/now · Current status'), L('/public/timeline · Olaylar (start, end, type, limit, cursor)', '/public/timeline · Events (start, end, type, limit, cursor)'), L('/public/usage · Kullanım (start, end, kind, group, limit)', '/public/usage · Usage (start, end, kind, group, limit)')];

const blocked = (view, value) => view?.id === 'public' && value === 'achievement';

/** Listede görünen tek satırlık özet: hangi kaynaklar paylaşılıyor. */
export function viewSummary(view) {
  if (view.id === 'owner') return L('Her şeyi görür', 'Sees everything');
  const on = GROUPS.filter(group => group.items.some(([key, value]) => view[key]?.includes(value) && !blocked(view, value))).map(group => group.label);
  return on.length ? on.join(', ') : L('Hiçbir veri paylaşılmıyor', 'Shares nothing');
}

function describe(view) {
  if (!view) return L('Yeni görünümü bir token’a bağladığında o token yalnız burada işaretlediğin verileri görür.', 'When you link the new view to a token, that token only sees the data you tick here.');
  if (view.id === 'owner') return L('Sahip görünümü bütün verileri görür, hep açıktır ve değiştirilemez. Kendi uygulamaların için kullanılır.', 'The owner view sees all data, is always on and can’t be changed. It’s meant for your own apps.');
  if (view.id === 'public') return L('Bu görünüm token gerektirmeden, herkese açık adreslerden okunur. Yayın kapalıyken hiçbir şey görünmez. Açmadan önce neyi paylaştığını kontrol et.', 'This view is read without a token from public addresses. Nothing is visible while publishing is off. Check what you share before turning it on.');
  return L('Bu görünüme bağlı token’lar yalnız aşağıda işaretlediğin verileri görür.', 'Tokens linked to this view only see the data ticked below.');
}

export async function appearancesView(ctx) {
  let disposed = false, busy = false, selected = null, version = 0;
  let closeDialog = () => {};
  const alive = () => !disposed && !ctx.signal?.aborted;
  let views = viewList(await ctx.api('/v1/views'));
  const list = el('ul', { class: 'view-list', 'aria-label': L('Görünümler', 'Views') });
  const editor = el('div', { class: 'view-editor' });
  const status = el('p', { class: 'hint view-status', role: 'status', 'aria-live': 'polite' });
  const fresh = button(L('Yeni görünüm', 'New view'), () => { if (!busy && alive()) { edit(null, true); reveal(); } }, 'primary');
  const path = id => `/v1/views/${encodeURIComponent(id)}`;
  // Dar ekranda liste düzenleyicinin üstünde kalır; seçince düzenleyiciye kaydır.
  const reveal = () => {
    if (typeof matchMedia === 'function' && matchMedia('(max-width: 1100px)').matches) editor.scrollIntoView?.({ block: 'start', behavior: 'smooth' });
  };

  function drawList() {
    list.replaceChildren(...views.map(view => {
      const publicView = view.id === 'public';
      const state = publicView
        ? el('span', { class: view.enabled ? 'badge good' : 'badge' }, view.enabled ? L('Yayında', 'Published') : L('Yayında değil', 'Not published'))
        : el('span', { class: view.enabled ? 'badge good' : 'badge' }, view.enabled ? L('Etkin', 'Active') : L('Kapalı', 'Off'));
      const item = el('button', { type: 'button', class: 'view-item', onClick: () => { if (!busy && alive()) { edit(view, true); reveal(); } } },
        el('span', { class: 'view-item-name' }, view.name),
        el('span', { class: 'view-item-summary' }, viewSummary(view)),
        el('span', { class: 'badges' }, state, view.builtin ? el('span', { class: 'badge' }, L('Yerleşik', 'Built-in')) : null, view.rules.length ? el('span', { class: 'badge' }, L(`${view.rules.length} gizleme`, `${view.rules.length} hidden`)) : null));
      item.setAttribute('aria-label', L(`${text(view.name)} görünümünü düzenle`, `Edit view ${text(view.name)}`));
      item.setAttribute('aria-pressed', String(selected === view.id));
      item.disabled = busy;
      return el('li', {}, item);
    }));
    if (!views.length) list.append(el('li', {}, empty(L('Henüz görünüm yok.', 'No views yet.'))));
    fresh.disabled = busy;
  }

  function edit(view, focus = false) {
    selected = view?.id ?? null;
    const epoch = ++version;
    const owner = view?.id === 'owner', publicView = view?.id === 'public';
    const current = () => alive() && epoch === version;
    const error = errorBox();
    status.textContent = '';
    const name = el('input', { type: 'text', required: true, maxlength: 200, autocomplete: 'off' });
    name.value = view?.name ?? '';
    name.addEventListener('input', () => name.setCustomValidity(''));

    // Yeni görünümde geçmiş kapalı, anlık durum açık başlar (önceki davranış).
    const inputs = { event_types: {}, now_slots: {}, usage_kinds: {} };
    const devices = check('view-device-names', L('Cihaz adları', 'Device names'), view?.show_device_names ?? false);
    const rows = GROUPS.map(group => {
      const checks = group.items.map(([key, value, label]) => {
        const initial = view ? view[key].includes(value) : key === 'now_slots';
        const option = check(`view-${key}-${value}`, label, initial && !blocked(view, value));
        if (blocked(view, value)) { option.input.disabled = true; option.node.classList?.add('is-blocked'); option.node.setAttribute('title', L('Başarımlar herkese açık yayınlanmaz.', 'Achievements are never published publicly.')); }
        inputs[key][value] = option.input;
        return option.node;
      });
      if (group.source === 'usage') checks.push(devices.node);
      return el('fieldset', { class: 'perm-row', 'data-source': group.source },
        el('legend', {}, el('span', { class: 'perm-dot', 'aria-hidden': 'true' }), group.label),
        el('div', { class: 'perm-options' }, checks));
    });
    const enabled = check('view-enabled', publicView ? L('Herkese açık yayını aç', 'Publish publicly') : L('Görünüm etkin', 'View active'), view?.enabled ?? true,
      publicView ? L('Açınca işaretlediğin veriler token olmadan okunabilir. Kaydederken ayrıca onay istenir.', 'When on, the ticked data can be read without a token. Saving asks for an extra confirmation.') : L('Kapalı görünüme bağlı token’lar veri okuyamaz.', 'Tokens linked to a disabled view can’t read data.'));
    const controls = el('fieldset', { class: 'view-controls', disabled: owner });
    const locks = [controls];
    const apply = updated => {
      viewList([updated]);
      views = views.some(item => item.id === updated.id) ? views.map(item => item.id === updated.id ? updated : item) : [...views, updated];
      edit(updated);
    };
    async function run(action, message, propagate = false) {
      if (busy || !current() || owner) return;
      busy = true;
      const disabled = locks.map(node => node.disabled);
      locks.forEach(node => { node.disabled = true; });
      error.hidden = true;
      status.textContent = L('İşlem sürüyor…', 'Working…');
      editor.setAttribute('aria-busy', 'true');
      drawList();
      try {
        await action();
        if (alive()) { status.textContent = message; ctx.notify(message); }
      } catch (failure) {
        if (current() && failure.name !== 'AbortError') {
          status.textContent = '';
          showError(error, failure);
          if (propagate) throw failure;
        }
      } finally {
        busy = false;
        if (current()) locks.forEach((node, i) => { node.disabled = disabled[i]; });
        if (alive()) { editor.setAttribute('aria-busy', 'false'); drawList(); }
      }
    }
    const form = el('form', { class: 'view-form', onSubmit: event => {
      event.preventDefault();
      if (busy || owner || !current()) return;
      if (!name.value.trim()) { name.setCustomValidity(L('Görünüm için bir ad yaz.', 'Give the view a name.')); name.reportValidity(); return; }
      const body = { name: name.value.trim(), show_device_names: devices.input.checked };
      for (const [key, labels] of Object.entries(LISTS)) body[key] = Object.keys(labels).filter(value => inputs[key][value]?.checked && !blocked(view, value));
      if (view) body.enabled = enabled.input.checked;
      const action = async () => {
        const result = await ctx.api(view ? path(view.id) : '/v1/views', { method: view ? 'PUT' : 'POST', body });
        if (current()) apply(result);
      };
      const message = view ? L('Görünüm kaydedildi.', 'View saved.') : L('Görünüm oluşturuldu.', 'View created.');
      if (publicView && !view.enabled && body.enabled) {
        closeDialog = confirmAction({ title: L('Herkese açık yayın açılsın mı?', 'Publish publicly?'), description: L('İşaretlediğin veriler token olmadan okunabilecek. Gizleme kuralları uygulanır. Yayını buradan istediğin an kapatabilirsin.', 'The ticked data will be readable without a token. Hiding rules still apply. You can turn publishing off here at any time.'), label: L('Yayını aç', 'Publish'), notify: ctx.notify, action: () => run(action, message, true) });
      } else return run(action, message);
    } }, controls, error);

    const save = el('button', { type: 'submit', class: 'primary' }, view ? L('Görünümü kaydet', 'Save view') : L('Görünüm oluştur', 'Create view'));
    const footer = el('div', { class: 'actions view-actions' }, save);
    if (view) {
      const remove = button(L('Görünümü sil', 'Delete view'), () => {
        if (busy || view.builtin || owner || !current()) return;
        closeDialog = confirmAction({ title: L('Görünüm silinsin mi?', 'Delete this view?'), description: L(`“${text(view.name)}” ve gizleme kuralları kaldırılacak. Kaynak kayıtları korunur.`, `“${text(view.name)}” and its hiding rules will be removed. Source records are kept.`), label: L('Görünümü sil', 'Delete view'), notify: ctx.notify, action: () => run(async () => {
          try { await ctx.api(path(view.id), { method: 'DELETE' }); }
          catch (failure) { if (failure.status === 409) throw new Error(L('Bağlı token var. Token’lar sayfasında önce bu görünüme bağlı token’ları iptal et; kapalı görünümün token’ları da silmeyi engeller.', 'Tokens are linked to it. Revoke the tokens linked to this view on the Tokens page first; tokens of a disabled view also block deletion.')); throw failure; }
          if (!current()) return;
          views = views.filter(item => item.id !== view.id);
          edit(null);
        }, L('Görünüm silindi.', 'View deleted.'), true) });
      }, 'danger-outline');
      remove.disabled = view.builtin || owner;
      if (view.builtin) remove.setAttribute('title', L('Yerleşik görünümler silinemez.', 'Built-in views can’t be deleted.'));
      footer.append(remove);
    }
    controls.append(
      field('view-name', L('Görünüm adı', 'View name'), name),
      el('div', { class: 'perm-block' },
        el('h3', { class: 'form-heading' }, L('Neleri görebilsin?', 'What can it see?')),
        el('p', { class: 'hint' }, owner ? L('Sahip her şeyi görür.', 'The owner sees everything.') : L('İşaretlemediğin hiçbir veri bu görünümden okunamaz.', 'Nothing you leave unticked can be read through this view.')),
        el('div', { class: 'perm-grid' }, rows)),
      view ? enabled.node : el('p', { class: 'hint' }, L('Yeni görünüm etkin oluşturulur; kaydettikten sonra kapatabilirsin.', 'A new view is created active; you can turn it off after saving.')),
      footer);

    const parts = [el('p', { class: 'view-lead' }, describe(view)), form];
    if (publicView) {
      parts.push(el('details', { class: 'view-dev' },
        el('summary', {}, L('Geliştiriciler için: herkese açık adresler', 'For developers: public addresses')),
        el('ul', {}, PUBLIC_ENDPOINTS.map(label => el('li', {}, el('code', {}, label)))),
        el('p', { class: 'hint' }, L('Yalnız bu görünüm tokensız okunur. Yayın kapalıysa veya kasa kilitliyse 404 döner. Tokensız SSE yoktur. Host izin listesi geçerlidir; CORS açılmaz. Aynı origin veya reverse proxy gerekir.', 'Only this view can be read without a token. If publishing is off or the vault is locked it returns 404. There is no token-free SSE. The host allowlist applies; CORS isn’t enabled. Same origin or a reverse proxy is required.'))));
    }
    editor.replaceChildren(card(view ? view.name : L('Yeni görünüm', 'New view'), ...parts));

    if (view) {
      const rules = el('ul', { class: 'rule-list' });
      for (const rule of view.rules) {
        const removeRule = button(L('Gizleme kuralını kaldır', 'Remove hiding rule'), () => run(async () => {
          await ctx.api(`${path(view.id)}/rules`, { method: 'DELETE', body: rule });
          if (current()) apply({ ...view, rules: view.rules.filter(item => item !== rule) });
        }, L('Gizleme kuralı kaldırıldı.', 'Hiding rule removed.')), 'quiet');
        removeRule.disabled = owner;
        locks.push(removeRule);
        rules.append(el('li', {}, el('div', {}, el('span', { class: 'eyebrow' }, ruleFields[rule.field]), el('strong', {}, rule.value)), removeRule));
      }
      if (!view.rules.length) rules.append(el('li', {}, empty(L('Henüz gizlenen bir şey yok.', 'Nothing hidden yet.'))));
      const ruleField = el('select', {}, Object.entries(ruleFields).map(([value, label]) => el('option', { value }, label)));
      const value = el('input', { type: 'text', required: true, maxlength: 500, autocomplete: 'off', placeholder: L('Örn. bir sanatçı ya da uygulama adı', 'E.g. an artist or app name') });
      value.addEventListener('input', () => value.setCustomValidity(''));
      const ruleControls = el('fieldset', { class: 'view-rule-form', disabled: owner }, field('view-rule-field', L('Ne gizlensin?', 'What to hide?'), ruleField), field('view-rule-value', L('Adı (tam eşleşme)', 'Name (exact match)'), value), el('button', { type: 'submit', class: 'primary' }, L('Gizleme kuralı ekle', 'Add hiding rule')));
      locks.push(ruleControls);
      const ruleForm = el('form', { onSubmit: event => {
        event.preventDefault();
        if (busy || owner || !current()) return;
        if (!value.value.trim()) { value.setCustomValidity(L('Eşleşecek değeri yaz.', 'Enter the value to match.')); value.reportValidity(); return; }
        return run(async () => {
          const rule = await ctx.api(`${path(view.id)}/rules`, { method: 'POST', body: { field: ruleField.value, value: value.value.trim() } });
          if (current()) apply({ ...view, rules: view.rules.filter(item => item.field !== rule.field || item.value !== rule.value).concat(rule) });
        }, L('Gizleme kuralı eklendi.', 'Hiding rule added.'));
      } }, ruleControls);
      editor.append(card(L('Bu görünümde gizlenenler', 'Hidden in this view'),
        el('p', {}, L('Tek tek sanatçı, dizi, uygulama ya da siteyi bu görünümde hiç göstermemek için ekle. Veri silinmez ve toplanmaya devam eder; yalnız bu görünümden gizlenir. Yeni verinin hiç tutulmamasını istiyorsan Gizlilik sayfasındaki Hiç saklama yeni verinin kaydedilmesini engeller.', 'Add a single artist, show, app or website to never show it in this view. Data isn’t deleted and keeps being collected; it’s only hidden from this view. If you want new data not to be stored at all, Do not store on the Privacy page prevents new data from being saved.')),
        el('p', { class: 'hint' }, L('Ad tam eşleşmeli; büyük/küçük harf, Türkçe I / İ / ı / i farkı ve fazladan boşluklar önemsenmez. Eşleşen kayıt ya da anlık durum bütünüyle gizlenir.', 'The name must match exactly; letter case and extra spaces are ignored. A matching record or current status is hidden entirely.')),
        rules, ruleForm));
    }
    drawList();
    if (focus && !owner) name.focus();
  }

  edit(views.find(view => view.id === 'public') ?? views[0] ?? null);
  const side = el('div', { class: 'view-side' }, card(L('Görünümlerin', 'Your views'), list, el('div', { class: 'actions' }, fresh),
    el('p', { class: 'hint' }, L('Token oluştururken bir görünüm seçersin. Birine veri açacaksan yeni bir görünüm oluşturup yalnız gerekenleri işaretle.', 'You pick a view when creating a token. To share data with someone, create a new view and tick only what’s needed.'))));
  const node = el('div', { class: 'page' },
    heading(L('Görünümler', 'Views'), L('Token’ların hangi verileri görebileceğini belirle. Her token bir görünüme bağlanır ve yalnız onun izin verdiğini okur.', 'Decide which data your tokens can see. Every token is linked to a view and only reads what it allows.'), '06'),
    el('div', { class: 'views-layout' }, side, el('div', { class: 'view-main' }, status, editor)));
  return { node, dispose() { disposed = true; version++; closeDialog(); } };
}
