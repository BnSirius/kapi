import { Eye, EyeOff, LockKeyhole } from 'lucide-react';
import { useState, type FormEvent } from 'react';
import { createVault } from '../../../api/setup';
import { L } from '../../../lib/i18n';
import { describeSetupError } from '../errors';
import { Field, Frame, More, Notice, Spinner } from '../ui';

/** Parola alt sınırı (sunucuyla aynı: `ACCOUNT_PASSWORD_SHORT`). */
export const MIN_PASSWORD = 12;

const defaultZone = (): string => {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC';
  } catch {
    return 'UTC';
  }
};

/**
 * Kaba bir güç göstergesi (0–4): uzunluk ve karakter çeşitliliği. Yalnız yön gösterir; sunucu yalnız alt sınırı denetler.
 */
export function strength(pw: string): 0 | 1 | 2 | 3 | 4 {
  const n = [...pw].length;
  if (n === 0) return 0;
  if (n < MIN_PASSWORD) return 1;
  const kinds = [/[a-zçğıöşü]/, /[A-ZÇĞİÖŞÜ]/, /\d/, /[^\p{L}\d]/u].filter((r) => r.test(pw)).length;
  if (n >= 20 && kinds >= 2) return 4;
  if (n >= 16 || kinds >= 3) return 3;
  return 2;
}

/** 2. Parola (iki kez), cihaz adı, saat dilimi → `POST /v1/setup`. Parola yalnız bu istekle gider ve alandan hemen silinir. */
export function Password({ onBack, onCreated, onError }: { onBack: () => void; onCreated: (recoveryKey: string) => void; onError: (e: unknown) => boolean }) {
  const [password, setPassword] = useState('');
  const [again, setAgain] = useState('');
  const [device, setDevice] = useState(() => L('Masaüstü', 'Desktop'));
  const [zone, setZone] = useState(defaultZone);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [touched, setTouched] = useState(false);
  const [shown, setShown] = useState(false);

  const length = [...password].length;
  const tooShort = length < MIN_PASSWORD;
  const mismatch = password !== again;
  const level = strength(password);

  async function submit(e: FormEvent) {
    e.preventDefault();
    setTouched(true);
    if (tooShort || mismatch || busy) return;
    setBusy(true);
    setError(null);
    const body = { password, device_name: device.trim() || undefined, timezone: zone.trim() || undefined };
    try {
      const res = await createVault(body);
      setPassword('');
      setAgain('');
      onCreated(res.recovery_key);
    } catch (err) {
      setPassword('');
      setAgain('');
      setTouched(false);
      if (!onError(err)) setError(describeSetupError(err, { action: 'create' }));
      setBusy(false);
    }
  }

  return (
    <Frame
      title={L('Kasanın parolasını belirle', 'Choose your vault password')}
      icon={<LockKeyhole size={24} />}
      lead={L(
        'Parola verini şifreler. Unutursan tek yol bir sonraki ekranda göstereceğimiz kurtarma anahtarıdır; kapi parolanı saklamaz ve geri getiremez.',
        'The password encrypts your data. If you forget it, the only way back is the recovery key we show next; kapi does not store your password and cannot recover it.',
      )}
    >
      <form className="k-setup-form" onSubmit={submit} noValidate>
        <Field
          id="k-setup-pw"
          label={L(`Parola (en az ${MIN_PASSWORD} karakter)`, `Password (at least ${MIN_PASSWORD} characters)`)}
          hint={<span data-testid="pw-count" data-ok={!tooShort}>{L(`${length} / ${MIN_PASSWORD} karakter`, `${length} / ${MIN_PASSWORD} characters`)}{!tooShort && ' ✓'}</span>}
          error={touched && tooShort && L(`En az ${MIN_PASSWORD} karakter olmalı.`, `Must be at least ${MIN_PASSWORD} characters.`)}
        >
          <div className="k-setup-pwbox">
            <input id="k-setup-pw" className="k-setup-input" type={shown ? 'text' : 'password'} autoComplete="new-password" maxLength={512} value={password} onChange={(e) => setPassword(e.target.value)} disabled={busy} aria-invalid={touched && tooShort} />
            <button type="button" className="k-setup-pwbox__eye" onClick={() => setShown((v) => !v)} aria-pressed={shown} disabled={busy} aria-label={shown ? L('Parolayı gizle', 'Hide password') : L('Parolayı göster', 'Show password')} title={shown ? L('Parolayı gizle', 'Hide password') : L('Parolayı göster', 'Show password')}>
              {shown ? <EyeOff size={17} aria-hidden="true" /> : <Eye size={17} aria-hidden="true" />}
            </button>
          </div>
          <div className="k-setup-meter" data-level={level} aria-hidden="true"><span /><span /><span /><span /></div>
        </Field>
        <Field
          id="k-setup-pw2"
          label={L('Parola (tekrar)', 'Password (again)')}
          hint={again && !tooShort && !mismatch ? <span data-ok="true" className="k-setup-hint">{L('Parolalar eşleşiyor ✓', 'Passwords match ✓')}</span> : undefined}
          error={touched && !tooShort && mismatch && L('İki parola aynı değil.', 'The two passwords do not match.')}
        >
          <input id="k-setup-pw2" className="k-setup-input" type={shown ? 'text' : 'password'} autoComplete="new-password" maxLength={512} value={again} onChange={(e) => setAgain(e.target.value)} disabled={busy} />
        </Field>
        <More summary={L('Gelişmiş (cihaz adı, saat dilimi)', 'Advanced (device name, time zone)')}>
          <Field id="k-setup-device" label={L('Bu cihazın adı', 'This device’s name')} hint={L('Birden çok cihaz bağlarsan hangisinin hangisi olduğunu ayırt etmen için.', 'Helps you tell devices apart if you connect more than one.')}>
            <input id="k-setup-device" className="k-setup-input" type="text" maxLength={64} value={device} onChange={(e) => setDevice(e.target.value)} disabled={busy} autoComplete="off" />
          </Field>
          <Field id="k-setup-zone" label={L('Saat dilimi', 'Time zone')} hint={L('Günlük ve aylık özetler bu saat dilimine göre hesaplanır. Bilgisayarının saat dilimi otomatik yazıldı.', 'Daily and monthly summaries are computed in this time zone. It was filled in from your computer.')}>
            <input id="k-setup-zone" className="k-setup-input" type="text" maxLength={64} value={zone} onChange={(e) => setZone(e.target.value)} disabled={busy} autoComplete="off" spellCheck={false} />
          </Field>
        </More>
        {error && <Notice tone="error">{error}</Notice>}
        <div className="k-setup-actions">
          <button type="button" className="k-btn" onClick={onBack} disabled={busy}>{L('Geri', 'Back')}</button>
          <button type="submit" className="k-btn k-setup-primary" disabled={busy}>{L('Kasayı oluştur', 'Create the vault')}</button>
          {busy && <Spinner label={L('Kasa oluşturuluyor…', 'Creating the vault…')} />}
        </div>
      </form>
    </Frame>
  );
}
