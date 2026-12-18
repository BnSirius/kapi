import { Check, ExternalLink } from 'lucide-react';
import { useEffect, useId, useRef, useState } from 'react';
import { isAbort, isApiError } from '../../../api/errors';
import {
  getMediaConfig, getTraktAuth, putMediaConfig, putSource, startTraktAuth, testSource, testTmdb,
  type TraktDeviceCode,
} from '../../../api/setup';
import { L } from '../../../lib/i18n';
import { SOURCES } from '../../../lib/sources';
import { describeSetupError, isSessionLost } from '../errors';
import { fieldErrors, saveBody, testBody, type SourceDef, type Values } from '../sourceCatalog';
import { fieldInvalidText, reasonText, testText } from '../sourceText';
import { setupTiming } from '../timing';
import { CopyLine, Field, More, Notice, Spinner } from '../ui';

/** Trakt'ın cihaz akışı yalnız bu iki adresi kullanır (docs/TRAKT.md); başkası bağlantı olarak gösterilmez. */
const TRAKT_URLS = ['https://auth.trakt.tv/activate', 'https://trakt.tv/activate'];

type Msg = { tone: 'ok' | 'error' | 'info' | 'warn'; text: string };

export interface SourceCardProps {
  def: SourceDef;
  /** Kart açık (kullanıcı "ayarla" dedi). */
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** Kaynak sunucuda zaten açık mı (devam eden kurulumda ya da bu oturumda kaydedilmiş)? */
  enabled: boolean;
  onEnabled: (enabled: boolean) => void;
  /** Başka bir müzik kaynağı sunucuda açık: kaydederken `replace_music_source` gönderilir. */
  otherMusicEnabled: boolean;
  /** Ortam ipucu: program kurulu görünüyor mu (`null`: bilinmiyor). */
  installedHint: boolean | null;
  /** 401/403 (oturum kaybı) gibi kartın kendi anlatamayacağı hatalar üst bileşene gider. */
  onError: (e: unknown) => boolean;
  /** Üst bileşen "kaydedip devam" için kartın kaydet işlevini buradan çağırır (`true`: kaydedildi ve ek adım beklemiyor). */
  saveRegistry?: { current: Record<string, () => Promise<boolean>> };
}

export function SourceCard({ def, open, onOpenChange, enabled, onEnabled, otherMusicEnabled, installedHint, onError, saveRegistry }: SourceCardProps) {
  const uid = useId();
  const [values, setValues] = useState<Values>({});
  const [histId, setHistId] = useState(def.history?.[0]?.id ?? '');
  const [busy, setBusy] = useState<null | 'test' | 'save' | 'off'>(null);
  const [msg, setMsg] = useState<Msg | null>(null);
  const [touched, setTouched] = useState(false);
  const [device, setDevice] = useState<TraktDeviceCode | null>(null);
  const [auth, setAuth] = useState<'pending' | 'connected' | 'expired' | null>(null);
  /** Trakt: ayarlar kaydedildi ama cihaz kodu alınamadı; kart "Açık" demek yerine hesabın bağlanmadığını söyler. */
  const [linkFailed, setLinkFailed] = useState(false);
  const [advancedOpen, setAdvancedOpen] = useState(false);
  const alive = useRef(true);
  useEffect(() => () => { alive.current = false; }, []);

  const meta = SOURCES[def.group];
  const history = def.history?.find((h) => h.id === histId);
  const bad = fieldErrors(def, values);
  // Kayıtlı bir kaynakta boş bırakılan sır alanı "mevcut değeri koru" demektir.
  const blocking = enabled ? bad.filter((n) => (values[n] ?? '').trim() !== '') : bad;
  const set = (name: string, v: string) => setValues((cur) => ({ ...cur, [name]: v }));
  const clearSecrets = () => setValues((cur) => Object.fromEntries(Object.entries(cur).filter(([k]) => def.fields.find((f) => f.name === k)?.kind !== 'secret')));

  // Trakt: onay yoklaması (kart kalkınca ya da kod değişince durur).
  useEffect(() => {
    if (!device || auth === 'connected' || auth === 'expired') return;
    const ctl = new AbortController();
    const expires = Date.now() + device.expires_in * 1000;
    const timer = setInterval(() => {
      getTraktAuth({ signal: ctl.signal })
        .then((s) => {
          if (!alive.current) return;
          if (s.state === 'connected') { setAuth('connected'); setMsg({ tone: 'ok', text: L('Trakt hesabın bağlandı.', 'Your Trakt account is connected.') }); }
          else if (s.state === 'expired' || Date.now() > expires) { setAuth('expired'); setMsg({ tone: 'warn', text: s.reason ? reasonText(s.reason) : L('Kodun süresi doldu; yeniden bağlan.', 'The code expired; connect again.') }); }
        })
        .catch((e: unknown) => { if (!isAbort(e) && alive.current) onError(e); });
    }, setupTiming.traktPollMs);
    return () => { clearInterval(timer); ctl.abort(); };
  }, [device, auth, onError]);

  /** Hatayı kullanıcı metnine çevirir; oturum kaybı gibi kartın anlatamayacağı hata için `null` (üst bileşene gider). */
  function messageFor(e: unknown): string | null {
    if (isSessionLost(e)) { onError(e); return null; }
    if (isApiError(e) && e.status === 404) return L('Bu kaynak bu kurulumda kullanılamıyor.', 'This source is not available in this setup.');
    if (isApiError(e) && e.status === 400) {
      // Trakt kodları (TRAKT_INVALID_CLIENT, TRAKT_UNAVAILABLE, TRAKT_RATE_LIMITED …) kaynak nedeni metinlerine eşlenir.
      if (e.code.startsWith('TRAKT_')) return reasonText(e.code.toLowerCase());
      if (e.code === 'FIELD_INVALID') {
        return fieldInvalidText(e) ?? L('Alanlardan biri kabul edilmedi; değerleri kontrol et.', 'One of the fields was not accepted; check the values.');
      }
      return L('Alanlardan biri kabul edilmedi; değerleri kontrol et.', 'One of the fields was not accepted; check the values.');
    }
    return describeSetupError(e, { action: 'source' });
  }

  function fail(e: unknown) {
    const text = messageFor(e);
    if (text) setMsg({ tone: 'error', text });
  }

  async function runTest() {
    if (busy) return;
    setBusy('test');
    setMsg(null);
    try {
      if (def.kind === 'tmdb') {
        const r = await testTmdb();
        setMsg(r.ok ? { tone: 'ok', text: L('TMDB çalışıyor.', 'TMDB is working.') } : { tone: 'error', text: reasonText(r.reason ?? 'unavailable') });
      } else {
        const r = await testSource(def.key, testBody(def, values));
        setMsg({ tone: r.ok ? 'ok' : 'error', text: testText(def.key, r) });
      }
    } catch (e) {
      fail(e);
    } finally {
      if (alive.current) setBusy(null);
    }
  }

  async function save(): Promise<boolean> {
    if (busy) return false;
    setTouched(true);
    if (blocking.length) return false;
    setBusy('save');
    setMsg(null);
    try {
      if (def.kind === 'tmdb') {
        const cur = await getMediaConfig();
        const token = (values.tmdb_token ?? '').trim();
        await putMediaConfig({ tmdb_enabled: true, ...(token ? { tmdb_token: token } : {}), music_enabled: cur.music_enabled, user_agent: cur.user_agent, auto_enabled: cur.auto_enabled });
        onEnabled(true);
        clearSecrets();
        setMsg({ tone: 'ok', text: L('Kaydedildi. İstersen “Bağlantıyı dene” ile kontrol et.', 'Saved. You can check it with “Test connection”.') });
        return true;
      }
      await putSource(def.key, saveBody(def, values, history, def.music === true && otherMusicEnabled));
      onEnabled(true);
      clearSecrets();
      setLinkFailed(false);
      if (def.device) {
        let code: TraktDeviceCode;
        try {
          code = await startTraktAuth();
        } catch (e) {
          // Ayarlar yazıldı ama onay kodu alınamadı: "Açık" diye göstermeyiz, hesabın bağlı olmadığını söyleriz.
          const text = messageFor(e);
          if (text && alive.current) {
            setLinkFailed(true);
            setMsg({ tone: 'warn', text: L(`Client ID kaydedildi ama Trakt hesabın bağlanamadı: ${text} “Kaydet ve bağlan”a yeniden basarak dene.`, `The Client ID was saved but your Trakt account could not be connected: ${text} Press “Save and connect” to try again.`) });
          }
          return false;
        }
        if (!alive.current) return false;
        setDevice(code);
        setAuth('pending');
        setMsg({ tone: 'info', text: L('Kaydedildi. Aşağıdaki kodu Trakt’ta onayla.', 'Saved. Approve the code below on Trakt.') });
        return false; // onay beklenir; sihirbaz bu kartta kalır
      } else {
        setMsg({ tone: 'ok', text: def.check ? L('Kaydedildi ve açıldı.', 'Saved and turned on.') : L('Kaydedildi ve açıldı. İstersen bağlantıyı dene.', 'Saved and turned on. You can test the connection.') });
      }
      return true;
    } catch (e) {
      fail(e);
      return false;
    } finally {
      if (alive.current) setBusy(null);
    }
  }

  // Kaydet işlevinin güncel sürümü üst bileşene açılır.
  useEffect(() => {
    const reg = saveRegistry;
    if (!reg) return;
    reg.current[def.key] = save;
    return () => { delete reg.current[def.key]; };
  });

  async function turnOff() {
    setBusy('off');
    setMsg(null);
    try {
      if (def.kind === 'tmdb') {
        const cur = await getMediaConfig();
        await putMediaConfig({ tmdb_enabled: false, music_enabled: cur.music_enabled, user_agent: cur.user_agent, auto_enabled: cur.auto_enabled });
      } else {
        await putSource(def.key, { enabled: false });
      }
      onEnabled(false);
      setLinkFailed(false);
      setDevice(null);
      setAuth(null);
      onOpenChange(false);
    } catch (e) {
      fail(e);
    } finally {
      if (alive.current) setBusy(null);
    }
  }

  function toggle(on: boolean) {
    if (on) return onOpenChange(true);
    if (enabled) void turnOff();
    else onOpenChange(false);
  }

  const renderField = (f: SourceDef['fields'][number]) => {
    const id = `${uid}-${f.name}`;
    const invalid = touched && blocking.includes(f.name);
    return (
      <Field key={f.name} id={id} label={f.label} hint={f.hint} error={invalid && ((values[f.name] ?? '').trim() === '' ? L('Bu alan zorunlu.', 'This field is required.') : L('Biçim geçerli değil.', 'The format is not valid.'))}>
        <input
          id={id} className="k-setup-input" type={f.kind === 'secret' ? 'password' : f.kind === 'url' ? 'url' : 'text'}
          autoComplete={f.kind === 'secret' ? 'new-password' : 'off'} spellCheck={false} maxLength={f.maxLength} placeholder={enabled && f.kind === 'secret' ? L('kayıtlı', 'saved') : f.placeholder}
          value={values[f.name] ?? ''} onChange={(e) => set(f.name, e.target.value)} disabled={busy !== null} aria-invalid={invalid || undefined}
        />
      </Field>
    );
  };

  const showBody = open || enabled;
  const hasTest = def.kind === 'tmdb' ? enabled : true;
  const Icon = meta.icon;
  const trakt = def.device && device;
  return (
    <div className="k-setup-src" data-open={showBody} data-source={def.group} data-testid={`src-${def.key}`}>
      <div className="k-setup-src__head">
        <div>
          <p className="k-setup-src__name">
            <span className="k-setup-src__icon" aria-hidden="true"><Icon size={16} /></span>
            {def.title}
            {enabled && (def.device && linkFailed
              ? <span className="k-setup-badge" data-tone="warn">{L('Hesap bağlanmadı', 'Account not connected')}</span>
              : <span className="k-setup-badge" data-tone="ok">{L('Açık', 'On')}</span>)}
            {def.needsServer && <span className="k-setup-badge" data-tone="warn">{L('Kendi sunucun gerekir', 'Needs your own server')}</span>}
            {def.check && installedHint !== null && (
              <span className="k-setup-badge" data-tone={installedHint ? 'ok' : 'warn'}>{installedHint ? L('kurulu görünüyor', 'seems installed') : L('kurulu görünmüyor', 'does not seem installed')}</span>
            )}
          </p>
          <p className="k-setup-src__blurb">{def.blurb}</p>
        </div>
        <label className="k-switch">
          <input type="checkbox" role="switch" checked={showBody} disabled={busy !== null} onChange={(e) => toggle(e.target.checked)} aria-label={L(`${def.title}: ayarla`, `${def.title}: set up`)} />
          <span className="k-switch__track" aria-hidden="true" />
          <span aria-hidden="true">{L('Ayarla', 'Set up')}</span>
        </label>
      </div>
      {showBody && (
        <div className="k-setup-src__body">
          {def.music && (
            <p className="k-setup-hint">{L('Müzik kaynaklarından yalnız biri açık olabilir; bunu açarsan açık olan diğeri kapanır (verisi silinmez).', 'Only one music source can be on at a time; turning this on turns the other off (its data is kept).')}</p>
          )}
          {def.check && installedHint === false && (
            <Notice tone="info">
              {def.check === 'activitywatch'
                ? L('ActivityWatch kurulu görünmüyor. Kurup çalıştırdıktan sonra “Denetle”yi kullanabilirsin; bu olmadan Kullanım bölümü boş kalır, kurulumu engellemez. (Wayland’da pencere izleyici için awatcher gerekebilir.)', 'ActivityWatch does not seem to be installed. Once installed and running, use “Check”; without it the Usage section stays empty, setup is not blocked. (On Wayland a window watcher may need awatcher.)')
                : L('Super Productivity kurulu görünmüyor. Olmadan da devam edebilirsin; Çalışma bölümü boş kalır.', 'Super Productivity does not seem to be installed. You can continue without it; the Work section stays empty.')}
            </Notice>
          )}
          {def.help && (
            <More summary={L('Nereden alırım?', 'Where do I get it?')}>
              <ol className="k-setup-steplist">{def.help.steps.map((t) => <li key={t}>{t}</li>)}</ol>
              {def.help.copy && <CopyLine text={def.help.copy.value} label={def.help.copy.label} />}
              <a className="k-btn" href={def.help.url} target="_blank" rel="noopener noreferrer"><ExternalLink size={15} aria-hidden="true" />{def.help.linkLabel}</a>
            </More>
          )}
          {def.fields.filter((f) => !f.advanced).map(renderField)}
          {def.fields.some((f) => f.advanced) && (
            <More summary={L('Gelişmiş (isteğe bağlı)', 'Advanced (optional)')} open={advancedOpen || bad.some((n) => def.fields.find((f) => f.name === n)?.advanced)} onToggle={setAdvancedOpen}>
              {def.fields.filter((f) => f.advanced).map(renderField)}
            </More>
          )}
          {def.history && !enabled && (
            <fieldset className="k-setup-radios">
              <legend>{L('Eski kayıtlar da gelsin mi?', 'Bring in older records too?')}</legend>
              {def.history.map((h) => (
                <label key={h.id} className="k-setup-radio">
                  <input type="radio" name={`${uid}-hist`} checked={histId === h.id} onChange={() => setHistId(h.id)} disabled={busy !== null} />
                  {h.label}
                </label>
              ))}
            </fieldset>
          )}
          {trakt && (
            <div className="k-setup-fieldset" data-testid="trakt-device">
              <p className="k-setup-hint">{L('Kodu, Trakt uygulamasını oluşturduğun hesapla gir.', 'Enter the code with the account that created the Trakt app.')}</p>
              <output className="k-setup-code" aria-label={L('Trakt onay kodu', 'Trakt approval code')}>{device.user_code}</output>
              {TRAKT_URLS.includes(device.verification_url) && (
                <a className="k-btn" href={device.verification_url} target="_blank" rel="noopener noreferrer"><ExternalLink size={15} aria-hidden="true" />{L('Trakt onay sayfasını aç', 'Open the Trakt approval page')}</a>
              )}
              {auth === 'pending' && <Spinner label={L('Onay bekleniyor…', 'Waiting for approval…')} />}
            </div>
          )}
          {msg && <Notice tone={msg.tone === 'ok' ? 'ok' : msg.tone}>{msg.text}</Notice>}
          <div className="k-setup-actions">
            <button type="button" className="k-btn k-setup-primary" onClick={save} disabled={busy !== null}>
              <Check size={15} aria-hidden="true" />
              {def.device ? L('Kaydet ve bağlan', 'Save and connect') : enabled ? L('Yeniden kaydet', 'Save again') : L('Kaydet ve aç', 'Save and turn on')}
            </button>
            {hasTest && (
              <button type="button" className="k-btn" onClick={runTest} disabled={busy !== null}>
                {def.check ? L('Denetle', 'Check') : L('Bağlantıyı dene', 'Test connection')}
              </button>
            )}
            {busy && <Spinner label={busy === 'test' ? L('Deneniyor…', 'Testing…') : L('Kaydediliyor…', 'Saving…')} />}
          </div>
        </div>
      )}
    </div>
  );
}
