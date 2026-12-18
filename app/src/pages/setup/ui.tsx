// Sihirbazın ortak küçük bileşenleri: çerçeve, alan, bildirim. Ortak `k-` stilleri + setup.css (`k-setup-*`).
import { CircleAlert, CircleCheck, Copy, Info, LoaderCircle, TriangleAlert } from 'lucide-react';
import { useEffect, useRef, useState, type ReactNode } from 'react';
import { L } from '../../lib/i18n';

/** Adım çerçevesi: başlık (odak alır), giriş metni, içerik, düğme satırı. */
export function Frame({ title, lead, children, actions, icon, hue }: {
  title: string;
  lead?: ReactNode;
  children?: ReactNode;
  actions?: ReactNode;
  /** Başlığın üstündeki renkli simge rozeti. */
  icon?: ReactNode;
  /** Rozet ve ışık rengi: uygulamanın kaynak renkleri (`music`, `watch` …) ya da vurgu. */
  hue?: 'music' | 'watch' | 'games' | 'books' | 'usage' | 'work';
}) {
  const head = useRef<HTMLHeadingElement>(null);
  useEffect(() => {
    head.current?.focus({ preventScroll: true });
  }, []);
  return (
    <section className="k-setup-step" aria-labelledby="k-setup-title" data-source={hue}>
      {icon && <span className="k-setup-badgeicon" aria-hidden="true">{icon}</span>}
      <h2 id="k-setup-title" className="k-setup-title" tabIndex={-1} ref={head}>{title}</h2>
      {lead && <p className="k-setup-lead">{lead}</p>}
      {children}
      {actions && <div className="k-setup-actions">{actions}</div>}
    </section>
  );
}

type Tone = 'info' | 'warn' | 'error' | 'ok';
const ICONS = { info: Info, warn: TriangleAlert, error: CircleAlert, ok: CircleCheck } as const;

/** Bildirim kutusu. Hata `role="alert"`, diğerleri `status`. */
export function Notice({ tone = 'info', title, children }: { tone?: Tone; title?: string; children?: ReactNode }) {
  const Icon = ICONS[tone];
  return (
    <div className="k-setup-notice" data-tone={tone} role={tone === 'error' ? 'alert' : 'status'}>
      <Icon size={18} aria-hidden="true" />
      <div>
        {title && <p className="k-setup-notice__title">{title}</p>}
        <div className="k-setup-notice__text">{children}</div>
      </div>
    </div>
  );
}

export function Field({ id, label, hint, error, children }: { id: string; label: string; hint?: ReactNode; error?: string | false | null; children: ReactNode }) {
  return (
    <div className="k-setup-field" data-invalid={error ? 'true' : undefined}>
      <label htmlFor={id} className="k-setup-label">{label}</label>
      {children}
      {hint && <p className="k-setup-hint" id={`${id}-hint`}>{hint}</p>}
      {error && <p className="k-setup-fielderr" id={`${id}-err`} role="alert">{error}</p>}
    </div>
  );
}

export function Spinner({ label }: { label: string }) {
  return (
    <span className="k-setup-spin" role="status">
      <LoaderCircle size={16} aria-hidden="true" />
      {label}
    </span>
  );
}

/** Açılır ek bilgi ("Daha fazla bilgi", "Gelişmiş"): yerel `<details>`, betik gerektirmez. */
export function More({ summary, children, open, onToggle }: { summary: ReactNode; children: ReactNode; open?: boolean; onToggle?: (open: boolean) => void }) {
  return (
    <details className="k-setup-more" open={open} onToggle={onToggle ? (e) => onToggle(e.currentTarget.open) : undefined}>
      <summary>{summary}</summary>
      <div className="k-setup-more__body">{children}</div>
    </details>
  );
}

/**
 * Kopyalanabilir tek satır (komut, adres). Pano yazılamazsa metin seçilir ve elle kopyalanması söylenir
 * (Kurtarma adımındaki yedek düzenle aynı).
 */
export function CopyLine({ text, label }: { text: string; label: string }) {
  const [state, setState] = useState<'ok' | 'manual' | null>(null);
  const box = useRef<HTMLInputElement>(null);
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
    <div className="k-setup-copy">
      <input ref={box} className="k-setup-input k-setup-copy__text" readOnly value={text} aria-label={label} spellCheck={false} onFocus={(e) => e.currentTarget.select()} />
      <button type="button" className="k-btn" onClick={copy}><Copy size={15} aria-hidden="true" />{L('Kopyala', 'Copy')}</button>
      {state === 'ok' && <span role="status" className="k-setup-hint">{L('Kopyalandı.', 'Copied.')}</span>}
      {state === 'manual' && <span role="status" className="k-setup-hint">{L('Kopyalanamadı; seçili metni elle kopyala.', 'Could not copy; copy the selected text by hand.')}</span>}
    </div>
  );
}
