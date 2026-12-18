// Sihirbazın adım makinesi. Gerçek kaynak sunucudur: açılışta `GET /v1/setup` (aşama), `GET /v1/app/session` (kurulum
// oturumu var mı) ve `GET /v1/setup/wizard` (kaldığı adım) okunur; ekran bunlardan türetilir (docs/ILK-ACILIS.md §3.8).
import { useCallback, useEffect, useRef, useState } from 'react';
import { getSession } from '../../api/endpoints';
import { isAbort } from '../../api/errors';
import { getSetupStatus, getVds, getWizard, putWizard, type SetupEnvironment, type SkippableStep, type WizardState, type WizardStepName } from '../../api/setup';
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

/** Sunucudaki adım adını ekrana çevirir. Kurtarma onaylandıktan sonra `welcome…recovery` adımları artık anlamsızdır. */
export function screenForWizard(w: WizardState): Screen {
  if (!w.recovery_ack) return 'renew';
  switch (w.step) {
    case 'sources': case 'checks': return 'sources';
    case 'finish': return 'finish';
    default: return 'device_key';
  }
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
  useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);
  const patch = useCallback((p: Partial<SetupState>) => { if (alive.current) setState((s) => ({ ...s, ...p })); }, []);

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
        if (status.stage === 'wizard') {
          const w = await getWizard({ signal: ctl.signal });
          let screen = screenForWizard(w);
          // VDS seçimi sunucuda adım olarak durmaz; katılım gerçekten başladıysa `GET /v1/vds` bunu söyler.
          let vds = false;
          if (screen === 'sources' || screen === 'finish') {
            const st = await getVds({ signal: ctl.signal }).catch(() => null);
            vds = !!st && st.mode !== 'local';
            if (vds && st?.mode === 'pairing') screen = 'vds';
          }
          return patch({ screen, vds, deviceKey: w.skipped.includes('device_key') ? 'skipped' : 'unknown' });
        }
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
  const go = useCallback((screen: Screen) => patch({ screen }), [patch]);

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

  return { state, patch, go, reload, remember, handleError };
}

