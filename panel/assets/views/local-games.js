import { L } from '../i18n.js';
import { stateLabel } from '../format.js';
import { el, card, button, actions, check, field, errorBox, submit, confirmAction, more } from './ui.js';
import { reasonText, knownReason, fieldReasonText } from './reasons.js';

const SPECS = {
  heroic: {
    id: 'heroic',
    title: 'Heroic',
    pathKey: 'config_dir',
    pathLabel: L('Heroic yapılandırma dizini', 'Heroic config directory'),
    placeholder: '/home/user/.config/heroic',
    intro: L(
      'Yerel Heroic Games Launcher dosyalarından (store/timestamp.json ve Epic, GOG, Amazon, Sideload meta verileri) oyun adlarını ve toplam oynama sürelerini salt okunur alır. Heroic’e yazmaz.',
      'Reads game titles and cumulative play time read-only from local Heroic Games Launcher files (store/timestamp.json and Epic, GOG, Amazon, Sideload metadata). Never writes to Heroic.'
    ),
    localHint: L(
      'Yalnız bu masaüstü bilgisayarındaki yerel dosyaları okur; uzak sunucu rolünde çalışmaz. İlk taramadaki toplam süreler geçmiş oturum sayılmaz; sonraki artışlar tahminî süre farkı olarak eklenir.',
      'Reads local files on this desktop computer only; it doesn’t run in the server role. Totals from the first scan aren’t turned into past sessions; later increases are added as estimated play-time deltas.'
    ),
    pathHint: L(
      'İsteğe bağlı mutlak dizin yolu. Boş bırakırsan ~/.config/heroic, $XDG_CONFIG_HOME/heroic ve Flatpak konumu otomatik aranır.',
      'Optional absolute directory path. Leave it empty to auto-detect ~/.config/heroic, $XDG_CONFIG_HOME/heroic and the Flatpak location.'
    ),
    enabledLabel: L('Heroic’ten veri al', 'Collect data from Heroic'),
    enabledHint: L('Kapatmak yalnız kapi’nin yerel dosyaları okumasını durdurur.', 'Turning it off only stops kapi from reading the local files.'),
    readError: L('Heroic ayarları okunamadı.', 'Heroic settings couldn’t be read.'),
    actionError: L('Heroic işlemi tamamlanamadı. Ayarları kontrol edip yeniden dene.', 'The Heroic action couldn’t be completed. Check the settings and try again.'),
    deleteButton: L('kapi’deki Heroic verisini sil', 'Delete Heroic data in kapi'),
    deleteTitle: L('Heroic verisi silinsin mi?', 'Delete Heroic data?'),
    deleteDescription: L(
      'Yalnız kapi’deki Heroic oynama süreleri ve toplama ilerlemesi silinir. Heroic’in kendi dosyaları ve kayıtlı dizin yolu korunur. Kaynak açıksa mevcut toplamlar yeniden başlangıç değeri olur.',
      'Only Heroic play time and collection progress in kapi are deleted. Heroic’s own files and the saved directory path are kept. If the source is on, current totals become the baseline again.'
    ),
  },
  lutris: {
    id: 'lutris',
    title: 'Lutris',
    pathKey: 'db_path',
    pathLabel: L('Lutris veritabanı yolu (pga.db)', 'Lutris database path (pga.db)'),
    placeholder: '/home/user/.local/share/lutris/pga.db',
    intro: L(
      'Lutris’in pga.db veritabanını salt okunur açarak oyun sürelerini alır. Çift sayımı önlemek için Steam runner kayıtları hariç tutulur; Lutris’e yazmaz ve veritabanını kilitlemez.',
      'Opens Lutris’s pga.db database read-only to read game play time. Steam runner entries are excluded to prevent double-counting; it never writes to or locks Lutris.'
    ),
    localHint: L(
      'Yalnız bu masaüstü bilgisayarındaki yerel dosyayı okur; uzak sunucu rolünde çalışmaz. İlk taramadaki toplam süreler geçmiş oturum sayılmaz; sonraki artışlar tahminî süre farkı olarak eklenir.',
      'Reads the local file on this desktop computer only; it doesn’t run in the server role. Totals from the first scan aren’t turned into past sessions; later increases are added as estimated play-time deltas.'
    ),
    pathHint: L(
      'İsteğe bağlı mutlak dosya yolu. Boş bırakırsan ~/.local/share/lutris/pga.db, $XDG_DATA_HOME/lutris/pga.db ve Flatpak konumu otomatik aranır.',
      'Optional absolute file path. Leave it empty to auto-detect ~/.local/share/lutris/pga.db, $XDG_DATA_HOME/lutris/pga.db and the Flatpak location.'
    ),
    enabledLabel: L('Lutris’ten veri al', 'Collect data from Lutris'),
    enabledHint: L('Kapatmak yalnız kapi’nin yerel veritabanını okumasını durdurur.', 'Turning it off only stops kapi from reading the local database.'),
    readError: L('Lutris ayarları okunamadı.', 'Lutris settings couldn’t be read.'),
    actionError: L('Lutris işlemi tamamlanamadı. Ayarları kontrol edip yeniden dene.', 'The Lutris action couldn’t be completed. Check the settings and try again.'),
    deleteButton: L('kapi’deki Lutris verisini sil', 'Delete Lutris data in kapi'),
    deleteTitle: L('Lutris verisi silinsin mi?', 'Delete Lutris data?'),
    deleteDescription: L(
      'Yalnız kapi’deki Lutris oynama süreleri ve toplama ilerlemesi silinir. Lutris veritabanı ve kayıtlı yol korunur. Kaynak açıksa mevcut toplamlar yeniden başlangıç değeri olur.',
      'Only Lutris play time and collection progress in kapi are deleted. The Lutris database and the saved path are kept. If the source is on, current totals become the baseline again.'
    ),
  },
};

function requestFailureText(error, spec) {
  if (error?.status === 400) return fieldReasonText(error.reason) ?? spec.actionError;
  if (error?.status === 401) return L('Oturum sona erdi. Yeniden giriş yap.', 'Your session has ended. Sign in again.');
  if (error?.status === 403) return L('İşlem doğrulanamadı. Sayfayı yenileyip yeniden dene.', 'The action couldn’t be verified. Refresh the page and try again.');
  if (error?.status === 409) return L('Bu kaynak bu rolde kullanılamaz.', 'This source can’t be used in this role.');
  if (error?.status === 429) return L('Çok fazla deneme. Biraz bekleyip yeniden dene.', 'Too many attempts. Wait a moment and try again.');
  if (error?.status === 503) return L('kapi kilitli. Yeniden giriş yap.', 'kapi is locked. Sign in again.');
  return spec.actionError;
}

async function localGameCard(ctx, name) {
  const spec = SPECS[name];
  let response;
  try { response = await ctx.api(`/v1/sources/${name}`); }
  catch { throw new Error(spec.readError); }
  if (!response?.settings || typeof response.settings !== 'object' || Array.isArray(response.settings)) {
    throw new Error(spec.readError);
  }
  let disposed = false;
  let closeDialog = () => {};
  const alive = () => !disposed && !ctx.signal?.aborted;
  const settings = { ...response.settings };
  const enabled = check(`${spec.id}-enabled`, spec.enabledLabel, Boolean(settings.enabled), spec.enabledHint);
  const pathInput = el('input', {
    type: 'text',
    value: typeof settings[spec.pathKey] === 'string' ? settings[spec.pathKey] : '',
    maxlength: 4096,
    autocomplete: 'off',
    spellcheck: 'false',
    placeholder: spec.placeholder,
  });
  const poll = el('input', {
    type: 'number',
    min: 30,
    max: 86400,
    step: 1,
    required: true,
    inputmode: 'numeric',
    value: settings.poll_seconds ?? 300,
  });
  const badge = el('span', { class: 'badge' });
  const reason = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const saved = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const error = errorBox();
  const testResult = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  function update(current) {
    const fresh = current?.settings;
    if (!fresh || typeof fresh !== 'object' || Array.isArray(fresh)) throw new Error(spec.readError);
    Object.assign(settings, fresh);
    enabled.input.checked = Boolean(settings.enabled);
    pathInput.value = typeof settings[spec.pathKey] === 'string' ? settings[spec.pathKey] : '';
    poll.value = settings.poll_seconds ?? 300;
    badge.textContent = stateLabel(current.status?.state);
    reason.textContent = current.status?.reason ? reasonText(current.status.reason) : '';
  }
  update(response);
  async function request(path, options = {}) {
    if (!alive()) throw new DOMException(L('İptal edildi', 'Cancelled'), 'AbortError');
    try {
      const result = await ctx.api(path, options);
      if (!alive()) throw new DOMException(L('İptal edildi', 'Cancelled'), 'AbortError');
      return result;
    } catch (failure) {
      if (!alive() || failure?.name === 'AbortError') throw new DOMException(L('İptal edildi', 'Cancelled'), 'AbortError');
      throw new Error(requestFailureText(failure, spec));
    }
  }
  const pathCandidate = () => ({ [spec.pathKey]: pathInput.value.trim() || null });
  const save = el('button', { type: 'submit', class: 'primary' }, L('Ayarları kaydet', 'Save settings'));
  const test = button(L('Bağlantıyı dene', 'Test connection'), () => submit(test, testResult, async () => {
    testResult.hidden = false;
    testResult.textContent = L('Kontrol ediliyor…', 'Checking…');
    const result = await request(`/v1/sources/${name}/test`, { method: 'POST', body: pathCandidate() });
    if (result?.ok === true) {
      const count = Number.isSafeInteger(result.game_count) && result.game_count >= 0 ? result.game_count : null;
      testResult.textContent = count !== null
        ? L(`${spec.title} okunabiliyor · ${count} oyun bulundu. Ayarlar kaydedilmedi.`, `${spec.title} is readable · ${count} games found. Settings weren’t saved.`)
        : L(`${spec.title} okunabiliyor. Ayarlar kaydedilmedi.`, `${spec.title} is readable. Settings weren’t saved.`);
      return;
    }
    testResult.textContent = knownReason(result?.reason) ?? L(`${spec.title} kontrol edilemedi. Yolu ve dosya izinlerini kontrol et.`, `Couldn’t check ${spec.title}. Check the path and file permissions.`);
  }));
  const form = el('form', { class: 'settings-form', onSubmit: event => {
    event.preventDefault();
    submit(save, error, async () => {
      saved.textContent = '';
      const body = { ...settings, enabled: enabled.input.checked, poll_seconds: Number(poll.value), ...pathCandidate() };
      const current = await request(`/v1/sources/${name}`, { method: 'PUT', body });
      update(current);
      saved.textContent = L('Ayarlar kaydedildi.', 'Settings saved.');
      ctx.refreshOverview();
    });
  } }, enabled.node,
  field(`${spec.id}-path`, spec.pathLabel, pathInput, spec.pathHint),
  more(L('Gelişmiş', 'Advanced'),
    field(`${spec.id}-poll`, L('Yoklama aralığı (saniye)', 'Polling interval (seconds)'), poll, L('30–86400 saniye. Varsayılan: 300 saniye.', '30–86400 seconds. Default: 300 seconds.'))),
  error, actions(save, test), testResult, saved);
  const remove = button(spec.deleteButton, () => {
    if (!alive()) return;
    closeDialog();
    closeDialog = confirmAction({
      title: spec.deleteTitle,
      description: spec.deleteDescription,
      label: L('Veriyi sil', 'Delete data'),
      notify: ctx.notify,
      action: async () => {
        const result = await request(`/v1/sources/${name}/data`, { method: 'DELETE' });
        ctx.notify(L(`${Number.isFinite(result?.deleted) ? result.deleted : 'İlgili'} kayıt silindi.`, `${Number.isFinite(result?.deleted) ? result.deleted : 'The related'} records deleted.`));
        ctx.refreshOverview();
      },
    });
  }, 'danger-outline');
  const dispose = () => {
    if (disposed) return;
    disposed = true;
    closeDialog();
    ctx.signal?.removeEventListener('abort', dispose);
  };
  ctx.signal?.addEventListener('abort', dispose, { once: true });
  if (ctx.signal?.aborted) dispose();
  return {
    node: card(spec.title, el('div', { class: 'section-meta' }, el('span', { class: 'eyebrow' }, L('Oyun · yerel', 'Game · local')), badge), el('p', {}, spec.intro), el('p', { class: 'hint' }, spec.localHint), reason, form, actions(remove)),
    dispose,
  };
}

export const heroicCard = ctx => localGameCard(ctx, 'heroic');
export const lutrisCard = ctx => localGameCard(ctx, 'lutris');
