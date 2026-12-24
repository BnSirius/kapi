// Sihirbazın adım makinesi. Gerçek kaynak sunucudur: açılışta `GET /v1/setup` (aşama), `GET /v1/app/session` (kurulum
// oturumu var mı) ve `GET /v1/setup/wizard` (kaldığı adım) okunur; ekran bunlardan türetilir (docs/ILK-ACILIS.md §3.8).
import { useCallback, useEffect, useRef, useState } from 'react';
import { getSession } from '../../api/endpoints';
import { isAbort } from '../../api/errors';
import {
  getSetupEnvironment,
  getSetupStatus,
  getVds,
  getWizard,
  putWizard,
  type SetupEnvironment,
  type SkippableStep,
  type VdsStatus,
  type WizardState,
  type WizardStepName,
} from '../../api/setup';
import { isSessionLost, isStageError, isWizardGone } from './errors';

export type Screen =
  | 'loading' | 'failed' | 'gone' | 'nosession'
  | 'welcome' | 'environment' | 'password' | 'resume' | 'renew' | 'recovery' | 'device_key' | 'vds' | 'sources' | 'finish' | 'done';

/** Adım göstergesi: sabit sırayla gösterilen ana aşamalar. */
export const TRACK = ['welcome', 'environment', 'password', 'recovery', 'device_key', 'vds', 'sources', 'finish'] as const;
export type TrackStep = (typeof TRACK)[number];

/** Ekran → gösterge adımı. Kilit (resume) ve anahtar yenileme (renew) ekranlarında şerit yoktur: tek sütun, "Adım n / 8" yazmaz. */
export function trackOf(screen: Screen): TrackStep | null {
  switch (screen) {
    case 'resume': case 'renew': case 'loading': case 'failed': case 'gone': case 'nosession': case 'done': return null;
    default: return screen;
  }
}

/** Ortam hazırsa (anahtar zinciri ve kullanıcı servisi varsa) ortam adımı atlanır. */
export const environmentIsReady = (e: SetupEnvironment): boolean => e.keyring.available && e.systemd_user.available;

/** Sunucudaki adım adını ekrana çevirir. Kurtarma onaylandıktan sonra `welcome…recovery` adımları artık anlamsızdır. */
export function screenForWizard(w: WizardState): Screen {
  if (!w.recovery_ack) return 'renew';
  switch (w.step) {
    case 'sources': case 'checks': return 'sources';
    case 'finish': return 'finish';
    default: return 'device_key';
  }
}

export interface SetupResumePatch {
  screen: Screen;
  vds: boolean;
  deviceKey: 'skipped' | 'unknown';
}

/** Sunucudan okunan sihirbaz ve VDS durumundan devam ekranını, VDS bayrağını ve cihaz anahtarı bilgisini türetir. */
export function deriveWizardResume(w: WizardState, vdsStatus: Pick<VdsStatus, 'mode'> | null): SetupResumePatch {
  let screen = screenForWizard(w);
  // VDS seçimi sunucuda adım olarak durmaz; katılım gerçekten başladıysa `GET /v1/vds` bunu söyler.
  const vds = (screen === 'sources' || screen === 'finish') && !!vdsStatus && vdsStatus.mode !== 'local';
  if (vds && vdsStatus.mode === 'pairing') screen = 'vds';
  return { screen, vds, deviceKey: w.skipped.includes('device_key') ? 'skipped' : 'unknown' };
}

/**
 * Sunucudan sihirbaz durumunu okuyup devam ekranını ve VDS bayrağını tek yerden türetir.
 * Açılış (`boot`) ve kilitli kasa açma (`resume`/`renew`) aynı yolu paylaşır.
 */
export async function resolveWizardResume(signal?: AbortSignal): Promise<SetupResumePatch> {
  const w = await getWizard({ signal });
  const initialScreen = screenForWizard(w);
  const vdsStatus = initialScreen === 'sources' || initialScreen === 'finish'
    ? await getVds({ signal }).catch((e) => { if (isAbort(e)) throw e; return null; })
    : null;
  return deriveWizardResume(w, vdsStatus);
}

export interface SetupState {
  screen: Screen;
  /** Ekranda gösterilecek taze kurtarma anahtarı (yalnız bellekte; onaydan sonra silinir). */
  recoveryKey: string | null;
  /** Anahtar, onaylanmamış eskisinin yerine yenilendi. */
  renewed: boolean;
  deviceKey: 'enrolled' | 'skipped' | 'unknown';
  enabledSources: string[];
  /** Karşılamada "VDS'ye bağla" seçildi (ya da yarıda açılırken bu bilgisayar zaten bir VDS'ye bağlı/bağlanıyor). Yalnız istemci durumu; sunucunun adım listesi değişmez. */
  vds: boolean;
  /** Ortam denetimi sonucu (Karşılama'dan sonra okunur; yarıda açılan sihirbazda `null`). */
  env: SetupEnvironment | null;
  fatal: unknown;
}

const INITIAL: SetupState = { screen: 'loading', recoveryKey: null, renewed: false, deviceKey: 'unknown', enabledSources: [], vds: false, env: null, fatal: null };

export function useSetupState() {
  const [state, setState] = useState<SetupState>(INITIAL);
  const [attempt, setAttempt] = useState(0);
  const alive = useRef(true);
  const stateRef = useRef<SetupState>(INITIAL);
  useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);
  const patch = useCallback((p: Partial<SetupState>) => {
    if (!alive.current) return;
    const next = { ...stateRef.current, ...p };
    stateRef.current = next;
    setState(next);
  }, []);

  /**
   * Üst düzey hata kapısı: oturum kaybı, bitmiş sihirbaz ve aşama uyuşmazlığı ekranı değiştirir (`true`: işlendi);
   * diğer hatalar (parola kısa, anahtar zinciri yok, ağ …) adımın kendi ekranında gösterilir (`false`).
   */
  const handleError = useCallback((e: unknown): boolean => {
    if (isSessionLost(e)) { patch({ screen: 'nosession' }); return true; }
    if (isWizardGone(e)) { patch({ screen: 'gone' }); return true; }
    if (isStageError(e)) { setAttempt((n) => n + 1); return true; }
    return false;
  }, [patch]);

  /** Sunucuya ilerlemeyi yaz (en iyi çaba: yalnızca yeniden başlatınca devam için). */
  const remember = useCallback((body: { step?: WizardStepName; skipped?: SkippableStep[] }) => {
    void putWizard(body).catch(() => undefined);
  }, []);

  // ---- açılış ----
  useEffect(() => {
    const ctl = new AbortController();
    (async () => {
      patch({ screen: 'loading', fatal: null });
      try {
        const status = await getSetupStatus({ signal: ctl.signal });
        const session = await getSession({ signal: ctl.signal });
        if (!session.authenticated || session.kind !== 'setup') return patch({ screen: 'nosession' });
        if (status.stage === 'resume') return patch({ screen: 'resume' });
        if (status.stage === 'wizard') return patch(await resolveWizardResume(ctl.signal));
        patch({ screen: 'welcome' });
      } catch (e) {
        if (isAbort(e)) return;
        if (isWizardGone(e)) return patch({ screen: 'gone' });
        if (isSessionLost(e)) return patch({ screen: 'nosession' });
        patch({ screen: 'failed', fatal: e });
      }
    })();
    return () => ctl.abort();
  }, [attempt, patch]);

  const reload = useCallback(() => setAttempt((n) => n + 1), []);
  const setEnvironment = useCallback((env: SetupEnvironment) => patch({ env }), [patch]);

  const startFromWelcome = useCallback(async (vds: boolean) => {
    // Hazır bir bilgisayarda "ortam" adımı atlanır; eksik varsa (ya da okunamadıysa) gösterilir.
    try {
      const env = await getSetupEnvironment();
      patch({ vds, env, screen: environmentIsReady(env) ? 'password' : 'environment' });
    } catch (e) {
      if (!handleError(e)) patch({ vds, screen: 'environment' });
    }
  }, [handleError, patch]);

  const backFromEnvironment = useCallback(() => patch({ screen: 'welcome' }), [patch]);
  const continueFromEnvironment = useCallback(() => patch({ screen: 'password' }), [patch]);

  const backFromPassword = useCallback(() => {
    const { env } = stateRef.current;
    patch({ screen: env && !environmentIsReady(env) ? 'environment' : 'welcome' });
  }, [patch]);

  const vaultCreated = useCallback((recoveryKey: string) => {
    patch({ screen: 'recovery', recoveryKey, renewed: false });
  }, [patch]);

  const completeResume = useCallback(async (recoveryKey: string | null) => {
    if (recoveryKey) return patch({ screen: 'recovery', recoveryKey, renewed: true });
    try {
      patch(await resolveWizardResume());
    } catch (e) {
      if (isAbort(e)) return;
      if (!handleError(e)) patch({ screen: 'failed', fatal: e });
    }
  }, [handleError, patch]);

  /**
   * Kurtarma anahtarını sunucuda onaylar, anahtarı bellekten siler ve cihaz anahtarı adımına geçer.
   * `true`: onaylandı; `false`: üst düzey hata işlendi (adım ayrıca hata mesajı göstermemeli).
   * Adım-içi hatalar (ağ, 500, 429 …) yeniden fırlatılır.
   */
  const acknowledgeRecovery = useCallback(async (): Promise<boolean> => {
    try {
      await putWizard({ recovery_ack: true, step: 'device_key' });
      patch({ screen: 'device_key', recoveryKey: null, renewed: false });
      return true;
    } catch (err) {
      if (handleError(err)) return false;
      throw err;
    }
  }, [handleError, patch]);

  const completeDeviceKey = useCallback((outcome: 'enrolled' | 'skipped') => {
    const { vds } = stateRef.current;
    patch({ screen: vds ? 'vds' : 'sources', deviceKey: outcome });
    remember(outcome === 'skipped' ? { step: 'sources', skipped: ['device_key'] } : { step: 'sources' });
  }, [patch, remember]);

  const loadVdsJoining = useCallback((signal?: AbortSignal): Promise<'requested' | 'confirmed' | null> =>
    getVds({ signal }).then((v) => v.joining).catch(() => null), []);

  const completeVds = useCallback(() => patch({ screen: 'sources' }), [patch]);
  const skipVds = useCallback(() => patch({ vds: false, screen: 'sources' }), [patch]);

  const completeSources = useCallback((enabledKeys: string[]) => {
    const skipped: SkippableStep[] = [];
    if (stateRef.current.deviceKey === 'skipped') skipped.push('device_key');
    if (enabledKeys.length === 0) skipped.push('sources');
    patch({ screen: 'finish', enabledSources: enabledKeys });
    remember({ step: 'finish', skipped });
  }, [patch, remember]);

  const backFromFinish = useCallback(() => patch({ screen: 'sources' }), [patch]);
  const editDeviceKeyFromFinish = useCallback(() => patch({ screen: 'device_key' }), [patch]);
  const completeFinish = useCallback(() => patch({ screen: 'done' }), [patch]);

  return {
    state,
    reload,
    handleError,
    setEnvironment,
    startFromWelcome,
    backFromEnvironment,
    continueFromEnvironment,
    backFromPassword,
    vaultCreated,
    completeResume,
    acknowledgeRecovery,
    completeDeviceKey,
    loadVdsJoining,
    completeVds,
    skipVds,
    completeSources,
    backFromFinish,
    editDeviceKeyFromFinish,
    completeFinish,
  };
}

