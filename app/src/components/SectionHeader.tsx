import type { ReactNode } from 'react';

export interface SectionHeaderProps {
  title: string;
  subtitle?: string;
  action?: ReactNode;
  /** Başlık düzeyi (varsayılan h2). */
  level?: 2 | 3;
  className?: string;
}

export function SectionHeader({ title, subtitle, action, level = 2, className }: SectionHeaderProps) {
  const H = level === 2 ? 'h2' : 'h3';
  return (
    <header className={['k-sechead', className].filter(Boolean).join(' ')}>
      <div className="k-sechead__text">
        <H className="k-sechead__title">{title}</H>
        {subtitle && <p className="k-sechead__sub">{subtitle}</p>}
      </div>
      {action && <div className="k-sechead__action">{action}</div>}
    </header>
  );
}
