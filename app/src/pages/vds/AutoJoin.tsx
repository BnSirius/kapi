// K59 (Ö10): tek bağlantı koduyla VDS'ye otomatik bağlanma. Kod `POST /v1/sync/join {connect}` ile gider (istek VDS'ye kendiliğinden
// iletilir), sonra `POST /v1/sync/join-step` birkaç saniyede bir yoklanır: `waiting` → sahibin VDS panelinde onayı beklenir,
// `done` → bağlandı (HTTPS hedefi kuruldu), `failed` + kod → anlaşılır metin ve yeniden deneme. VDS'ye ulaşılamazsa (503) yoklama
// kendiliğinden sürer: ardışık 503'te aralık artar (pollMs × 2, 4, 10 → 3 sn'lik varsayılanda 6, 12, 30 sn; başarılı yanıtta normale döner) ve
// davetin ömrü (10 dk, API-SOZLESMESI §5.7a) dolunca yoklama durur, kullanıcı "Yeniden dene" ile baştan başlatır. Bileşen kapanınca ya da iptalde yoklama durur (zamanlayıcı + istek iptali).
import { useCallback, useEffect, useRef, useState, type FormEvent } from 'react';
import { isAbort, isVdsUnavailable } from '../../api/errors';
import { joinVdsConnect, stepVdsJoin, type JoinStarted, type PushTarget } from '../../api/setup';
import { L } from '../../lib/i18n';
import { Field, Notice, Spinner } from '../setup/ui';
import './vds.css';
import { isGateCancelled, noGuard, type Guard } from './gate';
import { fingerprintNames, groupFingerprint, joinFailText, joinStartErrorText, panelNames, retryInText, vdsErrorText } from './vdsText';

/** Yoklama aralığı (ms). */
export const JOIN_POLL_MS = 3000;
/** Davetin ömrü (ms): API-SOZLESMESI §5.7a "davetin 10 dakikalık ömrü". VDS'ye bu kadar süre ulaşılamazsa yoklama durur. */
export const JOIN_LIMIT_MS = 10 * 60 * 1000;
/** Ardışık 503'te `pollMs` çarpanları (3 sn'de 6, 12, 30 sn); sonuncusu tavandır. */
const BACKOFF = [2, 4, 10] as const;

export interface AutoJoinProps {
  guard?: Guard;
  /** Yoklama aralığı; yalnız testler için. */
  pollMs?: number;
  /** Bağlandı: `done` yanıtındaki HTTPS hedefi (yoksa null). */
  onDone: (push: PushTarget | null) => void;
  /** Eski elle yapıştırma yolunu aç. */
  onAdvanced: () => void;
}

type Phase = 'enter' | 'waiting';
interface Retry { attempt: number; at: number }

export function AutoJoin({ guard = noGuard, pollMs = JOIN_POLL_MS, onDone, onAdvanced }: AutoJoinProps) {
  const [phase, setPhase] = useState<Phase>('enter');
  const [code, setCode] = useState('');
  const [name, setName] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [started, setStarted] = useState<JoinStarted | null>(null);
  const [retry, setRetry] = useState<Retry | null>(null);
  const [stalled, setStalled] = useState(false);
  const [run, setRun] = useState(0);
  const [now, setNow] = useState(() => Date.now());
  const doneRef = useRef(onDone);
  doneRef.current = onDone;
  const guardRef = useRef(guard);
  guardRef.current = guard;

  // Yoklama: yalnız `waiting` iken. Temizlikte zamanlayıcı silinir ve uçuştaki istek iptal edilir (sızıntı yok).
  useEffect(() => {
    if (phase !== 'waiting') return;
    const ac = new AbortController();
    let timer: ReturnType<typeof setTimeout> | undefined;
    const startedAt = Date.now();
    let fails = 0;
    setStalled(false);
    setRetry(null);
    const fail = (msg: string) => {
      setError(msg);
      setRetry(null);
      setStarted(null);
      setPhase('enter');
    };
    const tick = async () => {
      try {
        const r = await guardRef.current(() => stepVdsJoin({ signal: ac.signal }));
        if (ac.signal.aborted) return;
        fails = 0;
        setRetry(null);
        if (r.state === 'done') return doneRef.current(r.push ?? null);
        if (r.state === 'failed') return fail(joinFailText(r.code));
      } catch (e) {
        if (ac.signal.aborted || isAbort(e)) return;
        if (isGateCancelled(e)) return fail(L('Parola girilmedi; bağlantı yarıda bırakıldı. Yeniden dene.', 'No password was entered; the connection was left unfinished. Try again.'));
        if (!isVdsUnavailable(e)) return fail(vdsErrorText(e));
        fails += 1;
        const delay = pollMs * BACKOFF[Math.min(fails, BACKOFF.length) - 1]!;
        const t = Date.now();
        if (t + delay - startedAt >= JOIN_LIMIT_MS) {
          setRetry(null);
          return setStalled(true);
        }
        setNow(t);
        setRetry({ attempt: fails, at: t + delay });
        timer = setTimeout(() => void tick(), delay);
        return;
      }
      timer = setTimeout(() => void tick(), pollMs);
    };
    void tick();
    return () => {
      ac.abort();
      if (timer !== undefined) clearTimeout(timer);
    };
  }, [phase, pollMs, run]);

  // Geri sayım: yalnız yeniden deneme beklenirken saniyede bir tazelenir.
  const retryAt = retry?.at;
  useEffect(() => {
    if (retryAt === undefined) return;
    const id = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(id);
  }, [retryAt]);

  const submit = (e: FormEvent) => {
    e.preventDefault();
    const connect = code.trim();
    if (!connect || busy) return setError(connect ? null : L('Bağlantı kodunu yapıştır.', 'Paste the connection code.'));
    setBusy(true);
    setError(null);
    void (async () => {
      try {
        const r = await guard(() => joinVdsConnect(connect, name.trim() || undefined));
        setStarted(r);
        setCode('');
        setRetry(null);
        setStalled(false);
        setPhase('waiting');
      } catch (err) {
        if (!isGateCancelled(err)) setError(joinStartErrorText(err));
      } finally {
        setBusy(false);
      }
    })();
  };

  const cancel = useCallback(() => {
    setPhase('enter');
    setStarted(null);
    setRetry(null);
    setStalled(false);
    setError(null);
  }, []);

  const again = () => {
    setStalled(false);
    setRun((n) => n + 1);
  };

  if (phase === 'waiting') {
    return (
      <div className="k-vds-auto" data-phase="waiting">
        <Notice tone="info" title={L('VDS panelinde onayla', 'Approve on your server’s panel')}>
          {L(`İstek VDS’ye gitti. VDS panelinde (Senkron sayfasındaki “${panelNames.section()}” bölümünde) bu bilgisayarın isteği görünecek. Panelde yazan “${fingerprintNames.device()}” ile “${fingerprintNames.server()}” aşağıdakilerle aynıysa “${panelNames.approve()}”ya bas. Aynı değilse onaylama ve buradan vazgeç.`, `The request was sent to your server. This computer’s request will appear on your server’s panel (in the “${panelNames.section()}” section of the Sync page). If the “${fingerprintNames.device()}” and “${fingerprintNames.server()}” shown there match the ones below, press “${panelNames.approve()}”. If they differ, do not approve and cancel here.`)}
        </Notice>
        {started && (
          <>
            <dl className="k-vds-grid">
              <dt>{fingerprintNames.device()}</dt>
              <dd className="k-vds-fp">{groupFingerprint(started.sign_fingerprint)}</dd>
              <dt>{fingerprintNames.server()}</dt>
              <dd className="k-vds-fp">{groupFingerprint(started.owner_fingerprint)}</dd>
            </dl>
            <details className="k-vds-tech">
              <summary>{L('Gelişmiş: teknik ayrıntılar', 'Advanced: technical details')}</summary>
              <p className="k-setup-hint">{L('Karşılaştırman gereken yalnız yukarıdaki iki değerdir: anahtar anlaşması anahtarı bilgisayarın imzasıyla bağlıdır, bu yüzden imza parmak izi onay için yeter.', 'Only the two values above need comparing: the key agreement key is bound by the computer’s signature, so the signing fingerprint is enough for approval.')}</p>
              <dl className="k-vds-grid">
                <dt>{L('Anahtar anlaşması parmak izi', 'Key agreement fingerprint')}</dt>
                <dd className="k-vds-fp">{groupFingerprint(started.kx_fingerprint)}</dd>
              </dl>
            </details>
          </>
        )}
        <div aria-live="polite">
          {retry && (
            <Notice tone="warn">
              <span>{L('VDS’ye ulaşılamıyor, yeniden deneniyor…', 'Cannot reach your server, retrying…')}</span>{' '}
              <span>{retryInText(Math.max(0, Math.ceil((retry.at - now) / 1000)), retry.attempt)}</span>
            </Notice>
          )}
          {stalled && <Notice tone="warn">{L('VDS’ye uzun süredir ulaşılamıyor; VDS’nin çalıştığını kontrol et, sonra yeniden dene.', 'Your server has been unreachable for a long time; check that your server is running, then try again.')}</Notice>}
        </div>
        <div className="k-setup-actions">
          {stalled
            ? <button type="button" className="k-btn k-setup-primary" onClick={again}>{L('Yeniden dene', 'Try again')}</button>
            : !retry && <Spinner label={L('Onay bekleniyor…', 'Waiting for approval…')} />}
          <button type="button" className="k-setup-linkbtn" onClick={cancel}>{L('Vazgeç', 'Cancel')}</button>
        </div>
      </div>
    );
  }

  return (
    <form className="k-setup-form k-vds-auto" onSubmit={submit} noValidate>
      <p className="k-setup-hint">{L(`VDS panelini aç, Senkron sayfasındaki (kurulum sihirbazında 5. adım) “${panelNames.section()}” bölümünde “${panelNames.create()}”a bas ve çıkan kodu buraya yapıştır. Gerisi kendiliğinden olur; sonunda panelde “${fingerprintNames.device()}” ile “${fingerprintNames.server()}” değerlerini buradakilerle karşılaştırıp “${panelNames.approve()}”ya basarsın.`, `Open your server’s panel, and in the “${panelNames.section()}” section of the Sync page (step 5 of the setup wizard) press “${panelNames.create()}” and paste the code here. The rest happens by itself; at the end you compare the “${fingerprintNames.device()}” and “${fingerprintNames.server()}” on the panel with the ones here and press “${panelNames.approve()}”.`)}</p>
      <Field id="k-vds-connect" label={L('Bağlantı kodu', 'Connection code')} hint={L('Gizli bir kod içerir ve kısa süre geçerlidir; kimseyle paylaşma.', 'It contains a secret code and is short-lived; do not share it.')}>
        <textarea id="k-vds-connect" className="k-setup-input k-vds-text" rows={3} value={code} onChange={(e) => setCode(e.target.value)} spellCheck={false} autoComplete="off" disabled={busy} />
      </Field>
      <Field id="k-vds-autoname" label={L('Bu bilgisayarın adı (isteğe bağlı)', 'This computer’s name (optional)')}>
        <input id="k-vds-autoname" className="k-setup-input" value={name} onChange={(e) => setName(e.target.value)} maxLength={48} placeholder={L('Örn. Dizüstü', 'E.g. Laptop')} autoComplete="off" disabled={busy} />
      </Field>
      {error && <Notice tone="error">{error}</Notice>}
      <div className="k-setup-actions">
        <button type="submit" className="k-btn k-setup-primary" disabled={busy}>{L('Kodla bağlan', 'Connect with code')}</button>
        {busy && <Spinner label={L('Bekleniyor…', 'Please wait…')} />}
        <button type="button" className="k-setup-linkbtn" onClick={onAdvanced}>{L('Gelişmiş: elle yapıştır', 'Advanced: paste by hand')}</button>
      </div>
    </form>
  );
}
