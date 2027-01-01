import { L } from '../i18n.js';
import { date } from '../format.js';
import { copyText } from './sync-text.js';
import { el, text, card, button, actions, field, check, empty, errorBox, showError, confirmAction, wipeInput, createWipeScope } from './ui.js';

const WEBHOOK_EVENTS = [
  ['event.created', L('event.created · Yeni olay', 'event.created · Event created')],
  ['review.updated', L('review.updated · İnceleme güncellendi', 'review.updated · Review updated')],
  ['review.deleted', L('review.deleted · İnceleme silindi', 'review.deleted · Review deleted')],
  ['source.failed', L('source.failed · Kaynak hatası', 'source.failed · Source failed')],
  ['sync.completed', L('sync.completed · Senkron tamamlandı', 'sync.completed · Sync completed')],
];

function timestamp(value) {
  if (typeof value === 'number' && Number.isFinite(value)) {
    return date(value < 1e12 ? value * 1000 : value);
  }
  return date(value);
}

function webhookErrorText(error) {
  if (error?.status === 403 && error?.code === 'PASSWORD_REQUIRED') {
    return L('Bu işlem için parolanla giriş yapman gerekiyor.', 'You need to sign in with your password for this action.');
  }
  const byStatus = {
    400: L('Webhook ayarları geçersiz. Ad, adres ve en az bir olay türünü kontrol et.', 'Invalid webhook settings. Check the name, URL and at least one event type.'),
    401: L('Oturum sona erdi. Yeniden giriş yap.', 'Your session has ended. Sign in again.'),
    403: L('İşlem doğrulanamadı. Sayfayı yenileyip yeniden dene.', 'The action couldn’t be verified. Refresh the page and try again.'),
    404: L('Webhook bulunamadı.', 'Webhook not found.'),
    413: L('Webhook sınırı veya boyut sınırı aşıldı.', 'Webhook or payload limit exceeded.'),
    503: L('kapi kilitli. Yeniden giriş yap.', 'kapi is locked. Sign in again.'),
  };
  return byStatus[error?.status] ?? (error?.message || L('İşlem tamamlanamadı. Yeniden dene.', 'The action couldn’t be completed. Try again.'));
}

export async function webhooksCard(ctx, { registerPagehide = true } = {}) {
  let disposed = false;
  let busy = false;
  let closeDialog = () => {};
  const alive = () => !disposed && !ctx.signal?.aborted;

  const list = el('ul', { class: 'webhook-list' });
  const error = errorBox();
  const status = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const plaintext = el('textarea', { id: 'created-webhook-secret', readOnly: true, rows: 2, spellcheck: 'false', autocomplete: 'off', 'aria-describedby': 'webhook-warning' });
  const copyStatus = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });

  const wipeScope = createWipeScope({ registerPagehide: registerPagehide && alive() });
  const wipe = () => {
    wipeInput(plaintext);
    secretBox.hidden = true;
    copyStatus.textContent = '';
  };
  wipeScope.add(wipe);

  const copy = button(L('Sırrı kopyala', 'Copy secret'), async () => {
    if (!alive()) return;
    const value = plaintext.value;
    const isCurrent = () => alive() && !secretBox.hidden && plaintext.value === value;
    const copied = await copyText(value, () => {
      plaintext.focus();
      plaintext.select();
    }, isCurrent);
    if (!isCurrent()) return;
    copyStatus.textContent = copied
      ? L('Panoya kopyalandı. Güvenli bir yerde sakla.', 'Copied to the clipboard. Keep it somewhere safe.')
      : L('Otomatik kopyalama kullanılamıyor. Seçili sırrı elle kopyala.', 'Automatic copy isn’t available. Copy the selected secret by hand.');
  });

  const secretBox = el('section', { class: 'token-secret', hidden: true, 'aria-labelledby': 'webhook-secret-title' },
    el('h3', { id: 'webhook-secret-title' }, L('Webhook imza sırrı hazır', 'Webhook signing secret is ready')),
    el('p', { id: 'webhook-warning' }, L('Bu sır yalnız bir kez gösterilir. Şimdi güvenli bir yere kopyala. Bu ekranı kapattığında tekrar göremezsin.', 'This secret is shown only once. Copy it somewhere safe now. You can’t see it again after closing this screen.')),
    el('label', { for: 'created-webhook-secret' }, L('Yeni webhook sırrı', 'New webhook secret')),
    plaintext,
    actions(copy, button(L('Sırrı gizle', 'Hide secret'), wipe)),
    copyStatus);

  function renderList(items) {
    const rows = items.filter(item => item && item.id != null).map(hook => {
      const remove = button(L('Sil', 'Delete'), () => {
        if (!alive() || busy) return;
        closeDialog = confirmAction({
          title: L('Webhook silinsin mi?', 'Delete this webhook?'),
          description: L(`“${text(hook.name)}” webhook’u silinir ve olay bildirimi almayı bırakır. Bu işlem geri alınamaz.`, `The “${text(hook.name)}” webhook will be deleted and stop receiving event notifications. This can’t be undone.`),
          label: L('Webhook’u sil', 'Delete webhook'),
          notify: ctx.notify,
          action: () => run(async () => {
            await ctx.api(`/v1/webhooks/${encodeURIComponent(hook.id)}`, { method: 'DELETE' });
            if (!alive()) return;
            wipe();
            await load(false);
            if (!alive()) return;
            ctx.notify?.(L('Webhook silindi.', 'Webhook deleted.'));
          }, true),
        });
      }, 'danger-outline');
      return el('li', { class: 'webhook-row' },
        el('div', { class: 'webhook-main' },
          el('h3', {}, text(hook.name)),
          el('p', { class: 'hint mono' }, text(hook.url)),
          el('div', { class: 'badges' },
            (Array.isArray(hook.events) ? hook.events : []).map(ev => el('span', { class: 'badge' }, text(ev))),
            hook.enabled ? el('span', { class: 'badge good' }, L('Etkin', 'Active')) : el('span', { class: 'badge' }, L('Kapalı', 'Off'))),
          el('dl', { class: 'webhook-dates' },
            el('div', {}, el('dt', {}, L('Oluşturulma', 'Created')), el('dd', {}, timestamp(hook.created_at))),
            el('div', {}, el('dt', {}, L('Güncellenme', 'Updated')), el('dd', {}, timestamp(hook.updated_at))))),
        remove);
    });
    if (!rows.length) rows.push(el('li', {}, empty(L('Henüz tanımlı webhook yok.', 'No webhooks configured yet.'))));
    list.replaceChildren(...rows);
  }

  async function load(strict = false) {
    if (!alive()) return;
    try {
      const response = await ctx.api('/v1/webhooks');
      if (!alive()) return;
      if (Array.isArray(response?.webhooks)) renderList(response.webhooks);
      else renderList([]);
    } catch (failure) {
      if (!alive() || failure?.name === 'AbortError') return;
      if (strict) throw failure;
      // Older backends / test mocks may not expose /v1/webhooks.
      renderList([]);
    }
  }

  const name = el('input', { type: 'text', required: true, maxlength: 120, autocomplete: 'off', name: 'webhook-name' });
  const url = el('input', { type: 'url', required: true, maxlength: 2048, autocomplete: 'off', spellcheck: 'false', placeholder: 'https://example.org/webhook' });
  const eventChecks = WEBHOOK_EVENTS.map(([eventName, label]) => ({ eventName, ...check(`webhook-event-${eventName}`, label, eventName === 'event.created') }));
  const allowLocal = check('webhook-allow-local', L('Yerel ağ adreslerine izin ver (allow_local)', 'Allow local network addresses (allow_local)'), false, L('Varsayılan olarak kapalıdır. Yalnız güvendiğin yerel servisler için aç.', 'Off by default. Only enable for local services you trust.'));
  const enabled = check('webhook-enabled', L('Oluşturulunca etkinleştir', 'Enable on creation'), false);
  const create = el('button', { type: 'submit', class: 'primary' }, L('Webhook oluştur', 'Create webhook'));
  const refresh = button(L('Listeyi yenile', 'Refresh list'), () => run(() => load(true)));
  const controls = el('fieldset');

  async function run(action, propagate = false) {
    if (!alive() || busy) return;
    busy = true;
    controls.disabled = create.disabled = refresh.disabled = true;
    error.hidden = true;
    status.textContent = L('İşlem sürüyor…', 'Working…');
    try { await action(); }
    catch (failure) {
      if (alive() && failure?.name !== 'AbortError') {
        showError(error, new Error(webhookErrorText(failure)));
        if (propagate) throw failure;
      }
    } finally {
      busy = false;
      if (alive()) {
        controls.disabled = create.disabled = refresh.disabled = false;
        status.textContent = '';
      }
    }
  }

  const form = el('form', { onSubmit: event => {
    event.preventDefault();
    if (!alive() || busy) return;
    const trimmedName = name.value.trim();
    const trimmedUrl = url.value.trim();
    const chosenEvents = eventChecks.filter(item => item.input.checked).map(item => item.eventName);
    if (!trimmedName) { name.setCustomValidity(L('Webhook için bir ad yaz.', 'Give the webhook a name.')); name.reportValidity(); return; }
    if (!trimmedUrl) { url.setCustomValidity(L('Webhook adresini yaz.', 'Enter the webhook URL.')); url.reportValidity(); return; }
    if (!chosenEvents.length) {
      eventChecks[0].input.setCustomValidity(L('En az bir olay türü seç.', 'Choose at least one event type.'));
      eventChecks[0].input.reportValidity();
      return;
    }
    return run(async () => {
      wipe();
      const result = await ctx.api('/v1/webhooks', {
        method: 'POST',
        body: {
          name: trimmedName,
          url: trimmedUrl,
          events: chosenEvents,
          allow_local: allowLocal.input.checked,
          enabled: enabled.input.checked,
        },
      });
      if (typeof result?.secret !== 'string' || !result.secret) {
        throw new Error(L('Webhook yanıtı okunamadı. Listeyi kontrol edip yeniden dene.', 'The webhook response couldn’t be read. Check the list and try again.'));
      }
      if (!alive()) { result.secret = null; return; }
      plaintext.value = result.secret;
      result.secret = null;
      secretBox.hidden = false;
      name.value = '';
      url.value = '';
      secretBox.scrollIntoView?.({ block: 'nearest', behavior: 'instant' });
      plaintext.focus?.();
      ctx.notify?.(L('Webhook oluşturuldu. İmza sırrını şimdi kopyala.', 'Webhook created. Copy the signing secret now.'));
      await load(true);
    });
  } }, controls, error, status, actions(create, refresh));

  controls.append(
    field('webhook-name', L('Webhook adı', 'Webhook name'), name, L('Hedef servisi hatırlatan kısa bir ad yaz.', 'Enter a short name identifying the destination.')),
    field('webhook-url', L('Hedef URL', 'Target URL'), url, L('HTTPS önerilir; yerel adresler için aşağıdaki seçeneği işaretle.', 'HTTPS is recommended; check the option below for local addresses.')),
    el('fieldset', {}, el('legend', {}, L('Olay türleri', 'Event types')), el('div', { class: 'scope-options' }, eventChecks.map(item => item.node))),
    allowLocal.node,
    enabled.node);

  name.addEventListener('input', () => name.setCustomValidity(''));
  url.addEventListener('input', () => url.setCustomValidity(''));
  for (const item of eventChecks) item.input.addEventListener('change', () => eventChecks[0].input.setCustomValidity(''));

  await load(false);

  const node = card(L('Webhook’lar', 'Webhooks'),
    el('p', {}, L('Seçilen olaylarda imzalı HTTP bildirimi gönder. İmza sırrı yalnız oluşturulduğu anda bir kez gösterilir.', 'Send signed HTTP notifications for selected events. The signing secret is shown only once at creation.')),
    secretBox, list, el('h3', {}, L('Yeni webhook', 'New webhook')), form);

  return {
    node,
    wipe,
    dispose() {
      disposed = true;
      wipeScope.dispose();
      closeDialog();
    },
  };
}
