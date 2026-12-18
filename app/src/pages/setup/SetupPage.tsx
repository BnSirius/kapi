// İlk açılış sihirbazı (`/app/kurulum`, yol haritası 7.4b, docs/ILK-ACILIS.md). Kabuğun dışında tam ekran; tembel parça.
// Yalnız kurulum oturumuyla çalışır (`kind: "setup"`); oturumsuz ya da bitmiş kurulumda açıklayıcı bir ekran gösterir.
import { Check } from 'lucide-react';
import { useEffect, useState } from 'react';
import { getSetupEnvironment, getVds, getWizard } from '../../api/setup';
import { L } from '../../lib/i18n';
import { describeSetupError } from './errors';
import { SetupLayout } from './SetupLayout';
import { sourceCatalog } from './sourceCatalog';
import { Done } from './steps/Done';
import { DeviceKey } from './steps/DeviceKey';
import { Environment, environmentIsReady } from './steps/Environment';
import { Finish } from './steps/Finish';
import { Password } from './steps/Password';
import { Recovery } from './steps/Recovery';
import { Resume } from './steps/Resume';
import { Sources } from './steps/Sources';
import { Vds } from './steps/Vds';
import { Welcome } from './steps/Welcome';
import { Frame, Notice, Spinner } from './ui';
import { TRACK, trackOf, useSetupState, screenForWizard } from './useSetupState';

const TRACK_LABEL: Record<(typeof TRACK)[number], () => string> = {
  welcome: () => L('Karşılama', 'Welcome'),
  environment: () => L('Ortam', 'Environment'),
  password: () => L('Kasa', 'Vault'),
  recovery: () => L('Kurtarma', 'Recovery'),
  device_key: () => L('Otomatik açılış', 'Auto-unlock'),
  vds: () => L('VDS', 'Server'),
  sources: () => L('Kaynaklar', 'Sources'),
  finish: () => L('Bitir', 'Finish'),
};

/** Ortam adımı yalnız bir şey eksikse (ya da şu an oradaysak) göstergede yer alır. */
function Steps({ current, showEnvironment, showVds }: { current: (typeof TRACK)[number] | null; showEnvironment: boolean; showVds: boolean }) {
  if (!current) return null;
  const track = TRACK.filter((t) => (t !== 'environment' || showEnvironment) && (t !== 'vds' || showVds));
  const at = track.indexOf(current);
  const percent = Math.round((at / Math.max(1, track.length - 1)) * 100);
  return (
    <nav className="k-setup-progress" aria-label={L('İlerleme', 'Progress')}>
      <p className="k-setup-progress__count">
        <span>{L(`Adım ${at + 1} / ${track.length}`, `Step ${at + 1} of ${track.length}`)}</span>
        <span className="k-setup-progress__now" aria-hidden="true">{TRACK_LABEL[current]()}</span>
      </p>
      <div className="k-setup-progress__bar" aria-hidden="true"><span data-pct={percent} ref={(el) => el?.style.setProperty('--pct', `${percent}%`)} /></div>
      <ol className="k-setup-steps" aria-label={L('Kurulum adımları', 'Setup steps')}>
        {track.map((t, i) => (
          <li key={t} data-state={i < at ? 'done' : i === at ? 'current' : 'todo'}>
            <span className="k-setup-steps__dot" aria-hidden="true">{i < at ? <Check size={13} strokeWidth={3} /> : i + 1}</span>
            <span className="k-setup-steps__label" aria-current={i === at ? 'step' : undefined}>{TRACK_LABEL[t]()}</span>
          </li>
        ))}
      </ol>
    </nav>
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
      body = (
        <Welcome
          onNext={async (vds) => {
            // Hazır bir bilgisayarda "ortam" adımı atlanır; eksik varsa (ya da okunamadıysa) gösterilir.
            try {
              const env = await getSetupEnvironment();
              patch({ vds, env, screen: environmentIsReady(env) ? 'password' : 'environment' });
            } catch (e) {
              if (!handleError(e)) patch({ vds, screen: 'environment' });
            }
          }}
        />
      );
      break;
    case 'environment':
      body = <Environment initial={state.env} onLoaded={(env) => patch({ env })} onBack={() => go('welcome')} onNext={() => go('password')} />;
      break;
    case 'password':
      body = <Password onBack={() => go(state.env && !environmentIsReady(state.env) ? 'environment' : 'welcome')} onError={handleError} onCreated={(key) => patch({ screen: 'recovery', recoveryKey: key, renewed: false })} />;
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
          keyringAvailable={state.env ? state.env.keyring.available : null}
          onError={handleError}
          onEnrolled={() => { patch({ screen: state.vds ? 'vds' : 'sources', deviceKey: 'enrolled' }); remember({ step: 'sources' }); }}
          onSkip={() => { patch({ screen: state.vds ? 'vds' : 'sources', deviceKey: 'skipped' }); remember({ step: 'sources', skipped: ['device_key'] }); }}
        />
      );
      break;
    case 'vds':
      body = <VdsScreen onDone={() => go('sources')} onSkip={() => patch({ vds: false, screen: 'sources' })} />;
      break;
    case 'sources':
      body = (
        <Sources
          localOnly={state.vds}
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
          vds={state.vds}
          onError={handleError}
          onBack={() => go('sources')}
          onDeviceKey={() => go('device_key')}
          onFinished={() => go('done')}
        />
      );
      break;
    }
    case 'done':
      body = <Done vds={state.vds} />;
      break;
  }
  const track = trackOf(screen);
  return (
    <SetupLayout steps={track == null ? undefined : <Steps current={track} showEnvironment={screen === 'environment' || (!!state.env && !environmentIsReady(state.env))} showVds={state.vds} />}>
      {body}
    </SetupLayout>
  );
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

/** Yarım kalan katılım varsa (`joining`) doğru adımdan sürer; durum `GET /v1/vds`'den okunur. */
function VdsScreen({ onDone, onSkip }: { onDone: () => void; onSkip: () => void }) {
  const [joining, setJoining] = useState<'requested' | 'confirmed' | null | undefined>(undefined);
  useEffect(() => {
    let live = true;
    getVds().then((v) => { if (live) setJoining(v.joining); }).catch(() => { if (live) setJoining(null); });
    return () => { live = false; };
  }, []);
  if (joining === undefined) return <Spinner label={L('VDS durumu okunuyor…', 'Reading your server’s state…')} />;
  return <Vds joining={joining} onDone={onDone} onSkip={onSkip} />;
}
