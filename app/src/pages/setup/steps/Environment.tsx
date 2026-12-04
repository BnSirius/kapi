import { CircleCheck, TriangleAlert, Wrench } from 'lucide-react';
import { useEffect, useState } from 'react';
import { getSetupEnvironment, type SetupEnvironment } from '../../../api/setup';
import { isAbort } from '../../../api/errors';
import { L } from '../../../lib/i18n';
import { describeSetupError } from '../errors';
import { Frame, Notice, Spinner } from '../ui';
import { KeyringHelp } from './KeyringHelp';

function Row({ ok, title, text }: { ok: boolean; title: string; text: string }) {
  const Icon = ok ? CircleCheck : TriangleAlert;
  return (
    <li className="k-setup-row" data-state={ok ? 'ok' : 'warn'}>
      <Icon className="k-setup-row__icon" size={20} aria-hidden="true" />
      <div>
        <p className="k-setup-row__title">{title}</p>
        <p className="k-setup-row__text">{text}</p>
      </div>
    </li>
  );
}

/**
 * 1. Ortam denetimi: anahtar zinciri ve systemd kullanıcı yöneticisi. Hiçbiri engel değildir; yalnız ne olacağı söylenir.
 * Yalnız bir şey eksikse gösterilir (`environmentIsReady` ile sihirbaz hazır bir bilgisayarda bu adımı atlar).
 * `initial`: Karşılama'da zaten okunan sonuç (tekrar sorulmaz); `onLoaded` sonucu üst bileşene bildirir.
 */
export const environmentIsReady = (e: SetupEnvironment): boolean => e.keyring.available && e.systemd_user.available;

export function Environment({ initial = null, onLoaded, onNext, onBack }: { initial?: SetupEnvironment | null; onLoaded?: (e: SetupEnvironment) => void; onNext: () => void; onBack: () => void }) {
  const [env, setEnv] = useState<SetupEnvironment | null>(initial);
  const [error, setError] = useState<unknown>(null);
  const [tick, setTick] = useState(0);
  useEffect(() => {
    const ctl = new AbortController();
    setError(null);
    if (initial && tick === 0) return;
    getSetupEnvironment({ signal: ctl.signal })
      .then((e) => { setEnv(e); onLoaded?.(e); })
      .catch((e: unknown) => { if (!isAbort(e)) setError(e); });
    return () => ctl.abort();
  }, [tick]);
  return (
    <Frame
      icon={<Wrench size={24} />}
      hue="work"
      title={L('Bir şey eksik görünüyor', 'Something seems to be missing')}
      lead={L('Hiçbiri zorunlu değil; kurulumla devam edebilirsin. Eksik olanın ne değiştireceğini aşağıda yazdık.', 'None of this is required; you can carry on with setup. Below is what each missing piece changes.')}
      actions={<>
        <button type="button" className="k-btn" onClick={onBack}>{L('Geri', 'Back')}</button>
        <button type="button" className="k-btn k-setup-primary" onClick={onNext} disabled={!env && !error}>{L('Devam', 'Continue')}</button>
        {error != null && <button type="button" className="k-btn" onClick={() => setTick((n) => n + 1)}>{L('Yeniden dene', 'Try again')}</button>}
      </>}
    >
      {!env && !error && <Spinner label={L('Denetleniyor…', 'Checking…')} />}
      {error != null && <Notice tone="error">{describeSetupError(error)}</Notice>}
      {env && (
        <ul className="k-setup-list">
          <Row
            ok={env.keyring.available}
            title={env.keyring.available ? L('Anahtar zinciri hazır', 'Keyring ready') : L('Anahtar zinciri bulunamadı', 'No keyring found')}
            text={env.keyring.available
              ? L('Kasa, oturum açınca parola sormadan açılabilir.', 'The vault can open without a password when you log in.')
              : L('libsecret (secret-tool) ve bir Secret Service (GNOME Anahtarlık, KWallet) gerekir. Kurmadan devam edersen kapi her açılışta parola ister; sonradan da kurabilirsin.', 'This needs libsecret (secret-tool) and a Secret Service (GNOME Keyring, KWallet). If you continue without it, kapi asks for your password at every start; you can set it up later too.')}
          />
          <Row
            ok={env.systemd_user.available}
            title={env.systemd_user.available ? L('Arka plan servisi kurulabilir', 'Background service can be installed') : L('Arka plan servisi kurulamayabilir', 'Background service may not be installable')}
            text={env.systemd_user.available
              ? L('Bitirince kapi, oturum açtığında kendiliğinden başlayan bir kullanıcı servisi olarak kurulur.', 'When you finish, kapi is installed as a user service that starts when you log in.')
              : L('systemd kullanıcı oturumu bulunamadı. kapi yalnız uygulama açıkken çalışır; pencere ve tepsi kapanınca toplama durur.', 'No systemd user session was found. kapi will run only while the app is open; collection stops when the window and tray close.')}
          />
        </ul>
      )}
      {env && !env.keyring.available && <KeyringHelp open={false} />}
    </Frame>
  );
}
