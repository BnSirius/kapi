// 7.4d onarım: kasası olup cihaz anahtarı kayıtsız bir masaüstü (25 Kasım durumu). `/app/kurulum/onarim`.
// Kasa kilitliyse önce parolayla açılır (`POST /v1/panel/login`: kasayı açar, yönetim oturumu verir), sonra
// `POST /v1/device/key` anahtarı anahtar zincirine kaydeder. Kurulum sihirbazından bağımsızdır (normal çekirdek).
import { CircleCheck, Fingerprint, LockKeyhole } from 'lucide-react';
import { useCallback, useEffect, useState, type FormEvent } from 'react';
import { isAbort, isApiError, isPasswordRequired } from '../../api/errors';
import { getDeviceKey, panelLogin, repairDeviceKey, type DeviceKeyStatus } from '../../api/setup';
import { PasswordInput } from '../../components/PasswordInput';
import { L } from '../../lib/i18n';
import { describeSetupError } from './errors';
import { SetupLayout } from './SetupLayout';
import { Field, Frame, Notice, Spinner } from './ui';
import { KeyringHelp } from './steps/KeyringHelp';

type View = { kind: 'loading' } | { kind: 'password' } | { kind: 'status'; status: DeviceKeyStatus } | { kind: 'done' } | { kind: 'error'; error: unknown };

export function Repair() {
  const [view, setView] = useState<View>({ kind: 'loading' });
  const [tick, setTick] = useState(0);
  const [password, setPassword] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback((signal?: AbortSignal) => {
    setView({ kind: 'loading' });
    getDeviceKey({ signal })
      .then((status) => setView({ kind: 'status', status }))
      .catch((e: unknown) => {
        if (isAbort(e)) return;
        // Parolasız yerel oturum (403 PASSWORD_REQUIRED), oturumsuz/kilitli (401/403/503): parola istenir.
        if (isPasswordRequired(e) || (isApiError(e) && [401, 403, 503].includes(e.status))) setView({ kind: 'password' });
        else setView({ kind: 'error', error: e });
      });
  }, []);
  useEffect(() => {
    const ctl = new AbortController();
    load(ctl.signal);
    return () => ctl.abort();
  }, [load, tick]);

  async function login(e: FormEvent) {
    e.preventDefault();
    if (busy || !password) return;
    setBusy(true);
    setError(null);
    try {
      await panelLogin(password);
      setPassword('');
      setTick((n) => n + 1);
    } catch (err) {
      setPassword('');
      setError(describeSetupError(err, { action: 'panel-login' }));
    } finally {
      setBusy(false);
    }
  }

  async function enroll() {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      await repairDeviceKey();
      setView({ kind: 'done' });
    } catch (err) {
      setError(describeSetupError(err, { action: 'device-key' }));
      if (isApiError(err) && (err.status === 401 || isPasswordRequired(err))) setView({ kind: 'password' });
    } finally {
      setBusy(false);
    }
  }

  return (
    <SetupLayout>
      {view.kind === 'loading' && <Spinner label={L('Yükleniyor…', 'Loading…')} />}
      {view.kind === 'error' && <Notice tone="error">{describeSetupError(view.error)}</Notice>}
      {view.kind === 'password' && (
        <Frame icon={<LockKeyhole size={24} />} hue="work" title={L('Parolanla giriş yap', 'Sign in with your password')} lead={L('Cihaz anahtarını kaydetmek için kasanın parolası gerekir. Kasa kilitliyse bu da onu açar.', 'Saving the device key needs the vault password. If the vault is locked, this also opens it.')}>
          <form className="k-setup-form" onSubmit={login} noValidate>
            <Field id="k-setup-repair-pw" label={L('Kasa parolası', 'Vault password')}>
              <PasswordInput id="k-setup-repair-pw" autoComplete="current-password" value={password} onChange={setPassword} disabled={busy} />
            </Field>
            {error && <Notice tone="error">{error}</Notice>}
            <div className="k-setup-actions">
              <button type="submit" className="k-btn k-setup-primary" disabled={busy || !password}>{L('Giriş yap', 'Sign in')}</button>
              {busy && <Spinner label={L('Bekleniyor…', 'Please wait…')} />}
            </div>
          </form>
        </Frame>
      )}
      {view.kind === 'status' && (
        <Frame
          icon={<Fingerprint size={24} />}
          hue="watch"
          title={view.status.enrolled ? L('Cihaz anahtarı zaten kayıtlı', 'The device key is already saved') : L('Kasa kendiliğinden açılsın', 'Let the vault open by itself')}
          lead={view.status.enrolled
            ? L('Bu cihazın anahtarı anahtar zincirinde kayıtlı; kapi bir sonraki açılışta parola sormadan açılmalı.', 'This device’s key is saved in the keyring; kapi should open without asking for a password next time.')
            : L('Bu kasanın cihaz anahtarı anahtar zincirine kaydedilmemiş; bu yüzden kapi her açılışta kilitli başlıyor. Kaydedersek bir sonraki açılıştan itibaren kendiliğinden açılır.', 'This vault’s device key was never saved to the keyring, so kapi starts locked every time. Once saved, it opens by itself from the next start.')}
          actions={<>
            {!view.status.enrolled && <button type="button" className="k-btn k-setup-primary" onClick={enroll} disabled={busy}>{L('Cihaz anahtarını kaydet', 'Save the device key')}</button>}
            <a className="k-btn" href="/app/">{L('Uygulamaya git', 'Go to the app')}</a>
            {busy && <Spinner label={L('Anahtar zinciri bekleniyor; kilidini açman istenebilir…', 'Waiting for the keyring; you may be asked to unlock it…')} />}
          </>}
        >
          {!view.status.enrolled && !view.status.keyring_available && (
            <Notice tone="warn" title={L('Anahtar zinciri bulunamadı', 'No keyring was found')}>
              <p>{L('Kaydetme büyük olasılıkla başarısız olur. Önce bir anahtar zinciri kur, sonra yeniden dene.', 'Saving will most likely fail. Install a keyring first, then try again.')}</p>
              <KeyringHelp />
            </Notice>
          )}
          {error && <Notice tone="error">{error}</Notice>}
        </Frame>
      )}
      {view.kind === 'done' && (
        <Frame
          icon={<CircleCheck size={24} />}
          hue="usage"
          title={L('Hazır', 'Done')}
          lead={L('Cihaz anahtarı kaydedildi. kapi bir sonraki açılışta kasayı kendiliğinden açar.', 'The device key is saved. kapi will open the vault by itself at the next start.')}
          actions={<a className="k-btn k-setup-primary" href="/app/">{L('Uygulamaya git', 'Go to the app')}</a>}
        />
      )}
    </SetupLayout>
  );
}
