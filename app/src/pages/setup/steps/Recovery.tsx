import { Copy, Download, KeyRound, Printer } from 'lucide-react';
import { useEffect, useRef, useState, type FormEvent } from 'react';
import { L } from '../../../lib/i18n';
import { describeSetupError } from '../errors';
import { confirmsKey, recoveryFileText, RECOVERY_FILE_NAME } from '../recovery';
import { Field, Frame, Notice, Spinner } from '../ui';

/**
 * 3. Kurtarma anahtarı: yalnız bir kez gösterilir. Kullanıcı son `CONFIRM_CHARS` karakterini yazarak kaydettiğini
 * doğrular (S4 b); doğrulanınca onay `onAcknowledge` üzerinden kurulum durum modülüne iletilir (sunucuya yazma,
 * bellekten silme ve sonraki adıma geçiş orada yapılır).
 * `renewed`: pencere kapanınca onaylanmamış anahtar yenilendi (S3 b), eski anahtar artık geçersiz.
 */
export function Recovery({ recoveryKey, renewed, onAcknowledge }: {
  recoveryKey: string;
  renewed: boolean;
  /** `true`: onaylandı; `false`: üst düzey hata işlendi; adım-içi hatalar fırlatılır. */
  onAcknowledge: () => Promise<boolean>;
}) {
  const [typed, setTyped] = useState('');
  const [wrong, setWrong] = useState(false);
  const [copied, setCopied] = useState<'ok' | 'manual' | null>(null);
  const [saved, setSaved] = useState(false);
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

  /** Metin dosyası olarak indirir (`<a download>` + Blob: kabuk yalnız çekirdeğin kendi blob adreslerini indirir, indirme bildirimi çıkar). */
  function saveFile() {
    const url = URL.createObjectURL(new Blob([recoveryFileText(recoveryKey)], { type: 'text/plain;charset=utf-8' }));
    const a = document.createElement('a');
    a.href = url;
    a.download = RECOVERY_FILE_NAME;
    a.rel = 'noopener';
    document.body.append(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 10_000);
    setSaved(true);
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
      const ok = await onAcknowledge();
      if (ok) setTyped('');
    } catch (err) {
      setError(describeSetupError(err));
      setBusy(false);
    }
  }

  return (
    <Frame
      title={L('Kurtarma anahtarın', 'Your recovery key')}
      icon={<KeyRound size={24} />}
      hue="books"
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
      <div className="k-setup-form k-setup-keybox">
        <Field id="k-setup-key" label={L('Kurtarma anahtarı', 'Recovery key')}>
          <textarea id="k-setup-key" ref={box} className="k-setup-key" readOnly rows={3} spellCheck={false} autoComplete="off" value={recoveryKey} onFocus={(e) => e.currentTarget.select()} />
        </Field>
        <div className="k-setup-actions k-setup-keyactions">
          <button type="button" className="k-btn" onClick={copy}><Copy size={15} aria-hidden="true" />{L('Kopyala', 'Copy')}</button>
          {copied === 'ok' && <span role="status" className="k-setup-hint">{L('Kopyalandı.', 'Copied.')}</span>}
          <button type="button" className="k-btn" onClick={saveFile}><Download size={15} aria-hidden="true" />{L('Metin dosyası olarak kaydet', 'Save as a text file')}</button>
          <button type="button" className="k-btn" onClick={() => window.print()}><Printer size={15} aria-hidden="true" />{L('Yazdır', 'Print')}</button>
          {copied === 'manual' && <span role="status" className="k-setup-hint">{L('Kopyalanamadı; seçili anahtarı elle kopyala.', 'Could not copy; copy the selected key by hand.')}</span>}
        </div>
        {saved && <p role="status" className="k-setup-hint">{L('Dosya indirilenler klasörüne kaydedildi. Onu parola yöneticine ya da güvendiğin bir USB belleğe taşı; bilgisayarda öylece bırakma.', 'The file was saved to your downloads folder. Move it to your password manager or a USB stick you trust; do not just leave it on this computer.')}</p>}
      </div>
      <div className="k-setup-print" aria-hidden="true">
        <h1>{L('kapi kurtarma anahtarı', 'kapi recovery key')}</h1>
        <p>{L('Parolanı unutursan verine dönmenin tek yolu bu anahtardır. Güvenli bir yerde sakla; kimseyle paylaşma.', 'If you forget your password, this key is the only way back to your data. Keep it safe and do not share it.')}</p>
        <pre>{recoveryKey}</pre>
      </div>
      <form className="k-setup-form k-setup-confirmbox" onSubmit={submit} noValidate>
        <Field
          id="k-setup-confirm"
          label={L('Kaydettiğini doğrula: anahtarın son 6 karakterini tire dahil yaz', 'Confirm you saved it: type the last 6 characters of the key, dashes included')}
          hint={L('Ekranda göründüğü gibi yaz; örneğin …-ZY3E-5AFG için E-5AFG. Büyük/küçük harf fark etmez.', 'Type it as shown; for example E-5AFG for …-ZY3E-5AFG. Letter case does not matter.')}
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
