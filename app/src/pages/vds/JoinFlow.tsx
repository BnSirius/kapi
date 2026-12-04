// "Bu bilgisayarı VDS'ye bağla" (B kipi) üç adımı + adres. Yeniden kullanılabilir: sayfa parola kapısıyla (`guard`), kurulum sihirbazı
// (parolasız kurulum oturumu) `noGuard` ile çağırır. Klasör sorulmaz. Mesajlar elle taşınır: VDS panelinde (Senkron sayfası) yapılacaklar
// her adımda yazılıdır. Süreç yarım kaldıysa `joining` ile doğru adımdan sürer.
import { useState, type FormEvent } from 'react';
import { confirmVdsJoin, finishVdsJoin, joinVds, setVdsTarget, type JoinStarted, type PushTarget } from '../../api/setup';
import { isApiError } from '../../api/errors';
import { L } from '../../lib/i18n';
import { Field, Notice, Spinner } from '../setup/ui';
import './vds.css';
import { CopyBox } from './CopyBox';
import { isGateCancelled, noGuard, type Guard } from './gate';
import { vdsErrorText } from './vdsText';

export type JoinStep = 'invite' | 'offer' | 'complete' | 'address' | 'done';

export interface JoinFlowProps {
  /** `GET /v1/vds` `joining`: yarım kalan katılım varsa doğru adımdan devam eder. */
  joining?: 'requested' | 'confirmed' | null;
  /** Elle başlangıç adımı (katılım bitmiş ama adres girilmemişse `address`). */
  startAt?: JoinStep;
  /** Yazan her çağrıyı sarar (parola kapısı); varsayılan: doğrudan. */
  guard?: Guard;
  /** Adres kaydedilince (bağlantı kuruldu). */
  onConnected?: (target: PushTarget) => void;
  /** Her adım sonrası durum değişti (sayfa `GET /v1/vds`'yi yeniler). */
  onChanged?: () => void;
  /** Kurulum sihirbazında "ActivityWatch izni" hatırlatması başka yerde gösteriliyorsa kapatılabilir. */
  hideAwReminder?: boolean;
}

const initialStep = (joining: JoinFlowProps['joining'], startAt?: JoinStep): JoinStep =>
  startAt ?? (joining === 'confirmed' ? 'complete' : joining === 'requested' ? 'offer' : 'invite');

export function JoinFlow({ joining = null, startAt, guard = noGuard, onConnected, onChanged, hideAwReminder }: JoinFlowProps) {
  const [step, setStep] = useState<JoinStep>(() => initialStep(joining, startAt));
  const [started, setStarted] = useState<JoinStarted | null>(null);
  const [confirm, setConfirm] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [invite, setInvite] = useState('');
  const [fingerprint, setFingerprint] = useState('');
  const [name, setName] = useState('');
  const [offer, setOffer] = useState('');
  const [complete, setComplete] = useState('');
  const [url, setUrl] = useState('https://');
  const [serverId, setServerId] = useState<string | null>(null);

  async function run(fn: () => Promise<void>) {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      await fn();
      onChanged?.();
    } catch (e) {
      if (!isGateCancelled(e)) {
        setError(vdsErrorText(e));
        if (isApiError(e) && e.code === 'SYNC_PUSH_SERVER') setServerId('');
      }
    } finally {
      setBusy(false);
    }
  }

  const submitInvite = (e: FormEvent) => {
    e.preventDefault();
    if (!invite.trim() || !fingerprint.trim()) return setError(L('Daveti ve parmak izini yaz.', 'Enter the invite and the fingerprint.'));
    void run(async () => {
      const body = { invite: invite.trim(), fingerprint: fingerprint.trim(), ...(name.trim() ? { name: name.trim() } : {}) };
      const r = await guard(() => joinVds(body));
      setStarted(r);
      setInvite('');
      setFingerprint('');
      setStep('offer');
    });
  };
  const submitOffer = (e: FormEvent) => {
    e.preventDefault();
    if (!offer.trim()) return setError(L('Teklifi yapıştır.', 'Paste the offer.'));
    void run(async () => {
      const r = await guard(() => confirmVdsJoin(offer.trim()));
      setConfirm(r.confirm);
      setOffer('');
      setStep('complete');
    });
  };
  const submitComplete = (e: FormEvent) => {
    e.preventDefault();
    if (!complete.trim()) return setError(L('Tamamlama mesajını yapıştır.', 'Paste the completion message.'));
    void run(async () => {
      await guard(() => finishVdsJoin(complete.trim()));
      setComplete('');
      setStep('address');
    });
  };
  const submitAddress = (e: FormEvent) => {
    e.preventDefault();
    const addr = url.trim();
    if (!/^https:\/\/[^/\s]+$/i.test(addr)) return setError(L('Adres https:// ile başlamalı ve yol içermemeli (örnek: https://vds.example.com).', 'The address must start with https:// and have no path (example: https://vds.example.com).'));
    void run(async () => {
      const target = await guard(() => setVdsTarget(addr, serverId?.trim() || undefined));
      setStep('done');
      onConnected?.(target);
    });
  };

  const order: JoinStep[] = ['invite', 'offer', 'complete', 'address'];
  const idx = order.indexOf(step);
  const state = (i: number) => (step === 'done' || i < idx ? 'done' : i === idx ? 'current' : 'todo');
  const err = error && <Notice tone="error">{error}</Notice>;
  const spin = busy && <Spinner label={L('Bekleniyor…', 'Please wait…')} />;

  if (step === 'done') {
    return (
      <Notice tone="ok" title={L('Bağlandın', 'Connected')}>
        <p>{L('Bu bilgisayar VDS’ye bağlandı; veri kısa süre içinde akmaya başlar.', 'This computer is connected to the VDS; data will start flowing shortly.')}</p>
        {!hideAwReminder && (
          <p>{L('Bu bilgisayar ActivityWatch ile veri topluyorsa: VDS panelinde Senkron sayfasında “ActivityWatch izni”ni (ActivityWatch kaynağını ver) çalıştır; yoksa VDS bu bilgisayarın ActivityWatch verisini grupla paylaşmaz.', 'If this computer collects data with ActivityWatch: on the VDS panel’s Sync page run “ActivityWatch permission” (grant the ActivityWatch source); otherwise the VDS will not share this computer’s ActivityWatch data with the group.')}</p>
        )}
      </Notice>
    );
  }

  return (
    <ol className="k-vds-steps">
      <li className="k-vds-step" data-state={state(0)}>
        <h3 className="k-vds-step__title">{L('1 · Daveti gir', '1 · Enter the invite')}</h3>
        {step === 'invite' && (
          <form className="k-setup-form" onSubmit={submitInvite} noValidate>
            <p className="k-setup-hint">{L('VDS panelini aç, Senkron sayfasında “Davet oluştur”a bas. Çıkan daveti ve panelde yazan “sahip parmak izi”ni buraya yaz.', 'Open the VDS panel, go to the Sync page and press “Create invite”. Enter the invite and the “owner fingerprint” shown there.')}</p>
            <Field id="k-vds-invite" label={L('Davet', 'Invite')} hint={L('Gizli bir kod içerir; kimseyle paylaşma.', 'It contains a secret code; do not share it.')}>
              <textarea id="k-vds-invite" className="k-setup-input k-vds-text" rows={3} value={invite} onChange={(e) => setInvite(e.target.value)} spellCheck={false} autoComplete="off" disabled={busy} />
            </Field>
            <Field id="k-vds-fp" label={L('VDS’in parmak izi', 'VDS fingerprint')} hint={L('Panelin ekranından gözle okuyup yaz; davetteki değerle tutmazsa ilerlemez.', 'Read it by eye from the panel screen and type it; if it does not match the invite, nothing proceeds.')}>
              <input id="k-vds-fp" className="k-setup-input" value={fingerprint} onChange={(e) => setFingerprint(e.target.value)} spellCheck={false} autoComplete="off" maxLength={256} disabled={busy} />
            </Field>
            <Field id="k-vds-name" label={L('Bu bilgisayarın adı (isteğe bağlı)', 'This computer’s name (optional)')}>
              <input id="k-vds-name" className="k-setup-input" value={name} onChange={(e) => setName(e.target.value)} maxLength={48} placeholder={L('Örn. Dizüstü', 'E.g. Laptop')} autoComplete="off" disabled={busy} />
            </Field>
            {err}
            <div className="k-setup-actions">
              <button type="submit" className="k-btn k-setup-primary" disabled={busy}>{L('İsteği oluştur', 'Create request')}</button>
              {spin}
            </div>
          </form>
        )}
        {started && (
          <>
            <p className="k-setup-hint">{L('Bu metni VDS panelinde “Yeni cihazın isteğini onayla” alanına yapıştır. Panel iki parmak izi gösterecek: aşağıdakilerle aynıysa “Parmak izi aynı: onayla”ya bas. Panel sana bir “teklif” verecek; onu bir sonraki adıma yapıştır.', 'Paste this text into “Approve the new device’s request” on the VDS panel. It will show two fingerprints: if they match the ones below, press “Fingerprint matches: approve”. The panel gives you an “offer”; paste it in the next step.')}</p>
            <CopyBox text={started.request} label={L('İstek metni', 'Request text')} />
            <dl className="k-vds-grid">
              <dt>{L('Bu bilgisayarın imza parmak izi', 'This computer’s signing fingerprint')}</dt>
              <dd className="k-vds-fp">{started.sign_fingerprint}</dd>
              <dt>{L('Anahtar anlaşması parmak izi', 'Key agreement fingerprint')}</dt>
              <dd className="k-vds-fp">{started.kx_fingerprint}</dd>
            </dl>
          </>
        )}
      </li>

      <li className="k-vds-step" data-state={state(1)}>
        <h3 className="k-vds-step__title">{L('2 · Teklifi yapıştır', '2 · Paste the offer')}</h3>
        {step === 'offer' && (
          <form className="k-setup-form" onSubmit={submitOffer} noValidate>
            {!started && (
              <Notice tone="info">
                {L('Bu bilgisayarın isteği daha önce oluşturulmuş; istek metni burada artık gösterilemiyor. VDS’e zaten verdiysen teklifi yapıştır. Vermediysen ya da teklif gelmediyse baştan başla: VDS’te yeni bir davet oluştur.', 'This computer’s request was already created and the request text cannot be shown again. If you already gave it to the VDS, paste the offer. If not, or no offer came, start over with a new invite on the VDS.')}
                {' '}<button type="button" className="k-setup-linkbtn" onClick={() => { setStep('invite'); setError(null); }}>{L('Baştan başla', 'Start over')}</button>
              </Notice>
            )}
            <Field id="k-vds-offer" label={L('VDS’ten gelen teklif', 'Offer from the VDS')} hint={L('VDS panelinde “Parmak izi aynı: onayla” çıktısı.', 'The output of “Fingerprint matches: approve” on the VDS panel.')}>
              <textarea id="k-vds-offer" className="k-setup-input k-vds-text" rows={3} value={offer} onChange={(e) => setOffer(e.target.value)} spellCheck={false} autoComplete="off" disabled={busy} />
            </Field>
            {err}
            <div className="k-setup-actions">
              <button type="submit" className="k-btn k-setup-primary" disabled={busy}>{L('Onay metnini üret', 'Create the confirmation')}</button>
              {spin}
            </div>
          </form>
        )}
        {confirm && (
          <>
            <p className="k-setup-hint">{L('Bu onay metnini VDS panelinde “Cihazı gruba ekle” alanına yapıştır. Panel bir “tamamlama” mesajı verecek; onu son adıma yapıştır.', 'Paste this confirmation into “Add device to group” on the VDS panel. It gives you a “completion” message; paste it in the last step.')}</p>
            <CopyBox text={confirm} label={L('Onay metni', 'Confirmation text')} />
          </>
        )}
      </li>

      <li className="k-vds-step" data-state={state(2)}>
        <h3 className="k-vds-step__title">{L('3 · Tamamlamayı yapıştır', '3 · Paste the completion')}</h3>
        {step === 'complete' && (
          <form className="k-setup-form" onSubmit={submitComplete} noValidate>
            <Field id="k-vds-complete" label={L('VDS’ten gelen tamamlama', 'Completion from the VDS')} hint={L('VDS panelinde “Cihazı gruba ekle” çıktısı.', 'The output of “Add device to group” on the VDS panel.')}>
              <textarea id="k-vds-complete" className="k-setup-input k-vds-text" rows={3} value={complete} onChange={(e) => setComplete(e.target.value)} spellCheck={false} autoComplete="off" disabled={busy} />
            </Field>
            {err}
            <div className="k-setup-actions">
              <button type="submit" className="k-btn k-setup-primary" disabled={busy}>{L('Katılımı tamamla', 'Finish joining')}</button>
              {spin}
            </div>
          </form>
        )}
      </li>

      <li className="k-vds-step" data-state={state(3)}>
        <h3 className="k-vds-step__title">{L('4 · VDS adresi', '4 · VDS address')}</h3>
        {step === 'address' && (
          <form className="k-setup-form" onSubmit={submitAddress} noValidate>
            <Field id="k-vds-url" label={L('VDS adresi', 'VDS address')} hint={L('VDS’e tarayıcıdan girdiğin adres; https:// ile başlar, sonunda yol olmaz.', 'The address you use for the VDS in the browser; starts with https://, no path at the end.')}>
              <input id="k-vds-url" className="k-setup-input" type="url" value={url} onChange={(e) => setUrl(e.target.value)} spellCheck={false} autoComplete="off" maxLength={256} disabled={busy} />
            </Field>
            {serverId !== null && (
              <Field id="k-vds-server" label={L('VDS’in cihaz kimliği', 'VDS device ID')} hint={L('Adres tek başına yetmedi; VDS panelinde gösterilen sunucu cihaz kimliğini yaz.', 'The address was not enough; enter the server device ID shown on the VDS panel.')}>
                <input id="k-vds-server" className="k-setup-input" value={serverId} onChange={(e) => setServerId(e.target.value)} spellCheck={false} autoComplete="off" maxLength={64} disabled={busy} />
              </Field>
            )}
            {err}
            <div className="k-setup-actions">
              <button type="submit" className="k-btn k-setup-primary" disabled={busy}>{L('Bağlan', 'Connect')}</button>
              {spin}
            </div>
          </form>
        )}
      </li>
    </ol>
  );
}
