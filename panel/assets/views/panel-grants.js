import { L } from '../i18n.js';
import { passwordRequiredText } from '../api.js';
import { date } from '../format.js';
import { el, text, card, button, empty, errorBox, showError, confirmAction } from './ui.js';

/** K36: `GET /v1/panel/session` says `grant: true` only for a one-click session. */
export const isGrantSession = session => session?.authenticated === true && session.grant === true;

/** The fixed machine code the server answers a password-only action with in a one-click session. */
export const passwordRequired = error => error?.code === 'PASSWORD_REQUIRED';

export const grantBannerText = () => L(
  'Tek tık girişiyle açıldın. Kaynaklar, token listesi/silme, görünümler, kurallar ve ayarlar çalışır; parola, cihaz/senkron, token oluşturma, veri silme ve dışa aktarma parola ister.',
  'You signed in with one click. Sources, token list/delete, views, rules and settings work; password, devices/sync, token creation, data deletion and export need your password.');

/** Rows of `GET /v1/panel/grants` the card shows (anything malformed is dropped). */
export function grantRows(list) {
  return (Array.isArray(list) ? list : []).filter(item => item && typeof item.id === 'string' && item.id).map(item => ({
    id: item.id,
    device: text(item.device_name, text(item.device_id, '—')),
    created: item.created_at,
    used: item.last_used_at,
    expires: item.expires_at,
  }));
}

/**
 * "Tek tık girişleri": the computers that may open this panel without the password (revocable here,
 * alone). `null` where the route does not exist (not a VDS). A one-click session sees only a note:
 * managing these needs the password session.
 */
export async function grantsCard(ctx) {
  let disposed = false, closeDialog = () => {};
  const alive = () => !disposed && !ctx.signal?.aborted;
  const list = el('ul', { class: 'token-list' });
  const error = errorBox();
  const title = L('Tek tık girişleri', 'One-click sign-ins');
  const intro = el('p', {}, L(
    'Masaüstü uygulamasından parolasız açılan girişler. Her biri kullanılmazsa 90 günde biter; her kullanım süreyi yeniler. Parola, cihaz/senkron ve veri silme yine parola ister. Buradan tek başına iptal edebilirsin.',
    'Sign-ins the desktop app opens without a password. Each one ends after 90 days without use; every use renews it. The password, devices/sync and data deletion still need your password. You can revoke any of them here.'));
  const reload = async () => {
    const rows = grantRows(await ctx.api('/v1/panel/grants'));
    if (!alive()) return;
    list.replaceChildren(...rows.map(row => el('li', { class: 'token-row' },
      el('div', { class: 'token-main' }, el('h3', {}, row.device), el('dl', { class: 'token-dates' },
        el('div', {}, el('dt', {}, L('Oluşturulma', 'Created')), el('dd', {}, date(row.created))),
        el('div', {}, el('dt', {}, L('Son kullanım', 'Last used')), el('dd', {}, date(row.used))),
        el('div', {}, el('dt', {}, L('Süresi biter', 'Expires')), el('dd', {}, date(row.expires))))),
      button(L('Girişi iptal et', 'Revoke sign-in'), () => {
        if (!alive()) return;
        closeDialog = confirmAction({
          title: L('Tek tık girişi iptal edilsin mi?', 'Revoke this one-click sign-in?'),
          description: L(`“${row.device}” artık parolasız açamaz; açık oturumları da biter. Yeniden kurmak parola ister.`, `“${row.device}” can no longer open the panel without a password; its open sessions end too. Setting it up again needs your password.`),
          label: L('İptal et', 'Revoke'), notify: ctx.notify,
          action: async () => {
            await ctx.api(`/v1/panel/grants/${encodeURIComponent(row.id)}`, { method: 'DELETE' });
            if (!alive()) return;
            await reload();
            if (alive()) ctx.notify(L('Tek tık girişi iptal edildi.', 'One-click sign-in revoked.'));
          },
        });
      }, 'danger-outline'))));
    if (!rows.length) list.replaceChildren(el('li', {}, empty(L('Tek tık girişi yok.', 'No one-click sign-ins.'))));
  };
  try { await reload(); }
  catch (failure) {
    if (failure.name === 'AbortError') throw failure;
    // Not a VDS (the route does not exist): no card at all.
    if (failure.status === 404) return null;
    if (passwordRequired(failure)) {
      return { node: card(title, intro, el('p', { class: 'hint' }, passwordRequiredText())), dispose() { disposed = true; } };
    }
    showError(error, failure);
  }
  return { node: card(title, intro, list, error), dispose() { disposed = true; closeDialog(); } };
}
