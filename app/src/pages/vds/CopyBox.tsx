// Çok satırlı, kopyalanabilir metin (istek / doğrulama mesajı). Pano yazılamazsa metin seçilir ve elle kopyalanması söylenir.
import { Copy } from 'lucide-react';
import { useRef, useState } from 'react';
import { L } from '../../lib/i18n';

export function CopyBox({ text, label }: { text: string; label: string }) {
  const [state, setState] = useState<'ok' | 'manual' | null>(null);
  const box = useRef<HTMLTextAreaElement>(null);
  async function copy() {
    try {
      await navigator.clipboard.writeText(text);
      setState('ok');
    } catch {
      box.current?.focus();
      box.current?.select();
      setState('manual');
    }
  }
  return (
    <div className="k-vds-copybox">
      <textarea ref={box} className="k-setup-input k-vds-text" readOnly rows={4} value={text} aria-label={label} spellCheck={false} onFocus={(e) => e.currentTarget.select()} />
      <div className="k-setup-actions">
        <button type="button" className="k-btn" onClick={copy}><Copy size={15} aria-hidden="true" />{L('Kopyala', 'Copy')}</button>
        {state === 'ok' && <span role="status" className="k-setup-hint">{L('Kopyalandı.', 'Copied.')}</span>}
        {state === 'manual' && <span role="status" className="k-setup-hint">{L('Kopyalanamadı; seçili metni elle kopyala.', 'Could not copy; copy the selected text by hand.')}</span>}
      </div>
    </div>
  );
}
