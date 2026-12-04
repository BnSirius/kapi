// Parola kapısı: uygulama parolasız, salt okunur açılır; yazma uçları `403 PASSWORD_REQUIRED` verir. `guard(fn)` eylemi dener, bu hata
// gelirse parola formunu gösterir, `POST /v1/panel/login` ile yönetim oturumu açar ve eylemi bir kez yeniden dener.
// Parola istemci içinde yalnız form durumunda durur (girişten sonra silinir). Kurulum sihirbazında parolasız çalışan kısımlar `noGuard` kullanır.
import { useCallback, useRef, useState, type FormEvent, type ReactNode } from 'react';
import { isApiError, isPasswordRequired } from '../../api/errors';
import { panelLogin } from '../../api/setup';
import { L } from '../../lib/i18n';
import { Field, Notice, Spinner } from '../setup/ui';
import { vdsErrorText } from './vdsText';

export type Guard = <T>(fn: () => Promise<T>) => Promise<T>;
/** Parola gerekmeyen bağlam (kurulum oturumu). */
export const noGuard: Guard = (fn) => fn();

export class GateCancelled extends Error {
  readonly name = 'GateCancelled';
}
export const isGateCancelled = (e: unknown): boolean => e instanceof GateCancelled;

interface Waiter { resolve: () => void; reject: (e: unknown) => void }

export function usePasswordGate(): { guard: Guard; gate: ReactNode } {
  const [open, setOpen] = useState(false);
  const waiter = useRef<Waiter | null>(null);
  const ask = useCallback(
    () => new Promise<void>((resolve, reject) => {
      waiter.current?.reject(new GateCancelled());
      waiter.current = { resolve, reject };
      setOpen(true);
    }),
    [],
  );
  const guard = useCallback<Guard>(
    async (fn) => {
      try {
        return await fn();
      } catch (e) {
        if (!isPasswordRequired(e)) throw e;
        await ask();
        return fn();
      }
    },
    [ask],
  );
  const done = (ok: boolean) => {
    const w = waiter.current;
    waiter.current = null;
    setOpen(false);
    if (ok) w?.resolve();
    else w?.reject(new GateCancelled());
  };
  return { guard, gate: open ? <PasswordForm onDone={done} /> : null };
}

function PasswordForm({ onDone }: { onDone: (ok: boolean) => void }) {
  const [password, setPassword] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (busy || !password) return;
    setBusy(true);
    setError(null);
    try {
      await panelLogin(password);
      setPassword('');
      onDone(true);
    } catch (err) {
      setPassword('');
      if (isApiError(err) && err.status === 401) setError(L('Parola yanlış.', 'Wrong password.'));
      else if (isApiError(err) && err.status === 429) setError(L(`Çok fazla deneme yapıldı. ${err.retryAfter ? `${err.retryAfter} saniye ` : 'Biraz '}bekleyip yeniden dene.`, `Too many tries. Wait ${err.retryAfter ? `${err.retryAfter} seconds` : 'a moment'} and try again.`));
      else setError(vdsErrorText(err));
      setBusy(false);
    }
  }

  return (
    <form className="k-setup-card k-vds-gate" onSubmit={submit} noValidate aria-label={L('Parolanı gir', 'Enter your password')}>
      <p className="k-setup-card__title">{L('Parolanı gir', 'Enter your password')}</p>
      <p className="k-setup-hint">{L('Bu işlem kasanın parolasını ister: uygulama normalde parolasız, yalnız okumak için açık. Parolayı girince işlem devam eder.', 'This needs your vault password: the app normally opens without one, read-only. Once you enter it, the action continues.')}</p>
      <Field id="k-vds-pw" label={L('Kasa parolası', 'Vault password')}>
        <input id="k-vds-pw" className="k-setup-input" type="password" autoComplete="current-password" maxLength={512} value={password} onChange={(e) => setPassword(e.target.value)} disabled={busy} autoFocus />
      </Field>
      {error && <Notice tone="error">{error}</Notice>}
      <div className="k-setup-actions">
        <button type="submit" className="k-btn k-setup-primary" disabled={busy || !password}>{L('Giriş yap', 'Sign in')}</button>
        <button type="button" className="k-btn" onClick={() => onDone(false)} disabled={busy}>{L('Vazgeç', 'Cancel')}</button>
        {busy && <Spinner label={L('Bekleniyor…', 'Please wait…')} />}
      </div>
    </form>
  );
}
