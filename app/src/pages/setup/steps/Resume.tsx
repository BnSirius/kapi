import { LockKeyholeOpen } from 'lucide-react';
import { useState, type FormEvent } from 'react';
import { isApiError } from '../../../api/errors';
import { resumeVault, rotateRecoveryKey } from '../../../api/setup';
import { PasswordInput } from '../../../components/PasswordInput';
import { L } from '../../../lib/i18n';
import { describeSetupError } from '../errors';
import { Field, Frame, Notice, Spinner } from '../ui';

/**
 * Yarım kalan kurulumun devamı. İki kip:
 * - `resume`: kasa kilitli (çekirdek yeniden başladı); `POST /v1/setup/resume` kasayı açar, onaylanmamış anahtar yenilenip döner.
 * - `renew`: kasa açık ama kurtarma anahtarı hiç onaylanmadı (pencere kapandı); `POST /v1/account/recovery-key` yenisini üretir.
 * Yanlış parola 401 verir ama kurulum oturumu sürer; bu yüzden giriş sayfasına yönlenilmez.
 */
export function Resume({ mode, onDone, onError }: {
  mode: 'resume' | 'renew';
  /** `recoveryKey`: gösterilecek yeni anahtar; `null`: anahtar zaten onaylı, sihirbaza dön. */
  onDone: (recoveryKey: string | null) => void;
  onError: (e: unknown) => boolean;
}) {
  const [password, setPassword] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (busy || !password) return;
    setBusy(true);
    setError(null);
    try {
      const key = mode === 'resume' ? (await resumeVault(password)).recovery_key : (await rotateRecoveryKey(password)).recovery_key;
      setPassword('');
      onDone(key);
    } catch (err) {
      setPassword('');
      // 401 (yanlış parola) ve 429 bu ekranın kendi hatasıdır; oturum kaybı ve aşama hataları üst bileşene gider.
      const own = isApiError(err) && err.status === 401 && mode === 'resume';
      if (own || !onError(err)) setError(describeSetupError(err, { action: mode === 'resume' ? 'resume' : 'rotate' }));
      setBusy(false);
    }
  }

  return (
    <Frame
      icon={<LockKeyholeOpen size={24} />}
      hue="work"
      title={mode === 'resume' ? L('Kurulumu sürdür', 'Continue setup') : L('Kurtarma anahtarını yenile', 'Renew the recovery key')}
      lead={mode === 'resume'
        ? L('Kurulum yarıda kalmıştı. Kasayı açmak için parolanı yaz; kaldığın yerden devam edeceğiz.', 'Setup was interrupted. Enter your password to open the vault; we will continue where you left off.')
        : L('Kurtarma anahtarını kaydettiğini onaylamadan pencere kapanmıştı. Anahtar bir daha gösterilemediği için parolanı yazarsan yenisini üretiriz; eskisi geçersiz olur.', 'The window closed before you confirmed saving the recovery key. It cannot be shown again, so enter your password and we will make a new one; the old one stops working.')}
    >
      <form className="k-setup-form" onSubmit={submit} noValidate>
        <Field id="k-setup-resume-pw" label={L('Kasa parolası', 'Vault password')}>
          <PasswordInput id="k-setup-resume-pw" autoComplete="current-password" value={password} onChange={setPassword} disabled={busy} />
        </Field>
        {error && <Notice tone="error">{error}</Notice>}
        <div className="k-setup-actions">
          <button type="submit" className="k-btn k-setup-primary" disabled={busy || !password}>{mode === 'resume' ? L('Kasayı aç', 'Open the vault') : L('Yeni anahtar üret', 'Make a new key')}</button>
          {busy && <Spinner label={L('Bekleniyor…', 'Please wait…')} />}
        </div>
      </form>
    </Frame>
  );
}
