import { Fingerprint, KeyRound, ShieldAlert, ShieldCheck, Zap } from 'lucide-react';
import { useEffect, useState } from 'react';
import { isApiError } from '../../../api/errors';
import { enrollDeviceKey, getSetupEnvironment } from '../../../api/setup';
import { L } from '../../../lib/i18n';
import { describeSetupError, isKeyringError } from '../errors';
import { Frame, More, Notice, Spinner } from '../ui';
import { KeyringHelp } from './KeyringHelp';

/**
 * 4. Cihaz anahtarı (otomatik açılış). Dürüst risk metni karar vermeden önce okunur (ILK-ACILIS §4.3).
 * Anahtar zinciri yok / yanıtsız ise "Yeniden dene" ve "Parolayla devam et" (S5 b) sunulur; zincir baştan yoksa
 * asıl düğme "Parolayla devam et" olur ve kurulum komutları gösterilir. `keyringAvailable`: ortam denetimi sonucu
 * (`null`: bilinmiyor, sihirbaz yarıda yeniden açılmış; adım kendisi sorar).
 */
export function DeviceKey({ keyringAvailable = null, onEnrolled, onSkip, onError }: {
  keyringAvailable?: boolean | null;
  onEnrolled: () => void;
  onSkip: () => void;
  onError: (e: unknown) => boolean;
}) {
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<unknown>(null);
  const [probed, setProbed] = useState<boolean | null>(null);

  useEffect(() => {
    if (keyringAvailable !== null) return;
    const ctl = new AbortController();
    getSetupEnvironment({ signal: ctl.signal }).then((e) => setProbed(e.keyring.available)).catch(() => undefined);
    return () => ctl.abort();
  }, [keyringAvailable]);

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
  const known = keyringAvailable ?? probed;
  const missing = known === false;
  const noKeyring = missing || (isApiError(failure) && failure.code.endsWith('KEYRING_UNAVAILABLE'));
  const enrollLabel = keyring ? L('Yeniden dene', 'Try again') : missing ? L('Yine de dene', 'Try anyway') : L('Otomatik açılışı etkinleştir', 'Enable automatic unlock');
  const skipLabel = L('Parolayla devam et', 'Continue with my password');
  // Önerilen seçenek: anahtar zinciri baştan yoksa parola, aksi halde otomatik açılış.
  const recommended = missing && !keyring ? 'off' : 'on';
  return (
    <Frame
      title={L('Kasa kendiliğinden açılsın mı?', 'Should the vault open by itself?')}
      icon={<Fingerprint size={24} />}
      hue="watch"
      lead={L(
        'Açıksa: kapi bilgisayar açılınca kendisi açılır. Kapalıysa: her açılışta parolanı yazarsın.',
        'On: kapi opens by itself when the computer starts. Off: you type your password at every start.',
      )}
      actions={busy ? <Spinner label={L('Anahtar zinciri bekleniyor; kilidini açman istenebilir…', 'Waiting for the keyring; you may be asked to unlock it…')} /> : undefined}
    >
      <div className="k-setup-compare" role="group" aria-label={L('Kasanın açılış biçimi', 'How the vault opens')}>
        <button type="button" className="k-setup-compare__card" data-side="on" data-recommended={recommended === 'on' || undefined} onClick={enroll} disabled={busy} aria-label={enrollLabel} aria-describedby="k-setup-dk-on">
          <span className="k-setup-compare__icon" aria-hidden="true"><Zap size={18} /></span>
          <span className="k-setup-compare__title" aria-hidden="true">{L('Açık', 'On')}</span>
          <span id="k-setup-dk-on" className="k-setup-compare__text">{L('Hızlı: kasa kendiliğinden açılır, parola yazmazsın. Anahtar bu bilgisayarın anahtar zincirinde durur.', 'Quick: the vault opens on its own, no password to type. The key stays in this computer’s keyring.')}</span>
          <span className="k-setup-compare__cta" aria-hidden="true"><KeyRound size={15} />{enrollLabel}</span>
        </button>
        <button type="button" className="k-setup-compare__card" data-side="off" data-recommended={recommended === 'off' || undefined} onClick={onSkip} disabled={busy} aria-label={skipLabel} aria-describedby="k-setup-dk-off">
          <span className="k-setup-compare__icon" aria-hidden="true"><ShieldCheck size={18} /></span>
          <span className="k-setup-compare__title" aria-hidden="true">{L('Kapalı', 'Off')}</span>
          <span id="k-setup-dk-off" className="k-setup-compare__text">{L('Temkinli: her açılışta parolanı yazarsın. Anahtar yalnız sende kalır.', 'Cautious: you type your password at every start. The key stays only with you.')}</span>
          <span className="k-setup-compare__cta" aria-hidden="true">{skipLabel}</span>
        </button>
      </div>
      {noKeyring && (
        <Notice tone="warn" title={L('Bu bilgisayarda anahtar zinciri bulunamadı', 'No keyring was found on this computer')}>
          <p>{L('Otomatik açılış için bir anahtar zinciri (gnome-keyring ve libsecret) gerekir. İstersen şimdi parolayla devam et, anahtar zincirini sonra kurup bu adımı yeniden yapabilirsin.', 'Automatic unlock needs a keyring (gnome-keyring and libsecret). You can continue with your password now and install one later.')}</p>
          <KeyringHelp />
        </Notice>
      )}
      <Notice tone="warn" title={L('Bunu bilerek seç', 'Choose this knowingly')}>
        <p>{L(
          'Açarsan kasa anahtarı bu bilgisayarın anahtar zincirinde durur. Oturumun açıkken bu kullanıcıyla çalışan her program, kasanı açabilir.',
          'If you turn it on, the vault key sits in this computer’s keyring. While you are logged in, any program running as this user can open your vault.',
        )}</p>
        <More summary={L('Daha fazla bilgi', 'More information')}>
          <p>{L(
            'Bilgisayarının başına oturan biri de, oturumun açıkken aynı yolu kullanabilir. Diskteki dosyalar yine şifreli kalır; bilgisayar kapalıyken ya da başka bir kullanıcı olarak bu veriye ulaşılamaz.',
            'Someone sitting at your computer can do the same while you are logged in. Files on disk stay encrypted; the data is unreachable when the computer is off or as another user.',
          )}</p>
          <p>{L(
            'Kapalı bırakırsan kapi her açılışta parola ister ve özetler parolayı girene kadar durur. Bu seçimi sonradan değiştirebilirsin.',
            'If you leave it off, kapi asks for the password at every start and summaries pause until you enter it. You can change this later.',
          )}</p>
        </More>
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
