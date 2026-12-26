import { L } from '../i18n.js';
import { fieldReasonText } from './reasons.js';
import { button, confirmAction } from './ui.js';

const CANONICAL_ERRORS = {
  400: () => L('Ayarlar geçersiz. Girdiğin değerleri kontrol et.', 'Invalid settings. Check the values you entered.'),
  401: () => L('Oturum sona erdi. Yeniden giriş yap.', 'Your session has ended. Sign in again.'),
  403: () => L('İşlem doğrulanamadı. Sayfayı yenileyip yeniden dene.', 'The action couldn’t be verified. Refresh the page and try again.'),
  429: () => L('Çok fazla deneme. Biraz bekleyip yeniden dene.', 'Too many attempts. Wait a moment and try again.'),
  503: () => L('kapi kilitli. Yeniden giriş yap.', 'kapi is locked. Sign in again.'),
};

export function sourceRequestError(error, overrides = {}) {
  const status = error?.status;
  if (status === 400 && overrides.useFieldReason !== false) {
    const fieldMsg = fieldReasonText(error.reason);
    if (fieldMsg) return fieldMsg;
  }
  if (Object.hasOwn(overrides, status)) return overrides[status];
  if (Object.hasOwn(CANONICAL_ERRORS, status)) return CANONICAL_ERRORS[status]();
  return overrides.fallback ?? L('İşlem tamamlanamadı. Yeniden dene.', 'The action couldn’t be completed. Try again.');
}

export function createSourceClient(ctx, { onError, wipe } = {}) {
  let disposed = false;
  let closeDialog = () => {};
  const pendingBodies = new Set();
  const alive = () => !disposed && !ctx.signal?.aborted;
  const aborted = () => new DOMException(L('İstek iptal edildi', 'Request cancelled'), 'AbortError');
  const setDialog = close => {
    closeDialog();
    closeDialog = typeof close === 'function' ? close : () => {};
  };
  async function request(path, options = {}) {
    if (!alive()) throw aborted();
    const body = options.body;
    if (body && wipe) pendingBodies.add(body);
    try {
      const result = await ctx.api(path, options);
      if (!alive()) throw aborted();
      return result;
    } catch (failure) {
      if (!alive() || failure?.name === 'AbortError') throw aborted();
      throw onError ? onError(failure) : failure;
    } finally {
      if (body && wipe) {
        wipe(body);
        pendingBodies.delete(body);
      }
    }
  }
  const dispose = () => {
    if (disposed) return;
    disposed = true;
    if (wipe) {
      wipe();
      for (const body of pendingBodies) wipe(body);
      pendingBodies.clear();
    }
    closeDialog();
    closeDialog = () => {};
    ctx.signal?.removeEventListener('abort', dispose);
  };
  ctx.signal?.addEventListener('abort', dispose, { once: true });
  if (ctx.signal?.aborted) dispose();
  return {
    alive,
    request,
    setDialog,
    closeDialog: () => setDialog(() => {}),
    notify: (...args) => ctx.notify(...args),
    refreshOverview: () => ctx.refreshOverview(),
    dispose,
  };
}

export function deleteSourceDataButton(client, { name, buttonLabel, title, description, beforeDelete }) {
  return button(buttonLabel, () => {
    if (!client.alive()) return;
    beforeDelete?.();
    client.setDialog(confirmAction({
      title,
      description,
      label: L('Veriyi sil', 'Delete data'),
      notify: client.notify,
      action: async () => {
        const result = await client.request(`/v1/sources/${name}/data`, { method: 'DELETE' });
        client.notify(L(
          `${Number.isFinite(result?.deleted) ? result.deleted : 'İlgili'} kayıt silindi.`,
          `${Number.isFinite(result?.deleted) ? result.deleted : 'The related'} records deleted.`
        ));
        client.refreshOverview();
      },
    }));
  }, 'danger-outline');
}
