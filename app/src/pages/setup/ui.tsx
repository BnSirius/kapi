// Sihirbazın ortak küçük bileşenleri: çerçeve, alan, bildirim. Ortak `k-` stilleri + setup.css (`k-setup-*`).
import { CircleAlert, CircleCheck, Info, LoaderCircle, TriangleAlert } from 'lucide-react';
import { useEffect, useRef, type ReactNode } from 'react';

/** Adım çerçevesi: başlık (odak alır), giriş metni, içerik, düğme satırı. */
export function Frame({ title, lead, children, actions }: { title: string; lead?: ReactNode; children?: ReactNode; actions?: ReactNode }) {
  const head = useRef<HTMLHeadingElement>(null);
  useEffect(() => {
    head.current?.focus({ preventScroll: true });
  }, []);
  return (
    <section className="k-setup-step" aria-labelledby="k-setup-title">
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
