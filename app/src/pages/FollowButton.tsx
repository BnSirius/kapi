import { BellOff, BookmarkCheck, BookmarkPlus } from 'lucide-react';
import { useState, useSyncExternalStore } from 'react';
import { deleteDiscoverFollow, putDiscoverFollow } from '../api/endpoints';
import { describeError, isApiError } from '../api/errors';
import { clearQueryCache } from '../api/useQuery';
import { L } from '../lib/i18n';

/**
 * Takip düğmesi (7.2, K29): Keşif kartlarında ve takip listesinde. Sunucu yanıtı (`followed`) gelene kadar
 * düğme kendi seçimini hatırlar; aynı başlığın başka kartlarındaki düğmeler de aynı anda güncellenir
 * (kart başına değil, `tür:kimlik` başına tek durum). Yazma yalnız sahip/yerel oturumda çalışır; başka
 * oturumda sunucu 403 verir ve düğme hatayı gösterir.
 */
type Kind = 'movie' | 'show';

const overrides = new Map<string, boolean>();
const listeners = new Set<() => void>();
let version = 0;
const keyOf = (kind: Kind, tmdbId: number) => `${kind}:${tmdbId}`;

function setOverride(key: string, value: boolean): void {
  overrides.set(key, value);
  version++;
  listeners.forEach((fn) => fn());
}

function subscribe(fn: () => void): () => void {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

/** Sayfa yeniden açılınca sunucunun söylediği geçerli olsun. */
export function resetFollowOverrides(): void {
  overrides.clear();
  version++;
  listeners.forEach((fn) => fn());
}

function failureText(e: unknown): string {
  if (isApiError(e) && e.status === 409) return L('Takip listesi dolu (en çok 500 kayıt).', 'The watch list is full (500 entries at most).');
  if (isApiError(e) && e.status === 403 && e.code !== 'PASSWORD_REQUIRED') {
    return L('Takip listesini yalnız sahip oturumu değiştirebilir.', 'Only the owner session can change the watch list.');
  }
  return describeError(e);
}

export interface FollowButtonProps {
  kind: Kind;
  tmdbId: number;
  /** Erişilebilir ad ve takip anında sunucuya giden görüntüleme yedeği. */
  title: string;
  /** Sunucunun bildiği durum. */
  followed: boolean;
  /**
   * `toggle`: "Takip et" ⇄ "Takipte". `drop`: yalnız bırakma düğmesi (takvim ve takip listesi satırları: orada
   * olan her şey zaten takvimde olduğu için tek eylem "bırak"tır).
   */
  mode?: 'toggle' | 'drop';
  /** Değişiklik sunucuya yazılınca (takvim/liste yenilemek için). */
  onChanged?: () => void;
  className?: string;
}

export function FollowButton({ kind, tmdbId, title, followed, mode = 'toggle', onChanged, className }: FollowButtonProps) {
  const key = keyOf(kind, tmdbId);
  useSyncExternalStore(subscribe, () => version);
  const on = overrides.get(key) ?? followed;
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState<string | null>(null);

  const run = async (target: boolean) => {
    setBusy(true);
    setFailed(null);
    try {
      if (target) await putDiscoverFollow(kind, tmdbId, title);
      else await deleteDiscoverFollow(kind, tmdbId);
      setOverride(key, target);
      clearQueryCache('discover-');
      onChanged?.();
    } catch (e) {
      setFailed(failureText(e));
    } finally {
      setBusy(false);
    }
  };

  const drop = mode === 'drop';
  const target = drop ? false : !on;
  const label = drop || on ? L('Takibi bırak', 'Unfollow') : L('Takip et', 'Follow');
  const Icon = drop ? BellOff : on ? BookmarkCheck : BookmarkPlus;
  return (
    <span className={['dc-follow', className].filter(Boolean).join(' ')} data-mode={mode} data-on={drop ? undefined : String(on)}>
      <button
        type="button"
        className="dc-follow__btn"
        disabled={busy}
        aria-busy={busy}
        aria-pressed={drop ? undefined : on}
        aria-label={`${label}: ${title}`}
        title={failed ?? label}
        onClick={() => void run(target)}
      >
        <Icon size={drop ? 15 : 16} aria-hidden="true" />
        {!drop && <span className="dc-follow__text">{on ? L('Takipte', 'Following') : L('Takip et', 'Follow')}</span>}
      </button>
      {failed && <span className="dc-follow__err" role="alert">{failed}</span>}
    </span>
  );
}
