import { KeyRound, ShieldAlert } from 'lucide-react';
import { useState } from 'react';
import { enrollDeviceKey } from '../../../api/setup';
import { L } from '../../../lib/i18n';
import { describeSetupError, isKeyringError } from '../errors';
import { Frame, Notice, Spinner } from '../ui';

/**
 * 4. Cihaz anahtarı (otomatik açılış). Dürüst risk metni karar vermeden önce okunur (ILK-ACILIS §4.3).
 * Anahtar zinciri yok / yanıtsız ise "Yeniden dene" ve "Parolayla devam et" (S5 b) sunulur.
 */
export function DeviceKey({ onEnrolled, onSkip, onError }: {
  onEnrolled: () => void;
  onSkip: () => void;
  onError: (e: unknown) => boolean;
}) {
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<unknown>(null);

  async function enroll() {
    if (busy) return;
    setBusy(true);
    setFailure(null);
    try {
      await enrollDeviceKey();
      onEnrolled();
    } catch (err) {
      if (!isKeyringError(err) && onError(err)) return;
      setFailure(err);
      setBusy(false);
    }
  }

  const keyring = failure != null && isKeyringError(failure);
  return (
    <Frame
      title={L('Kasa kendiliğinden açılsın mı?', 'Should the vault open by itself?')}
      lead={L(
        'Kasanın anahtarını bu bilgisayarın anahtar zincirine kaydedersek kapi, oturum açtığında parola sormadan açılır ve özetlerin hep güncel kalır.',
        'If we store the vault key in this computer’s keyring, kapi opens without asking for the password when you log in and your summaries stay up to date.',
      )}
      actions={<>
        <button type="button" className="k-btn k-setup-primary" onClick={enroll} disabled={busy}>
          <KeyRound size={15} aria-hidden="true" />{keyring ? L('Yeniden dene', 'Try again') : L('Otomatik açılışı etkinleştir', 'Enable automatic unlock')}
        </button>
        <button type="button" className="k-btn" onClick={onSkip} disabled={busy}>{L('Parolayla devam et', 'Continue with my password')}</button>
        {busy && <Spinner label={L('Anahtar zinciri bekleniyor; kilidini açman istenebilir…', 'Waiting for the keyring; you may be asked to unlock it…')} />}
      </>}
    >
      <Notice tone="warn" title={L('Bunu bilerek seç', 'Choose this knowingly')}>
        <p>{L(
          'Bu seçenekle kasa anahtarı bu bilgisayarın anahtar zincirinde durur. Oturumun açık olduğu sürece bu kullanıcı olarak çalışan her program (ve bilgisayarının başına oturan biri) anahtar zincirini okuyup kasanı açabilir.',
          'With this option the vault key sits in this computer’s keyring. While you are logged in, any program running as this user (and anyone sitting at your computer) can read the keyring and open your vault.',
        )}</p>
        <p>{L(
          'Diskteki dosyalar yine şifreli kalır; bilgisayar kapalıyken ya da başka bir kullanıcı olarak bu veriye ulaşılamaz. İstersen atla; kapi her açılışta parola ister ve özetler parolayı girene kadar durur.',
          'Files on disk stay encrypted; the data is unreachable when the computer is off or as another user. Or skip it: kapi will ask for the password at every start and summaries pause until you enter it.',
        )}</p>
      </Notice>
      {failure != null && (
        <Notice tone={keyring ? 'warn' : 'error'} title={keyring ? undefined : L('Etkinleştirilemedi', 'Could not enable')}>
          {describeSetupError(failure, { action: 'device-key' })}
          {keyring && <span><ShieldAlert size={14} aria-hidden="true" /> {L('İstersen “Parolayla devam et”le sürdür; anahtar zincirini sonra kurup bu adımı yeniden yapabilirsin.', 'You can choose “Continue with my password” and redo this step later once the keyring is set up.')}</span>}
        </Notice>
      )}
    </Frame>
  );
}
