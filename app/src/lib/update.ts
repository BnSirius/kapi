// Sürüm bildirimi (7.5c): çekirdeğin imzalı denetiminin sonucu kabukta ince bir şeritle gösterilir. Saf işlevler burada;
// çağrı ve durum `shell/UpdateNotice.tsx` içindedir. Paket yöneticisi uygulamadan asla çalıştırılmaz: yalnız komut gösterilir.
import type { UpdateErrorCode, UpdateStatus } from '../api/types';
import { L } from './i18n';

/** Şeridi yoklama aralığı: ilk açılışta bir kez, sonra 6 saatte bir (sunucu günde bir kez kendi denetimini yapar; bu yalnız önbelleği okur). */
export const UPDATE_POLL_MS = 6 * 60 * 60 * 1000;

const DISMISS_KEY = 'kapi-app.update-dismissed';
const VERSION = /^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.+-]+)?$/;

export interface UpdateNotice {
  version: string;
  security: boolean;
  /** "Yeni sürüm var: v0.2.0" / "Güvenlik güncellemesi var: v0.2.0" */
  title: string;
  /** Paket türüne göre kurulum yolu (komut varsa `command` dolu). */
  how: string;
  command: string | null;
}

const PACKAGES: Record<string, string> = { aur: 'AUR', deb: '.deb', rpm: '.rpm', appimage: 'AppImage', tarball: 'tar.gz', docker: 'Docker' };

/** Yeni sürüm yoksa (ya da sürüm metni beklenen biçimde değilse) `null`. */
export function updateNotice(status: UpdateStatus | null | undefined): UpdateNotice | null {
  if (!status || status.update_available !== true || typeof status.latest !== 'string' || !VERSION.test(status.latest)) return null;
  const security = status.security === true;
  const command = typeof status.hint?.command === 'string' && status.hint.command ? status.hint.command : null;
  const known = PACKAGES[status.package];
  const kind = known ?? L('paket', 'package');
  const installed = known
    ? L(`Bu kurulum ${known} paketiyle kurulmuş`, status.package === 'aur' ? 'Installed from the AUR' : `Installed from the ${known} package`)
    : L(`Bu kurulum ${kind} türünde`, `This install is a ${kind}`);
  let how: string;
  if (command && status.hint.apply_supported) how = L(`Terminalde çalıştır: ${command}`, `Run in a terminal: ${command}`);
  else if (command) how = L(`${installed}; paket yöneticisiyle güncelle: ${command}`, `${installed}; update it with your package manager: ${command}`);
  else if (status.package === 'appimage') how = L('Yeni AppImage dosyasını indirip eskisinin yerine koy.', 'Download the new AppImage and replace the old one.');
  else how = L('Yeni sürümü sürüm notlarındaki adresten elle kur.', 'Install the new version by hand from the release notes.');
  return {
    version: status.latest,
    security,
    title: security ? L(`Güvenlik güncellemesi var: v${status.latest}`, `Security update available: v${status.latest}`) : L(`Yeni sürüm var: v${status.latest}`, `New version available: v${status.latest}`),
    how,
    command,
  };
}

/** Son denetimin sabit hata metni (ham ayrıntı gösterilmez). */
export function updateErrorText(code: UpdateErrorCode | null | undefined): string | null {
  switch (code) {
    case 'no_key': return L('Bu derlemede imza anahtarı yok; sürüm denetimi yapılamaz.', 'This build has no signing key, so the update check can’t run.');
    case 'fetch': return L('Sürüm bildirimine ulaşılamadı. Biraz sonra yeniden dene.', 'Couldn’t reach the release notice. Try again in a moment.');
    case 'too_large': return L('Sürüm bildirimi beklenenden büyük çıktı; yok sayıldı.', 'The release notice was larger than expected and was ignored.');
    case 'signature': return L('Sürüm bildiriminin imzası doğrulanamadı; yok sayıldı.', 'The release notice’s signature couldn’t be verified; it was ignored.');
    case 'manifest': return L('Sürüm bildirimi okunamadı; yok sayıldı.', 'The release notice couldn’t be read and was ignored.');
    case 'expired': return L('Sürüm bildiriminin geçerlilik süresi dolmuş (ya da saatin çok ileride); yok sayıldı.', 'The release notice has expired (or your clock is far ahead) and was ignored.');
    case 'rollback': return L('Sürüm bildirimi daha önce görülenden eski; yok sayıldı.', 'The release notice is older than one already seen and was ignored.');
    default: return null;
  }
}

/** Sürüm başına kapatma: yalnız o sürüm için gizler; daha yeni bir sürüm çıkınca şerit yeniden görünür. */
export function dismissedVersion(): string | null {
  try {
    const v = localStorage.getItem(DISMISS_KEY);
    return v && VERSION.test(v) ? v : null;
  } catch {
    return null;
  }
}

export function dismissVersion(version: string): void {
  try {
    localStorage.setItem(DISMISS_KEY, version);
  } catch {
    /* depolama kapalı olabilir: şerit bu oturumda gizli kalır */
  }
}
