import { useCallback, useEffect, useRef, useState } from 'react';
import { checkUpdate, getUpdate } from '../api/endpoints';
import { describeError, isAbort, isApiError } from '../api/errors';
import { UPDATE_POLL_MS, dismissVersion, dismissedVersion, updateErrorText, updateNotice } from '../lib/update';
import { L } from '../lib/i18n';
import type { UpdateStatus } from '../api/types';

/** Elle denetimin sonucu: durum satırı (şerit yokken de kısa süre görünür). */
type Outcome = { kind: 'ok' | 'error'; text: string } | null;

/**
 * Kabuğun ince sürüm şeridi (7.5c). Açılışta bir kez ve 6 saatte bir `GET /v1/update` okur (önbellek; ağa çıkmaz). Yeni sürüm varsa
 * şerit çıkar (güvenlik sürümü kırmızı ve `role="alert"`), sürüm başına kapatılabilir. "Şimdi denetle" çekirdekten bir denetim ister.
 * Hizmet yoksa (404), görünüme bağlı oturumda (403) ya da ağ yokken şerit hiç görünmez; bu hata sayfayı bozmaz.
 */
export function UpdateNotice() {
  const [status, setStatus] = useState<UpdateStatus | null>(null);
  const [dismissed, setDismissed] = useState<string | null>(dismissedVersion);
  const [busy, setBusy] = useState(false);
  const [outcome, setOutcome] = useState<Outcome>(null);
  const alive = useRef(true);

  useEffect(() => {
    alive.current = true;
    const ctrl = new AbortController();
    const read = () => {
      getUpdate({ signal: ctrl.signal })
        .then((s) => {
          if (alive.current) setStatus(s);
        })
        .catch(() => {
          /* hizmet yok, yetki yok ya da ağ yok: şerit gösterilmez */
        });
    };
    read();
    const timer = setInterval(read, UPDATE_POLL_MS);
    return () => {
      alive.current = false;
      clearInterval(timer);
      ctrl.abort();
    };
  }, []);

  // Sonuç satırı bir süre sonra kendiliğinden kalkar (şerit yoksa tüm çubuk kaybolur).
  useEffect(() => {
    if (!outcome) return;
    const t = setTimeout(() => setOutcome(null), outcome.kind === 'ok' ? 6000 : 12000);
    return () => clearTimeout(t);
  }, [outcome]);

  const notice = updateNotice(status);
  const visible = notice !== null && dismissed !== notice.version;

  const check = useCallback(() => {
    if (busy) return;
    setBusy(true);
    setOutcome(null);
    checkUpdate()
      .then((next) => {
        if (!alive.current) return;
        setStatus(next);
        const failure = updateErrorText(next.error);
        const found = updateNotice(next);
        if (failure) setOutcome({ kind: 'error', text: failure });
        else if (found) setOutcome(null);
        else setOutcome({ kind: 'ok', text: L('kapi güncel.', 'kapi is up to date.') });
      })
      .catch((e: unknown) => {
        if (!alive.current || isAbort(e)) return;
        if (isApiError(e) && e.status === 429) {
          const wait = e.retryAfter && e.retryAfter > 0 ? Math.min(60, Math.ceil(e.retryAfter)) : 60;
          setOutcome({ kind: 'error', text: L(`Az önce denetlendi. ${wait} saniye sonra yeniden dene.`, `A check just ran. Try again in ${wait} seconds.`) });
        } else {
          setOutcome({ kind: 'error', text: describeError(e) });
        }
      })
      .finally(() => {
        if (alive.current) setBusy(false);
      });
  }, [busy]);

  if (!visible && !outcome) {
    // Şerit yokken "Şimdi denetle" yalnız şeritle birlikte sunulur; yeni sürüm yoksa sayfa sade kalır.
    return null;
  }

  const security = notice?.security === true;
  return (
    <div className="k-update" data-security={security} role={security ? 'alert' : 'status'} aria-live={security ? 'assertive' : 'polite'}>
      <div className="k-update__text">
        {visible && notice && (
          <>
            <strong>{notice.title}</strong>
            <span className="k-update__how">{notice.how}</span>
          </>
        )}
        {outcome && <span className="k-update__outcome" data-kind={outcome.kind}>{outcome.text}</span>}
      </div>
      <div className="k-update__actions">
        <button type="button" className="k-btn k-btn--sm" onClick={check} disabled={busy}>
          {busy ? L('Denetleniyor…', 'Checking…') : L('Şimdi denetle', 'Check now')}
        </button>
        {visible && notice && (
          <button
            type="button"
            className="k-btn k-btn--sm"
            onClick={() => {
              dismissVersion(notice.version);
              setDismissed(notice.version);
            }}
            aria-label={L(`v${notice.version} bildirimini kapat`, `Dismiss the v${notice.version} notice`)}
          >
            {L('Kapat', 'Dismiss')}
          </button>
        )}
      </div>
    </div>
  );
}
