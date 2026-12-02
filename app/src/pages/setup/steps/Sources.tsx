import { useEffect, useMemo, useState } from 'react';
import { isAbort } from '../../../api/errors';
import { getMediaConfig, getSetupEnvironment, listSources, type SetupEnvironment } from '../../../api/setup';
import { L } from '../../../lib/i18n';
import { SOURCES } from '../../../lib/sources';
import { describeSetupError } from '../errors';
import { GROUP_ORDER, sourceCatalog } from '../sourceCatalog';
import { Frame, Notice, Spinner } from '../ui';
import { SourceCard } from './SourceCard';

/**
 * 5. Kaynaklar (ve AW/SP denetimi): tek ekranda hepsi listelenir; kullanıcı yalnız şimdi istediklerini açar, kalanı
 * sonra panelden bağlanır. Kart açmak kaynağı açmaz ve test başlatmaz (PANEL-KAYNAKLAR); yalnız "Kaydet ve aç" yazar.
 */
export function Sources({ onNext, onError }: { onNext: (enabledKeys: string[]) => void; onError: (e: unknown) => boolean }) {
  const defs = useMemo(sourceCatalog, []);
  const [open, setOpen] = useState<Record<string, boolean>>({});
  const [enabled, setEnabled] = useState<Record<string, boolean>>({});
  const [env, setEnv] = useState<SetupEnvironment | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const [tick, setTick] = useState(0);

  useEffect(() => {
    const ctl = new AbortController();
    setError(null);
    setLoaded(false);
    Promise.all([
      listSources({ signal: ctl.signal }),
      getMediaConfig({ signal: ctl.signal }).catch(() => null),
      getSetupEnvironment({ signal: ctl.signal }).catch(() => null),
    ])
      .then(([list, media, environment]) => {
        const on: Record<string, boolean> = {};
        for (const s of list) on[s.name] = s.enabled;
        on.tmdb = !!media && media.tmdb_enabled && media.tmdb_token_set;
        setEnabled(on);
        setEnv(environment);
        setLoaded(true);
      })
      .catch((e: unknown) => {
        if (isAbort(e)) return;
        if (!onError(e)) setError(e);
      });
    return () => ctl.abort();
  }, [tick, onError]);

  const musicKeys = defs.filter((d) => d.music).map((d) => d.key);
  const setOpenFor = (key: string, value: boolean, music?: boolean) =>
    setOpen((cur) => {
      const next = { ...cur, [key]: value };
      // Müzik: aynı anda yalnız bir kart "şimdi bağla" olur.
      if (value && music) for (const k of musicKeys) if (k !== key) next[k] = false;
      return next;
    });
  const enabledKeys = Object.entries(enabled).filter(([, v]) => v).map(([k]) => k);
  const hint = (key: 'activitywatch' | 'superproductivity'): boolean | null => (env ? env[key].installed_hint : null);

  return (
    <Frame
      title={L('Hangi kaynakları bağlayalım?', 'Which sources should we connect?')}
      lead={L(
        'Yalnız şimdi istediklerini aç; kalanını sonra panelden bağlayabilirsin. Hiçbirini açmazsan da kurulum biter. Kart açmak bir şey kaydetmez ya da test etmez.',
        'Turn on only what you want now; you can connect the rest later in the panel. You can finish without turning any on. Opening a card saves and tests nothing.',
      )}
      actions={
        <button type="button" className="k-btn k-setup-primary" onClick={() => onNext(enabledKeys)} disabled={!loaded && !error}>
          {enabledKeys.length ? L('Devam', 'Continue') : L('Atla, sonra panelden bağlarım', 'Skip, I’ll connect them in the panel later')}
        </button>
      }
    >
      {!loaded && !error && <Spinner label={L('Kaynaklar yükleniyor…', 'Loading sources…')} />}
      {error != null && (
        <Notice tone="error">
          {describeSetupError(error)} <button type="button" className="k-setup-linkbtn" onClick={() => setTick((n) => n + 1)}>{L('Yeniden dene', 'Try again')}</button>
        </Notice>
      )}
      {loaded && GROUP_ORDER.map((group) => {
        const items = defs.filter((d) => d.group === group);
        if (!items.length) return null;
        return (
          <div key={group} className="k-setup-fieldset" data-source={group}>
            <h3 className="k-setup-group">{SOURCES[group].label}</h3>
            {items.map((def) => (
              <SourceCard
                key={def.key}
                def={def}
                open={!!open[def.key]}
                onOpenChange={(v) => setOpenFor(def.key, v, def.music)}
                enabled={!!enabled[def.key]}
                onEnabled={(v) => setEnabled((cur) => {
                  const next = { ...cur, [def.key]: v };
                  // Başka bir müzik kaynağı açıkken bu açılırsa sunucu ötekini kapatmıştır.
                  if (v && def.music) for (const k of musicKeys) if (k !== def.key) next[k] = false;
                  return next;
                })}
                otherMusicEnabled={musicKeys.some((k) => k !== def.key && enabled[k])}
                installedHint={def.check ? hint(def.check) : null}
                onError={onError}
              />
            ))}
          </div>
        );
      })}
    </Frame>
  );
}
