import { L } from '../i18n.js';
import { viewList } from './view-policy.js';
import { date } from '../format.js';
import { copyText } from './sync-text.js';
import { webhooksCard } from './webhooks.js';
import { el, text, heading, card, button, actions, field, check, empty, errorBox, showError, confirmAction, more } from './ui.js';

const scopeNames = {
  read: L('read · Okuma', 'read · Read'),
  control: L('Kontrol', 'Control'),
  admin: L('admin · Yönetim', 'admin · Manage'),
  'scrobble.write': L('scrobble.write · Scrobble gönderme', 'scrobble.write · Send scrobbles'),
  'game_scrobble.write': L('game_scrobble.write · Oyun scrobble gönderme', 'game_scrobble.write · Send game scrobbles'),
  ingest: L('ingest:<name> · Özel kaynak gönderimi', 'ingest:<name> · Custom source ingest'),
};
const isolatedScopes = new Set(['scrobble.write', 'game_scrobble.write', 'ingest']);
const INGEST_NAME_PATTERN = /^[a-z][a-z0-9_-]{1,31}$/;
const RESERVED_INGEST_NAMES = new Set([
  'activitywatch', 'lastfm', 'listenbrainz', 'maloja', 'koito', 'trakt',
  'steam', 'retroachievements', 'heroic', 'lutris', 'game_scrobble',
  'scrobble', 'hardcover', 'superproductivity', 'jellyfin',
]);

function ingestNameError(raw) {
  const value = raw.trim();
  if (!value) return L('ingest kapsamı için bir kaynak adı yaz.', 'Enter a source name for the ingest scope.');
  if (!INGEST_NAME_PATTERN.test(value)) {
    return L(
      'Kaynak adı küçük harfle başlamalı ve yalnız a–z, 0–9, _ veya - içermeli (2–32 karakter).',
      'Source name must start with a lowercase letter and use only a–z, 0–9, _ or - (2–32 characters).'
    );
  }
  if (RESERVED_INGEST_NAMES.has(value)) {
    return L(
      `“${value}” yerleşik bir kaynak adıdır ve kullanılamaz.`,
      `“${value}” is a reserved built-in source name and can’t be used.`
    );
  }
  return '';
}

export async function tokensView(ctx) {
  let disposed = false;
  let views = [];
  let policiesReady = false, busy = false;
  const alive = () => !disposed && !ctx.signal?.aborted;
  const list = el('ul', { class: 'token-list' });
  const error = errorBox();
  const status = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  let closeDialog = () => {};
  const plaintext = el('textarea', { id: 'created-token', readOnly: true, rows: 3, spellcheck: 'false', autocomplete: 'off', 'aria-describedby': 'token-warning' });
  const copyStatus = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const wipe = () => { plaintext.value = ''; secretBox.hidden = true; copyStatus.textContent = ''; };
  const copy = button(L('Token’ı kopyala', 'Copy token'), async () => {
    if (!alive()) return;
    const value = plaintext.value;
    const isCurrent = () => alive() && !secretBox.hidden && plaintext.value === value;
    const copied = await copyText(value, () => {
      plaintext.focus();
      plaintext.select();
    }, isCurrent);
    if (!isCurrent()) return;
    copyStatus.textContent = copied ? L('Panoya kopyalandı. Güvenli bir yerde sakla.', 'Copied to the clipboard. Keep it somewhere safe.')
      : L('Otomatik kopyalama kullanılamıyor. Seçili token’ı elle kopyala.', 'Automatic copy isn’t available. Copy the selected token by hand.');
  });
  const secretBox = el('section', { class: 'token-secret', hidden: true, 'aria-labelledby': 'token-secret-title' }, el('h2', { id: 'token-secret-title' }, L('Token’ın hazır', 'Your token is ready')), el('p', { id: 'token-warning' }, L('Bu değer yalnız bir kez gösterilir. Şimdi güvenli bir yere kopyala. Bu ekranı kapattığında tekrar göremezsin.', 'This value is shown only once. Copy it somewhere safe now. You can’t see it again after closing this screen.')), el('label', { for: 'created-token' }, L('Yeni token', 'New token')), plaintext, actions(copy, button(L('Token’ı gizle', 'Hide token'), wipe)), copyStatus);
  const reload = async () => {
    policiesReady = false;
    create.disabled = true;
    viewSelect.disabled = true;
    const [response, policies] = await Promise.all([ctx.api('/v1/tokens'), ctx.api('/v1/views')]);
    const loaded = viewList(policies);
    if (!alive()) return;
    views = loaded;
    const previous = viewSelect.value;
    viewSelect.replaceChildren(el('option', { value: '' }, L('Görünüm seç', 'Choose a view')), ...views.map(view => el('option', { value: view.id, disabled: !view.enabled }, `${text(view.name)}${view.enabled ? '' : L(' · Kapalı', ' · Off')}`)));
    viewSelect.value = views.some(view => view.id === previous && view.enabled) ? previous : '';
    policiesReady = true;
    viewSelect.disabled = false;

    const tokens = Array.isArray(response) ? response : [];
    // Etkin token'lar önce; iptal edilenler altta, soluk ve butonsuz durur.
    const rows = tokens.filter(token => token && token.id != null).map((token, index) => ({ token, index }))
      .sort((a, b) => Boolean(a.token.revoked_at) - Boolean(b.token.revoked_at) || a.index - b.index).map(item => item.token);
    list.replaceChildren(...rows.map(token => {
      const revoked = Boolean(token.revoked_at);
      const revoke = revoked ? null : button(L('Token’ı iptal et', 'Revoke token'), () => {
        if (!alive() || busy) return;
        closeDialog = confirmAction({ title: L('Token iptal edilsin mi?', 'Revoke this token?'), description: L(`“${text(token.name)}” token’ını kullanan uygulamalar erişimini kaybeder. Bu işlem geri alınamaz.`, `Apps using the “${text(token.name)}” token lose access. This can’t be undone.`), label: L('Token’ı iptal et', 'Revoke token'), notify: ctx.notify, action: () => run(async () => {
          await ctx.api(`/v1/tokens/${encodeURIComponent(token.id)}`, { method: 'DELETE' });
          if (!alive()) return;
          wipe();
          await reload();
          if (!alive()) return;
          ctx.notify(L('Token iptal edildi.', 'Token revoked.'));
        }, true) });
      }, 'danger-outline');
      const side = revoked
        ? el('p', { class: 'token-revoked' }, el('strong', {}, L('İptal edildi', 'Revoked')), el('span', {}, date(token.revoked_at)))
        : revoke;
      return el('li', { class: revoked ? 'token-row is-revoked' : 'token-row' }, el('div', { class: 'token-main' }, el('h3', {}, text(token.name)), el('div', { class: 'badges' }, (Array.isArray(token.scopes) ? token.scopes : []).map(scope => el('span', { class: 'badge' }, text(scope))), revoked ? el('span', { class: 'badge bad' }, L('İptal edildi', 'Revoked')) : el('span', { class: 'badge good' }, L('Etkin', 'Active'))), el('dl', { class: 'token-dates' }, el('div', {}, el('dt', {}, L('Oluşturulma', 'Created')), el('dd', {}, date(token.created_at))), el('div', {}, el('dt', {}, L('Son kullanım', 'Last used')), el('dd', {}, date(token.last_used_at))), el('div', {}, el('dt', {}, L('Görünüm', 'View')), el('dd', {}, text(views.find(view => view.id === token.view)?.name, L(`Bilinmeyen görünüm (${text(token.view)})`, `Unknown view (${text(token.view)})`)))), revoked ? el('div', {}, el('dt', {}, L('İptal', 'Revoked')), el('dd', {}, date(token.revoked_at))) : null)), side);
    }));
    if (!list.children.length) list.append(el('li', {}, empty(L('Henüz erişim token’ı yok.', 'No access tokens yet.'))));
  };
  const name = el('input', { type: 'text', required: true, maxlength: 100, autocomplete: 'off', name: 'name' });
  const scopes = Object.keys(scopeNames).map(scope => ({ scope, ...check(`scope-${scope}`, scopeNames[scope], scope === 'read') }));
  const ingestScope = scopes.find(item => item.scope === 'ingest');
  const ingestNameInput = el('input', { type: 'text', maxlength: 32, autocomplete: 'off', spellcheck: 'false', name: 'ingest_name', placeholder: 'koreader' });
  const ingestNameField = field(
    'scope-ingest-name',
    L('Özel kaynak adı', 'Custom source name'),
    ingestNameInput,
    L('Küçük harfle başlayan 2–32 karakter (a–z, 0–9, _ veya -; ör. koreader, my-script). Yerleşik kaynak adları kullanılamaz.', '2–32 characters starting with a lowercase letter (a–z, 0–9, _ or -; e.g. koreader, my-script). Built-in source names are reserved.')
  );
  ingestNameField.hidden = true;
  const syncIngestField = () => {
    const active = Boolean(ingestScope?.input.checked);
    ingestNameField.hidden = !active;
    ingestNameInput.required = active;
    if (!active) ingestNameInput.setCustomValidity('');
  };
  const viewSelect = el('select', { required: true, name: 'view' });
  const create = el('button', { type: 'submit', class: 'primary', disabled: true }, L('Token oluştur', 'Create token'));
  const refresh = button(L('Listeyi yenile', 'Refresh list'), () => run(reload));
  const controls = el('fieldset');
  async function run(action, propagate = false) {
    if (!alive() || busy) return;
    busy = true;
    controls.disabled = create.disabled = refresh.disabled = true;
    error.hidden = true;
    status.textContent = L('İşlem sürüyor…', 'Working…');
    try { await action(); }
    catch (failure) {
      if (alive() && failure.name !== 'AbortError') {
        showError(error, failure);
        if (propagate) throw failure;
      }
    } finally {
      busy = false;
      if (alive()) {
        controls.disabled = refresh.disabled = false;
        create.disabled = viewSelect.disabled = !policiesReady;
        status.textContent = '';
      }
    }
  }
  const form = el('form', { onSubmit: event => {
    event.preventDefault();
    if (!alive() || busy) return;
    if (!policiesReady || !views.some(view => view.id === viewSelect.value && view.enabled)) { error.textContent = L('Etkin bir görünüm seç. Görünüm listesi yüklenmeden token oluşturulamaz.', 'Choose an active view. A token can’t be created before the view list loads.'); error.hidden = false; return; }
    const chosenRaw = scopes.filter(item => item.input.checked).map(item => item.scope);
    if (!chosenRaw.length) { scopes[0].input.setCustomValidity(L('En az bir izin seç.', 'Choose at least one permission.')); scopes[0].input.reportValidity(); return; }
    if (chosenRaw.length > 1 && chosenRaw.some(scope => isolatedScopes.has(scope))) { scopes[0].input.setCustomValidity(L('scrobble.write, game_scrobble.write ve ingest:<name> yalnız tek başına seçilebilir.', 'scrobble.write, game_scrobble.write and ingest:<name> can only be chosen on their own.')); scopes[0].input.reportValidity(); return; }
    let chosen = chosenRaw;
    if (chosenRaw[0] === 'ingest') {
      const bad = ingestNameError(ingestNameInput.value);
      if (bad) { ingestNameInput.setCustomValidity(bad); ingestNameInput.reportValidity(); return; }
      chosen = [`ingest:${ingestNameInput.value.trim()}`];
    }
    if (!name.value.trim()) { name.setCustomValidity(L('Token için bir ad yaz.', 'Give the token a name.')); name.reportValidity(); return; }
    return run(async () => {
      wipe();
      const result = await ctx.api('/v1/tokens', { method: 'POST', body: { name: name.value.trim(), scopes: chosen, view: viewSelect.value } });
      if (typeof result?.token !== 'string' || !result.token) throw new Error(L('Token yanıtı okunamadı. Listeyi kontrol edip yeniden dene.', 'The token response couldn’t be read. Check the list and try again.'));
      if (!alive()) { result.token = null; return; }
      plaintext.value = result.token;
      result.token = null;
      secretBox.hidden = false;
      name.value = '';
      if (chosenRaw[0] === 'ingest') ingestNameInput.value = '';
      secretBox.scrollIntoView({ block: 'nearest', behavior: 'instant' });
      plaintext.focus();
      ctx.notify(L('Token oluşturuldu. Düz değerini şimdi kopyala.', 'Token created. Copy its plain value now.'));
      // A list error must not hide a successfully created one-time secret.
      await reload();
    });
  } }, controls, error, status, actions(create, refresh));
  controls.append(field('token-name', L('Token adı', 'Token name'), name, L('Hangi uygulama için olduğunu hatırlatan bir ad seç.', 'Pick a name that reminds you which app it’s for.')), el('fieldset', {}, el('legend', {}, L('İzin kapsamı', 'Permission scope')), el('div', { class: 'scope-options' }, scopes.map(item => item.node)), ingestNameField, more(L('İzinler ne yapar?', 'What do the permissions do?'), L('read: veri okur. control: durum, duraklat, devam et ve kilitle. admin: her şeyi yönetir ve okur; scrobble göndermez. scrobble.write: yalnız ListenBrainz uyumlu scrobble alma ucuna (multi-scrobbler, Navidrome…) dinleme yazar; başka hiçbir şeye erişemez, tek başına seç. game_scrobble.write: yalnız oyun scrobble alma ucuna (/v1/games/scrobble, kapi game-wrap…) oyun oturumu yazar; başka hiçbir şeye erişemez, tek başına seç. ingest:<name>: yalnız /v1/ingest/* uçlarına belirtilen özel kaynak adıyla olay yazar; başka hiçbir şeye erişemez, tek başına seç. Yalnız gerekli izinleri seç.', 'read: reads data. control: status, pause, resume and lock. admin: manages and reads everything; doesn’t send scrobbles. scrobble.write: only writes listens to the ListenBrainz-compatible scrobble endpoint (multi-scrobbler, Navidrome…); can’t access anything else, choose it on its own. game_scrobble.write: only writes game sessions to the game scrobble endpoint (/v1/games/scrobble, kapi game-wrap…); can’t access anything else, choose it on its own. ingest:<name>: only writes events to /v1/ingest/* under the given custom source name; can’t access anything else, choose it on its own. Only choose the permissions you need.'))), field('token-view', L('Veri görünümü', 'Data view'), viewSelect, L('Paylaşım için read + özel görünüm seç. admin görünüm politikalarını değiştirebilir ve sahip token oluşturabilir; paylaşım amacıyla read önerilir.', 'For sharing, choose read + a custom view. admin can change view policies and create owner tokens; read is recommended for sharing.')));
  name.addEventListener('input', () => name.setCustomValidity(''));
  ingestNameInput.addEventListener('input', () => ingestNameInput.setCustomValidity(''));
  for (const item of scopes) item.input.addEventListener('change', () => {
    if (item.input.checked) {
      if (isolatedScopes.has(item.scope)) {
        for (const other of scopes) if (other !== item) other.input.checked = false;
      } else {
        for (const other of scopes) if (isolatedScopes.has(other.scope)) other.input.checked = false;
      }
    }
    syncIngestField();
    scopes[0].input.setCustomValidity('');
  });
  await run(reload);
  let webhooks = null;
  try { webhooks = await webhooksCard(ctx, { registerPagehide: false }); }
  catch { webhooks = null; }
  const wipeAll = () => { wipe(); webhooks?.wipe?.(); };
  const node = el('div', { class: 'page panel-grid' }, heading(L('Token’lar', 'Tokens'), L('Uygulamalarına ayrı erişim anahtarları ver ve izinlerini yönet.', 'Give your apps separate access keys and manage their permissions.'), '04'), secretBox, card(L('Erişim token’ları', 'Access tokens'), list), card(L('Yeni erişim token’ı', 'New access token'), el('p', {}, L('Token bir API parolasıdır: izinler ne yapabileceğini, bağlı görünüm hangi veriyi okuyabileceğini belirler.', 'A token is an API password: the permissions decide what it can do, the linked view decides which data it can read.')), form), webhooks?.node ?? null);
  if (alive()) window.addEventListener('pagehide', wipeAll);
  return { node, dispose() { disposed = true; policiesReady = false; wipeAll(); closeDialog(); webhooks?.dispose?.(); window.removeEventListener('pagehide', wipeAll); } };
}
