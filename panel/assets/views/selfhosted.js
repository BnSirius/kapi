import { L } from '../i18n.js';
import { date, stateLabel } from '../format.js';
import { connectionTest } from './connection-test.js';
import { historyField, HISTORY_RULES } from './source-card.js';
import { el, card, button, actions, check, field, errorBox, submit, confirmAction } from './ui.js';

// Maloja (S.1) and Koito (S.2): the user's own scrobble server is the music source. Both cards
// share this form; the differences are the labels, the field ids and how the key is explained.
const SPECS = {
  maloja: {
    id: 'ml', title: 'Maloja', eyebrow: L('Müzik · kendi sunucun', 'Music · your own server'),
    intro: L('Kendi Maloja sunucundaki scrobble geçmişini okur. Sanatçı, parça, albüm ve dinleme zamanı saklanır; dinleme süresi ve kaynak istemci bilgisi saklanmaz. Sunucu “şu an çalıyor” bilgisi vermediği için anlık şarkı gösterilmez.', 'Reads the scrobble history on your own Maloja server. Artist, track, album and listen time are stored; listening duration and client info aren’t. The server doesn’t report “now playing”, so no current track is shown.'),
    hint: L('kapi yalnız okur; Maloja’ya scrobble veya değişiklik göndermez. Okuma çoğu kurulumda anahtar istemez.', 'kapi only reads; it never scrobbles or changes anything on Maloja. Reading needs no key on most setups.'),
    url: L('Örnek: http://192.168.1.20:42010 veya https://maloja.alan.adi. Yönlendirme izlenmez; adres doğrudan Maloja’ya çıkmalı.', 'Example: http://192.168.1.20:42010 or https://maloja.example.org. Redirects aren’t followed; the address must point straight at Maloja.'),
    key: L('İsteğe bağlı. Maloja bu anahtarı adres satırında (key=…) kabul eder; yalnız kendi sunucuna gider. Kayıtlı anahtar geri gösterilmez; boş bırakırsan korunur.', 'Optional. Maloja accepts this key in the URL (key=…); it only goes to your own server. The saved key isn’t shown again; leave it empty to keep it.'),
  },
  koito: {
    id: 'ko', title: 'Koito', eyebrow: L('Müzik · kendi sunucun', 'Music · your own server'),
    intro: L('Kendi Koito sunucundaki dinleme geçmişini ve o an çalan şarkıyı okur. Sanatçı, parça ve dinleme zamanı saklanır (Koito geçmiş listesinde albüm adı vermez). Koito’nun yazarı arayüzünü kararsız olarak tanımlıyor; kapi tanımadığı yanıtta hata verip durur, yanlış veri yazmaz.', 'Reads the listening history and current track on your own Koito server. Artist, track and listen time are stored (Koito doesn’t give album names in its history list). Koito’s author describes its API as unstable; kapi stops with an error on responses it doesn’t recognise and never writes wrong data.'),
    hint: L('kapi yalnız okur; Koito’ya scrobble veya değişiklik göndermez.', 'kapi only reads; it never scrobbles or changes anything on Koito.'),
    url: L('Örnek: http://192.168.1.20:4110 veya https://koito.alan.adi. Yönlendirme izlenmez; adres doğrudan Koito’ya çıkmalı.', 'Example: http://192.168.1.20:4110 or https://koito.example.org. Redirects aren’t followed; the address must point straight at Koito.'),
    key: L('Yalnız sunucunda “login gate” açıksa gerekir (Koito → Ayarlar → API anahtarları). Başlıkta gider, adres satırında değil. Kayıtlı anahtar geri gösterilmez; boş bırakırsan korunur.', 'Only needed if the “login gate” is on for your server (Koito → Settings → API keys). Sent in a header, not in the URL. The saved key isn’t shown again; leave it empty to keep it.'),
  },
};

function reasonsFor(name, label) {
  return {
    __proto__: null,
    [`${name}_settings_required`]: L('Önce sunucu adresini gir.', 'Enter the server address first.'),
    [`${name}_unavailable`]: L(`${label} sunucusuna ulaşılamıyor. Adresi, portu ve ağ bağlantısını kontrol et.`, `Can’t reach the ${label} server. Check the address, port and network connection.`),
    [`${name}_not_found`]: L(`Bu adreste ${label} bulunamadı. Adresi ve varsa yol önekini kontrol et.`, `${label} wasn’t found at this address. Check the address and any path prefix.`),
    [`${name}_auth_required`]: L(`${label} kimlik doğrulaması istiyor. API anahtarını gir.`, `${label} requires authentication. Enter the API key.`),
    [`${name}_invalid_key`]: L('API anahtarı geçersiz.', 'The API key is invalid.'),
    [`${name}_rate_limited`]: L(`${label} istek sınırına ulaşıldı. Otomatik olarak beklenecek.`, `${label} rate limit reached. It will wait automatically.`),
    [`${name}_http_error`]: L(`${label} isteği kabul etmedi. Adres yönlendirme yapıyorsa son adresi gir.`, `${label} didn’t accept the request. If the address redirects, enter the final address.`),
    [`${name}_invalid_response`]: L(`${label} yanıtı tanınmadı; hiçbir şey kaydedilmedi. Sunucu sürümü desteklenmiyor olabilir.`, `The ${label} response wasn’t recognised; nothing was saved. The server version may not be supported.`),
    [`${name}_page_limit`]: L('Geçmiş güvenli biçimde sayfalanamadı. Aktarım tamamlanmadı.', 'History couldn’t be paged safely. The import didn’t finish.'),
    [`${name}_backfill_pending`]: L('Geçmiş aktarımı sürüyor; sonraki turda devam edecek.', 'History import in progress; it continues in the next round.'),
  };
}

const failureText = error => ({ 400: L('Ayarları kontrol et. Adres http:// veya https:// ile başlamalı, kullanıcı adı/parola içermemeli; başka bir müzik kaynağı açıksa önce onu kapat.', 'Check the settings. The address must start with http:// or https:// and must not contain a username/password; if another music source is on, turn it off first.'), 401: L('Oturum sona erdi. Yeniden giriş yap.', 'Your session has ended. Sign in again.'), 403: L('İşlem doğrulanamadı. Sayfayı yenile.', 'The action couldn’t be verified. Refresh the page.'), 429: L('Çok fazla deneme. Biraz bekleyip yeniden dene.', 'Too many attempts. Wait a moment and try again.'), 503: L('kapi kilitli. Yeniden giriş yap.', 'kapi is locked. Sign in again.') })[error?.status] ?? null;

async function selfhostedCard(ctx, name) {
  const spec = SPECS[name];
  const reasons = reasonsFor(name, spec.title);
  const response = await ctx.api(`/v1/sources/${name}`);
  let settings = response.settings;
  const enabled = check(`${spec.id}-enabled`, L(`${spec.title}’dan veri al`, `Collect data from ${spec.title}`), settings.enabled, L('Başka bir müzik kaynağı açıksa açarken geçiş yapılır; aynı anda yalnız biri etkin olabilir.', 'If another music source is on, turning this on switches over; only one can be active at a time.'));
  const url = el('input', { type: 'url', value: settings.base_url ?? '', maxlength: 256, autocomplete: 'off', spellcheck: 'false', placeholder: 'http://192.168.1.20:4110' });
  const key = el('input', { type: 'password', autocomplete: 'new-password', maxlength: 512, spellcheck: 'false', placeholder: settings.api_key_set ? L('kayıtlı', 'saved') : L('API anahtarı (isteğe bağlı)', 'API key (optional)') });
  const clear = check(`${spec.id}-clear-key`, L('Kayıtlı API anahtarını sil', 'Delete the saved API key'), false);
  const poll = el('input', { type: 'number', min: 15, max: 300, step: 1, required: true, value: settings.poll_seconds });
  const backfill = historyField(`${spec.id}-backfill`, HISTORY_RULES.music, { settings, handover: response.status?.handover });
  const badge = el('span', { class: 'badge' }, stateLabel(response.status.state));
  const reason = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const updateStatus = status => {
    badge.textContent = stateLabel(status.state);
    reason.textContent = status.reason ? (reasons[status.reason] ?? L('Kaynak durumu kontrol edilemedi.', 'Couldn’t check the source status.')) : '';
  };
  updateStatus(response.status);
  const error = errorBox();
  const saved = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const save = el('button', { type: 'submit', class: 'primary' }, L('Ayarları kaydet', 'Save settings'));
  const test = connectionTest(ctx, name, () => {
    const body = {};
    if (url.value.trim()) body.base_url = url.value.trim();
    if (key.value) body.api_key = key.value;
    return body;
  }, result => result.ok && result.has_history
    ? L(`Çalışıyor · son dinleme: ${date(result.latest_at)}`, `Working · last listen: ${date(result.latest_at)}`)
    : result.ok ? L(`${spec.title} bağlantısı çalışıyor; henüz dinleme kaydı yok.`, `The ${spec.title} connection works; no listens yet.`) : (reasons[result.reason] ?? L('Bağlantı kontrol edilemedi.', 'Couldn’t check the connection.')));
  const form = el('form', { class: 'settings-form', onSubmit: event => {
    event.preventDefault();
    return submit(save, error, async () => {
      const body = { enabled: enabled.input.checked, base_url: url.value.trim(), poll_seconds: Number(poll.value), ...backfill.body() };
      if (key.value) body.api_key = key.value;
      else if (clear.input.checked) body.api_key = '';
      let current;
      try {
        current = await ctx.api(`/v1/sources/${name}`, { method: 'PUT', body });
      } catch (failure) {
        const message = failureText(failure);
        if (message) throw new Error(message);
        throw failure;
      } finally {
        key.value = '';
        delete body.api_key;
      }
      settings = current.settings;
      enabled.input.checked = settings.enabled;
      url.value = settings.base_url ?? '';
      poll.value = settings.poll_seconds;
      backfill.update({ settings, handover: current.status?.handover });
      clear.input.checked = false;
      key.placeholder = settings.api_key_set ? L('kayıtlı', 'saved') : L('API anahtarı (isteğe bağlı)', 'API key (optional)');
      updateStatus(current.status);
      saved.textContent = L('Ayarlar kaydedildi.', 'Settings saved.');
      ctx.refreshOverview();
    });
  } }, enabled.node,
  field(`${spec.id}-url`, L(`${spec.title} sunucu adresi`, `${spec.title} server address`), url, spec.url),
  field(`${spec.id}-key`, L('API anahtarı', 'API key'), key, spec.key),
  clear.node,
  el('div', { class: 'split form-split' }, field(`${spec.id}-poll`, L('Yoklama aralığı (saniye)', 'Polling interval (seconds)'), poll, L('15–300 saniye. Varsayılan: 30.', '15–300 seconds. Default: 30.')), backfill.node),
  error, actions(save, test.button), test.result, saved);
  let closeDialog = () => {};
  const remove = button(L(`kapi’deki ${spec.title} verisini sil`, `Delete ${spec.title} data in kapi`), () => {
    closeDialog = confirmAction({ title: L(`${spec.title} verisi silinsin mi?`, `Delete ${spec.title} data?`), description: L(`Yalnız kapi’deki ${spec.title} dinlemeleri ve toplama ilerlemesi silinir. API anahtarı ve ${spec.title} sunucundaki kayıtlar korunur. Kaynak açıksa yeni kayıtlar gelmeye devam eder.`, `Only the ${spec.title} listens and collection progress in kapi are deleted. The API key and the records on your ${spec.title} server are kept. If the source is on, new records keep coming in.`), label: L('Veriyi sil', 'Delete data'), notify: ctx.notify, action: async () => {
      const result = await ctx.api(`/v1/sources/${name}/data`, { method: 'DELETE' });
      ctx.notify(L(`${result.deleted} kayıt silindi.`, `${result.deleted} records deleted.`));
      ctx.refreshOverview();
    } });
  }, 'danger-outline');
  return {
    node: card(spec.title, el('div', { class: 'section-meta' }, el('span', { class: 'eyebrow' }, spec.eyebrow), badge), el('p', {}, spec.intro), el('p', { class: 'hint' }, spec.hint), reason, form, actions(remove)),
    dispose: () => { key.value = ''; closeDialog(); },
  };
}

export const malojaCard = ctx => selfhostedCard(ctx, 'maloja');
export const koitoCard = ctx => selfhostedCard(ctx, 'koito');
