import { Plug } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { isAbort } from '../../../api/errors';
import { getMediaConfig, getSetupEnvironment, listSources, type SetupEnvironment } from '../../../api/setup';
import { L } from '../../../lib/i18n';
import { SOURCES } from '../../../lib/sources';
import { describeSetupError } from '../errors';
import { COMMON_ORDER, GROUP_ORDER, sourceCatalog, type SourceDef } from '../sourceCatalog';
import { Frame, More, Notice, Spinner } from '../ui';
import { SourceCard } from './SourceCard';

/**
 * 5. Kaynaklar (ve AW/SP denetimi): tek ekranda hepsi listelenir; kullanıcı yalnız şimdi istediklerini açar, kalanı
 * sonra panelden bağlanır. Kart açmak kaynağı açmaz ve test başlatmaz (PANEL-KAYNAKLAR); yalnız "Kaydet ve aç" yazar.
 */
export function Sources({ onNext, onError, localOnly }: { onNext: (enabledKeys: string[]) => void; onError: (e: unknown) => boolean; /** VDS kipi: yalnız bu bilgisayardaki toplayıcılar (ActivityWatch, Super Productivity); hesap kaynakları VDS panelinde açılır. */ localOnly?: boolean }) {
  const defs = useMemo(() => (localOnly ? sourceCatalog().filter((d) => d.check) : sourceCatalog()), [localOnly]);
  const [open, setOpen] = useState<Record<string, boolean>>({});
  const [enabled, setEnabled] = useState<Record<string, boolean>>({});
  const [env, setEnv] = useState<SetupEnvironment | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const [tick, setTick] = useState(0);
  const [moreOpen, setMoreOpen] = useState(false);
  const [asking, setAsking] = useState(false);
  const [saving, setSaving] = useState(false);
  const saveRegistry = useRef<Record<string, () => Promise<boolean>>>({});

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
        // Zaten açık olan bir kaynak "Daha fazla kaynak" altındaysa liste açık gelir (gizli kalmasın).
        if (Object.entries(on).some(([k, v]) => v && !COMMON_ORDER.includes(k))) setMoreOpen(true);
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
      // Müzik: aynı anda yalnız bir kart "ayarla" açık olur.
      if (value && music) for (const k of musicKeys) if (k !== key) next[k] = false;
      return next;
    });
  const enabledKeys = Object.entries(enabled).filter(([, v]) => v).map(([k]) => k);
  const hint = (key: 'activitywatch' | 'superproductivity'): boolean | null => (env ? env[key].installed_hint : null);
  const common = COMMON_ORDER.map((k) => defs.find((d) => d.key === k)).filter((d): d is SourceDef => !!d);
  const rest = defs.filter((d) => !COMMON_ORDER.includes(d.key));
  /** Açık ama kaydedilmemiş kartlar ("Devam"a basınca sorulur). */
  const unsaved = defs.filter((d) => open[d.key] && !enabled[d.key]);
  const next = () => {
    if (unsaved.length) setAsking(true);
    else onNext(enabledKeys);
  };
  async function saveAndContinue() {
    setSaving(true);
    let all = true;
    for (const d of unsaved) {
      const save = saveRegistry.current[d.key];
      if (!save || !(await save())) all = false;
    }
    setSaving(false);
    setAsking(false);
    // Kayıt gerçekleşmediyse (eksik alan, hata, Trakt onayı) kullanıcı kartta kalır.
    if (all) onNext(enabledKeys.concat(unsaved.map((d) => d.key).filter((k) => !enabledKeys.includes(k))));
  }
  const names = unsaved.map((d) => d.title).join(', ');
  const card = (def: SourceDef) => (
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
      saveRegistry={saveRegistry}
    />
  );

  return (
    <Frame
      icon={<Plug size={24} />}
      hue="music"
      title={L('Hangi kaynakları bağlayalım?', 'Which sources should we connect?')}
      lead={L(
        'Yalnız şimdi istediklerini aç; kalanını sonra panelden bağlayabilirsin. Hiçbirini açmazsan da kurulum biter. Kart açmak bir şey kaydetmez ya da test etmez. “Erişim anahtarı” bir servise girmene yarayan parola gibi bir şeydir; kimseyle paylaşma.',
        'Turn on only what you want now; you can connect the rest later in the panel. You can finish without turning any on. Opening a card saves and tests nothing. An “access key” works like a password for a service; do not share it.',
      )}
      actions={asking ? (
        <div className="k-setup-ask" role="group" aria-label={L('Kaydedilmemiş kaynak', 'Unsaved source')}>
          <p role="status" className="k-setup-hint" data-testid="sources-unsaved">
            {unsaved.length === 1
              ? L(`${names} kaynağını açtın ama kaydetmedin. Kaydedip devam mı edelim, yoksa atlayalım mı?`, `You opened ${names} but didn't save it. Save and continue, or skip it?`)
              : L(`${names} kaynaklarını açtın ama kaydetmedin. Kaydedip devam mı edelim, yoksa atlayalım mı?`, `You opened ${names} but didn't save them. Save and continue, or skip them?`)}
          </p>
          <button type="button" className="k-btn k-setup-primary" onClick={() => void saveAndContinue()} disabled={saving}>{L('Kaydet ve devam et', 'Save and continue')}</button>
          <button type="button" className="k-btn" onClick={() => onNext(enabledKeys)} disabled={saving}>{L('Atla', 'Skip')}</button>
        </div>
      ) : (
        <button type="button" className="k-btn k-setup-primary" onClick={next} disabled={!loaded && !error}>
          {enabledKeys.length || unsaved.length ? L('Devam', 'Continue') : L('Atla, sonra panelden bağlarım', 'Skip, I’ll connect them in the panel later')}
        </button>
      )}
    >
      {!loaded && !error && <Spinner label={L('Kaynaklar yükleniyor…', 'Loading sources…')} />}
      {error != null && (
        <Notice tone="error">
          {describeSetupError(error)} <button type="button" className="k-setup-linkbtn" onClick={() => setTick((n) => n + 1)}>{L('Yeniden dene', 'Try again')}</button>
        </Notice>
      )}
      {loaded && localOnly && (
        <>
          <Notice tone="info" title={L('Hesap kaynakları VDS’te', 'Account sources live on your server (VPS/VDS)')}>
            <p>{L('Last.fm, Trakt gibi hesap kaynaklarını VDS panelinde açarsın. Burada yalnız bu bilgisayardaki kaynaklar var.', 'You turn on account sources like Last.fm and Trakt on your server’s panel. Only the sources on this computer are listed here.')}</p>
            <p>{L('ActivityWatch kullanıyorsan: VDS panelinde Senkron sayfasında “ActivityWatch izni”ni çalıştır; yoksa VDS bu bilgisayarın ActivityWatch verisini grupla paylaşmaz.', 'If you use ActivityWatch: on the Sync page of your server’s panel run “ActivityWatch permission”; otherwise your server will not share this computer’s ActivityWatch data with the group.')}</p>
          </Notice>
          <div className="k-setup-fieldset" data-testid="sources-common">{defs.map(card)}</div>
        </>
      )}
      {loaded && !localOnly && (
        <>
          <div className="k-setup-fieldset" data-testid="sources-common">
            {common.map(card)}
          </div>
          <More summary={L('Daha fazla kaynak', 'More sources')} open={moreOpen} onToggle={setMoreOpen}>
            {GROUP_ORDER.map((group) => {
              const items = rest.filter((d) => d.group === group);
              if (!items.length) return null;
              return (
                <div key={group} className="k-setup-fieldset" data-source={group}>
                  <h3 className="k-setup-group">{SOURCES[group].label}</h3>
                  {items.map(card)}
                </div>
              );
            })}
          </More>
        </>
      )}
    </Frame>
  );
}
