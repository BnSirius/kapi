import { L } from '../i18n.js';
import { date } from '../format.js';
import { el, heading, card, check, errorBox, showError, submit, more, button, actions } from './ui.js';

// "Güncelleme" (7.5b, K28): çekirdeğin imzalı sürüm denetiminin durumu ve aç/kapa anahtarı.
// Denetimi çekirdek yapar; panel önbellekteki durumu okur (GET /v1/update), ayarı yazar (PUT) ve
// "Şimdi denetle" ile bir denetim ister (POST /v1/update/check; çekirdek dakikada bir kez izin verir).

const PACKAGES = { aur: 'AUR', deb: '.deb', rpm: '.rpm', appimage: 'AppImage', tarball: 'tar.gz', docker: 'Docker' };
const ERRORS = {
  no_key: () => L('Bu derlemede imza anahtarı yok; sürüm denetimi yapılamaz.', 'This build has no signing key, so the update check can’t run.'),
  fetch: () => L('Son denetimde sürüm bildirimine ulaşılamadı. Sonraki denetimde yeniden denenir.', 'The last check couldn’t reach the release notice. It will be tried again at the next check.'),
  too_large: () => L('Sürüm bildirimi beklenenden büyük çıktı; yok sayıldı.', 'The release notice was larger than expected and was ignored.'),
  signature: () => L('Sürüm bildiriminin imzası doğrulanamadı; bildirim yok sayıldı.', 'The release notice’s signature couldn’t be verified; it was ignored.'),
  manifest: () => L('Sürüm bildirimi okunamadı; yok sayıldı.', 'The release notice couldn’t be read and was ignored.'),
  expired: () => L('Sürüm bildiriminin geçerlilik süresi dolmuş (ya da bilgisayar saatin çok ileride); yok sayıldı.', 'The release notice has expired (or your computer clock is far ahead) and was ignored.'),
  rollback: () => L('Sürüm bildirimi daha önce görülenden eski; yok sayıldı.', 'The release notice is older than one already seen and was ignored.'),
};

/** Sunucu kodunu sabit metne çevirir; ham ayrıntı hiç gösterilmez. */
export const updateErrorText = code => (typeof code === 'string' && ERRORS[code] ? ERRORS[code]() : '');

/** Yeni sürüm bildirimi: `null` ya da gösterilecek başlık/gövde/güvenlik bayrağı. */
export function updateSummary(status) {
  if (!status?.update_available || typeof status.latest !== 'string') return null;
  const security = status.security === true;
  return {
    security,
    title: security
      ? L(`Güvenlik güncellemesi var: v${status.latest}`, `Security update available: v${status.latest}`)
      : L(`Yeni sürüm var: v${status.latest}`, `New version available: v${status.latest}`),
  };
}

const safeNotes = url => typeof url === 'string' && /^https:\/\/github\.com\/[\w.-]+\/[\w.-]+\/releases\//.test(url) ? url : '';

/** Paket türüne göre kurulum yolu; paket yöneticisi hiçbir zaman panelden çalıştırılmaz. */
export function applyText(status) {
  const kind = PACKAGES[status?.package];
  const command = status?.hint?.command;
  if (status?.hint?.apply_supported === true && command) return L(`Bu kurulum tar.gz: terminalde \`${command}\` çalıştır. Paket imzası doğrulanır, sonra çalışan sürüm değiştirilir.`, `This install is a tar.gz: run \`${command}\` in a terminal. The package signature is checked before the running version is replaced.`);
  if (command) return L(`Bu kurulum ${kind || 'paket'} türünde; paket yöneticisiyle güncelle: ${command}`, `This install is a ${kind || 'package'}; update it with your package manager: ${command}`);
  if (status?.package === 'appimage') return L('AppImage kendini güncellemez: yeni AppImage dosyasını indirip eskisinin yerine koy.', 'An AppImage doesn’t update itself: download the new AppImage and replace the old one.');
  return L('Kurulum türü bilinmiyor; yeni sürümü sürüm notlarındaki adresten elle kur.', 'The install type is unknown; install the new version by hand from the release notes.');
}

/** `POST /v1/update/check` hatası için sabit metin (ham ayrıntı gösterilmez). */
export function checkFailureText(failure) {
  if (failure?.code === 'UPDATE_DISABLED') return L('Otomatik denetim kapalı; önce yukarıdaki anahtarı aç.', 'The automatic check is off; turn the switch on first.');
  if (failure?.status === 429) {
    const wait = Number.isFinite(failure.retryAfter) && failure.retryAfter > 0 ? Math.min(60, Math.ceil(failure.retryAfter)) : 60;
    return L(`Az önce denetlendi. ${wait} saniye sonra yeniden dene.`, `A check just ran. Try again in ${wait} seconds.`);
  }
  return '';
}

const row = (label, value) => el('div', {}, el('dt', {}, label), el('dd', {}, value));

export async function updateView(ctx) {
  let disposed = false;
  const alive = () => !disposed && !ctx.signal?.aborted;
  const body = el('div', { class: 'update-status', 'aria-live': 'polite' });
  const toggle = check('update-enabled', L('Yeni sürümleri düzenli denetle', 'Check for new versions regularly'), true,
    L('Denetim günde bir kez yapılır. Kapatırsan kapi kendiliğinden hiçbir sürüm sorgusu yapmaz.', 'The check runs about once a day. If you turn it off, kapi makes no version requests on its own.'));
  const error = errorBox();
  const checkError = errorBox();
  const checkNow = button(L('Şimdi denetle', 'Check now'), () => {
    submit(checkNow, checkError, async () => {
      try {
        const next = await ctx.api('/v1/update/check', { method: 'POST' });
        if (!alive()) return;
        paint(next);
        const failure = updateErrorText(next.error);
        const summary = updateSummary(next);
        if (failure) ctx.notify(failure, true);
        else ctx.notify(summary ? summary.title : L('kapi güncel.', 'kapi is up to date.'));
      } catch (failure) {
        const text = checkFailureText(failure);
        if (!text) throw failure;
        if (alive()) showError(checkError, new Error(text));
      }
    });
  }, 'secondary');

  function paint(status) {
    toggle.input.checked = status.enabled === true;
    const summary = updateSummary(status);
    const notes = safeNotes(status.notes_url);
    const failure = updateErrorText(status.error);
    body.replaceChildren(...[
      summary ? el('aside', { class: summary.security ? 'history-warning' : 'info-box', role: summary.security ? 'alert' : 'note' },
        el('strong', {}, summary.title),
        summary.security ? el('p', {}, L('Bu sürüm bir güvenlik açığını kapatıyor. Mümkün olan en kısa sürede güncelle.', 'This release fixes a security issue. Update as soon as you can.')) : null,
        el('p', {}, applyText(status)),
        notes ? el('p', {}, el('a', { href: notes, rel: 'noopener noreferrer', target: '_blank' }, L('Sürüm notları', 'Release notes'))) : null)
        : el('p', {}, status.enabled && status.checked_at ? L('kapi güncel görünüyor.', 'kapi looks up to date.') : L('Henüz yeni sürüm bilgisi yok.', 'No new version information yet.')),
      el('dl', { class: 'kv' },
        row(L('Kurulu sürüm', 'Installed version'), typeof status.current === 'string' ? `v${status.current}` : '—'),
        row(L('Son denetim', 'Last check'), Number.isFinite(status.checked_at) ? date(status.checked_at * 1000) : L('Henüz yok', 'Not yet')),
        row(L('Kurulum türü', 'Install type'), PACKAGES[status.package] || L('Bilinmiyor', 'Unknown'))),
      failure ? el('p', { class: 'hint', role: 'status' }, failure) : null].filter(Boolean));
  }

  let status;
  try { status = await ctx.api('/v1/update'); }
  catch (failure) {
    if (failure?.status === 404) return { node: el('div', { class: 'page' }, heading(L('Güncelleme', 'Updates'), L('Bu çekirdekte güncelleme denetimi yok.', 'This core has no update check.'), '11')), dispose() {} };
    throw failure;
  }
  paint(status);
  toggle.input.addEventListener('change', () => {
    const wanted = toggle.input.checked;
    submit(toggle.input, error, async () => {
      try {
        const next = await ctx.api('/v1/update', { method: 'PUT', body: { enabled: wanted } });
        if (!alive()) return;
        paint(next);
        ctx.notify(next.enabled ? L('Otomatik sürüm denetimi açıldı.', 'Automatic update check turned on.') : L('Otomatik sürüm denetimi kapatıldı.', 'Automatic update check turned off.'));
      } catch (failure) {
        if (alive()) toggle.input.checked = !wanted;
        throw failure;
      }
    });
  });

  const node = el('div', { class: 'page panel-grid' },
    heading(L('Güncelleme', 'Updates'), L('kapi yeni sürüm ve güvenlik düzeltmelerini imzalı bir bildirimden öğrenir; kendiliğinden kurulum yapmaz.', 'kapi learns about new versions and security fixes from a signed notice; it never installs anything by itself.'), '11'),
    card(L('Durum', 'Status'), body, actions(checkNow), checkError),
    card(L('Otomatik denetim', 'Automatic check'), toggle.node, error,
      more(L('Bu istek ne gönderir?', 'What does this request send?'),
        L('Denetim, GitHub’daki sürüm bildirimini indirir. GitHub bu isteği alırken IP adresini ve kapi sürümünü görür; başka bir veri gönderilmez. Bildirim, kapi’nin içindeki anahtarla imza doğrulanmadan kullanılmaz.', 'The check downloads the release notice from GitHub. GitHub sees your IP address and the kapi version when it receives the request; nothing else is sent. The notice is not used unless its signature verifies against the key built into kapi.'))),
  );
  return { node, dispose() { disposed = true; } };
}
