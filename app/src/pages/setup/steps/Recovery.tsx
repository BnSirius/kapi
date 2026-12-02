import { Copy, KeyRound } from 'lucide-react';
import { useEffect, useRef, useState, type FormEvent } from 'react';
import { putWizard } from '../../../api/setup';
import { L } from '../../../lib/i18n';
import { describeSetupError } from '../errors';
import { CONFIRM_CHARS, confirmsKey } from '../recovery';
import { Field, Frame, Notice, Spinner } from '../ui';

/**
 * 3. Kurtarma anahtarı: yalnız bir kez gösterilir. Kullanıcı son `CONFIRM_CHARS` karakterini yazarak kaydettiğini
 * doğrular (S4 b); doğrulanınca `recovery_ack` sunucuya yazılır ve anahtar bellekten silinir (`onAcknowledged`).
 * `renewed`: pencere kapanınca onaylanmamış anahtar yenilendi (S3 b), eski anahtar artık geçersiz.
 */
export function Recovery({ recoveryKey, renewed, onAcknowledged, onError }: {
  recoveryKey: string;
  renewed: boolean;
  onAcknowledged: () => void;
  onError: (e: unknown) => boolean;
}) {
  const [typed, setTyped] = useState('');
  const [wrong, setWrong] = useState(false);
  const [copied, setCopied] = useState<'ok' | 'manual' | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const box = useRef<HTMLTextAreaElement>(null);

  // Sayfa kapanırken yarım kalan anahtarı kaybetmemek için uyarı (WebKitGTK'da davranışı gerçek masaüstünde doğrulanır).
  useEffect(() => {
    const guard = (e: BeforeUnloadEvent) => { e.preventDefault(); };
    window.addEventListener('beforeunload', guard);
    return () => window.removeEventListener('beforeunload', guard);
  }, []);

  async function copy() {
    try {
      await navigator.clipboard.writeText(recoveryKey);
      setCopied('ok');
    } catch {
      box.current?.focus();
      box.current?.select();
      setCopied('manual');
    }
  }

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (busy) return;
    if (!confirmsKey(recoveryKey, typed)) {
      setWrong(true);
      return;
    }
    setWrong(false);
    setBusy(true);
    setError(null);
    try {
      await putWizard({ recovery_ack: true, step: 'device_key' });
      setTyped('');
      onAcknowledged();
    } catch (err) {
      if (!onError(err)) setError(describeSetupError(err));
      setBusy(false);
    }
  }

  return (
    <Frame
      title={L('Kurtarma anahtarın', 'Your recovery key')}
      lead={L(
        'Bu anahtar yalnız şimdi gösterilir; kapi onu saklamaz ve geri getiremez. Parolanı unutursan verine dönmenin tek yolu budur. Parola yöneticine ya da kâğıda kaydet.',
        'This key is shown only now; kapi does not keep it and cannot show it again. If you forget your password it is the only way back to your data. Save it in a password manager or on paper.',
      )}
    >
      {renewed && (
        <Notice tone="warn" title={L('Anahtar yenilendi', 'The key was renewed')}>
          {L('Önceki kurtarma anahtarını hiç görmediğin için yenisini ürettik. Eskisi artık çalışmaz; yalnız aşağıdakini kaydet.', 'You never saw the previous recovery key, so we made a new one. The old one no longer works; save only the one below.')}
        </Notice>
      )}
      <div className="k-setup-form">
        <Field id="k-setup-key" label={L('Kurtarma anahtarı', 'Recovery key')}>
          <textarea id="k-setup-key" ref={box} className="k-setup-key" readOnly rows={3} spellCheck={false} autoComplete="off" value={recoveryKey} onFocus={(e) => e.currentTarget.select()} />
        </Field>
        <div className="k-setup-actions">
          <button type="button" className="k-btn" onClick={copy}><Copy size={15} aria-hidden="true" />{L('Kopyala', 'Copy')}</button>
          {copied === 'ok' && <span role="status" className="k-setup-hint">{L('Kopyalandı.', 'Copied.')}</span>}
          {copied === 'manual' && <span role="status" className="k-setup-hint">{L('Kopyalanamadı; seçili anahtarı elle kopyala.', 'Could not copy; copy the selected key by hand.')}</span>}
        </div>
      </div>
      <form className="k-setup-form" onSubmit={submit} noValidate>
        <Field
          id="k-setup-confirm"
          label={L(`Kaydettiğini doğrula: anahtarın son ${CONFIRM_CHARS} karakterini yaz`, `Confirm you saved it: type the last ${CONFIRM_CHARS} characters of the key`)}
          hint={L('Tireler ve büyük/küçük harf fark etmez.', 'Dashes and letter case do not matter.')}
          error={wrong && L('Yazdığın karakterler anahtarın sonuyla eşleşmiyor. Kaydettiğin anahtara bakıp yeniden yaz.', 'What you typed does not match the end of the key. Check your saved copy and type it again.')}
        >
          <input id="k-setup-confirm" className="k-setup-input" type="text" autoComplete="off" spellCheck={false} maxLength={16} value={typed} onChange={(e) => { setTyped(e.target.value); setWrong(false); }} disabled={busy} />
        </Field>
        {error && <Notice tone="error">{error}</Notice>}
        <div className="k-setup-actions">
          <button type="submit" className="k-btn k-setup-primary" disabled={busy || typed.trim() === ''}>
            <KeyRound size={15} aria-hidden="true" />{L('Kaydettim, devam', 'I saved it, continue')}
          </button>
          {busy && <Spinner label={L('Kaydediliyor…', 'Saving…')} />}
        </div>
      </form>
    </Frame>
  );
}
