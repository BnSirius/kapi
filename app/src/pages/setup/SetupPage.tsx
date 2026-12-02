// İlk açılış sihirbazı (`/app/kurulum`, yol haritası 7.4b, docs/ILK-ACILIS.md). Kabuğun dışında tam ekran; tembel parça.
// Yalnız kurulum oturumuyla çalışır (`kind: "setup"`); oturumsuz ya da bitmiş kurulumda açıklayıcı bir ekran gösterir.
import { useEffect } from 'react';
import { getWizard } from '../../api/setup';
import { L } from '../../lib/i18n';
import { describeSetupError } from './errors';
import { SetupLayout } from './SetupLayout';
import { sourceCatalog } from './sourceCatalog';
import { Done } from './steps/Done';
import { DeviceKey } from './steps/DeviceKey';
import { Environment } from './steps/Environment';
import { Finish } from './steps/Finish';
import { Password } from './steps/Password';
import { Recovery } from './steps/Recovery';
import { Resume } from './steps/Resume';
import { Sources } from './steps/Sources';
import { Welcome } from './steps/Welcome';
import { Frame, Notice, Spinner } from './ui';
import { TRACK, trackOf, useSetupState, screenForWizard } from './useSetupState';

const TRACK_LABEL: Record<(typeof TRACK)[number], () => string> = {
  welcome: () => L('Karşılama', 'Welcome'),
  environment: () => L('Ortam', 'Environment'),
  password: () => L('Kasa', 'Vault'),
  recovery: () => L('Kurtarma', 'Recovery'),
  device_key: () => L('Otomatik açılış', 'Auto-unlock'),
  sources: () => L('Kaynaklar', 'Sources'),
  finish: () => L('Bitir', 'Finish'),
};

function Steps({ current }: { current: (typeof TRACK)[number] | null }) {
  if (!current) return null;
  const at = TRACK.indexOf(current);
  return (
    <ol className="k-setup-steps" aria-label={L('Kurulum adımları', 'Setup steps')}>
      {TRACK.map((t, i) => (
        <li key={t} data-state={i < at ? 'done' : i === at ? 'current' : 'todo'} aria-current={i === at ? 'step' : undefined}>
          {TRACK_LABEL[t]()}
        </li>
      ))}
    </ol>
  );
}

export function SetupPage() {
  const { state, patch, go, reload, remember, handleError } = useSetupState();
  const { screen } = state;

  useEffect(() => {
    document.title = L('kapi kurulumu', 'kapi setup');
  }, []);

  let body: React.ReactNode;
  switch (screen) {
    case 'loading':
      body = <Spinner label={L('Kurulum durumu okunuyor…', 'Reading the setup state…')} />;
      break;
    case 'failed':
      body = (
        <Frame title={L('Kuruluma ulaşılamadı', 'Could not reach setup')} actions={<button type="button" className="k-btn" onClick={reload}>{L('Yeniden dene', 'Try again')}</button>}>
          <Notice tone="error">{describeSetupError(state.fatal)}</Notice>
        </Frame>
      );
      break;
    case 'gone':
      body = <Gone />;
      break;
    case 'nosession':
      body = (
        <Frame
          title={L('Kurulum oturumu yok', 'No setup session')}
          lead={L('Kurulum yalnız kapi penceresinden açılan tek kullanımlık oturumla yapılabilir. Bu sayfa tarayıcıda kendi başına çalışmaz.', 'Setup can only be done with the single-use session that the kapi window opens. This page does not work on its own in a browser.')}
          actions={<button type="button" className="k-btn" onClick={reload}>{L('Yeniden dene', 'Try again')}</button>}
        >
          <Notice tone="info">{L('kapi uygulamasını kapatıp yeniden başlat; pencere kurulumu kendiliğinden açar.', 'Close and restart the kapi app; the window opens setup by itself.')}</Notice>
        </Frame>
      );
      break;
    case 'welcome':
      body = <Welcome onNext={() => go('environment')} />;
      break;
    case 'environment':
      body = <Environment onBack={() => go('welcome')} onNext={() => go('password')} />;
      break;
    case 'password':
      body = <Password onBack={() => go('environment')} onError={handleError} onCreated={(key) => patch({ screen: 'recovery', recoveryKey: key, renewed: false })} />;
      break;
    case 'resume':
    case 'renew':
      body = (
        <Resume
          mode={screen}
          onError={handleError}
          onDone={async (key) => {
            if (key) return patch({ screen: 'recovery', recoveryKey: key, renewed: true });
            try {
              const w = await getWizard();
              patch({ screen: screenForWizard(w), deviceKey: w.skipped.includes('device_key') ? 'skipped' : 'unknown' });
            } catch (e) {
              if (!handleError(e)) patch({ screen: 'failed', fatal: e });
            }
          }}
        />
      );
      break;
    case 'recovery':
      body = state.recoveryKey ? (
        <Recovery
          recoveryKey={state.recoveryKey}
          renewed={state.renewed}
          onError={handleError}
          onAcknowledged={() => patch({ screen: 'device_key', recoveryKey: null, renewed: false })}
        />
      ) : (
        <Frame title={L('Kurtarma anahtarı kayboldu', 'The recovery key was lost')} lead={L('Anahtar yalnız bellekte durur; sayfa yenilenince gider. Parolanı yazarak yenisini üretebilirsin.', 'The key lives only in memory and is gone after a refresh. Enter your password to make a new one.')} actions={<button type="button" className="k-btn k-setup-primary" onClick={reload}>{L('Yeniden başla', 'Start over')}</button>} />
      );
      break;
    case 'device_key':
      body = (
        <DeviceKey
          onError={handleError}
          onEnrolled={() => { patch({ screen: 'sources', deviceKey: 'enrolled' }); remember({ step: 'sources' }); }}
          onSkip={() => { patch({ screen: 'sources', deviceKey: 'skipped' }); remember({ step: 'sources', skipped: ['device_key'] }); }}
        />
      );
      break;
    case 'sources':
      body = (
        <Sources
          onError={handleError}
          onNext={(keys) => {
            patch({ screen: 'finish', enabledSources: keys });
            remember({ step: 'finish', skipped: [...(state.deviceKey === 'skipped' ? ['device_key' as const] : []), ...(keys.length ? [] : ['sources' as const])] });
          }}
        />
      );
      break;
    case 'finish': {
      const titles = sourceCatalog().filter((d) => state.enabledSources.includes(d.key)).map((d) => d.title);
      body = (
        <Finish
          deviceKey={state.deviceKey}
          enabledTitles={titles}
          onError={handleError}
          onBack={() => go('sources')}
          onDeviceKey={() => go('device_key')}
          onFinished={() => go('done')}
        />
      );
      break;
    }
    case 'done':
      body = <Done />;
      break;
  }
  return <SetupLayout steps={<Steps current={trackOf(screen)} />}>{body}</SetupLayout>;
}

/** Sihirbaz çalışmıyor: kurulum bitmiş ya da çekirdek normal kipte. Normal uygulamaya yönlendirir. */
function Gone() {
  return (
    <Frame
      title={L('Kurulum zaten bitmiş', 'Setup is already done')}
      lead={L('Bu kapi çekirdeği kurulum kipinde değil. Normal uygulamaya geçebilirsin.', 'This kapi core is not in setup mode. You can go to the normal app.')}
      actions={<a className="k-btn k-setup-primary" href="/app/">{L('Uygulamaya git', 'Go to the app')}</a>}
    />
  );
}
