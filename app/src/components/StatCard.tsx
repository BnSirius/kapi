import type { LucideIcon } from 'lucide-react';
import type { ReactNode } from 'react';
import { computeDelta, formatDelta } from '../lib/format';
import type { SourceKey } from '../lib/sources';
import { Skeleton } from './Skeleton';

export interface StatCardProps {
  icon?: LucideIcon;
  label: string;
  /** Biçimlenmiş değer ("38 sa 12 dk", "1.204"). */
  value: ReactNode;
  /** Değerin altındaki yardımcı metin. */
  hint?: ReactNode;
  source?: SourceKey;
  /** Karşılaştırma: şimdiki ve önceki sayısal değer; ikisi de verilirse ▲▼ yüzde görünür. */
  current?: number | null;
  previous?: number | null;
  /** Düşüş iyi ise (ör. dağılma süresi) renkler ters çevrilir. */
  invertDelta?: boolean;
  /** "önceki aya göre" gibi; yüzdenin yanında görünür. */
  compareLabel?: string;
  loading?: boolean;
  className?: string;
}

export function StatCard({
  icon: Icon, label, value, hint, source, current, previous, invertDelta, compareLabel, loading, className,
}: StatCardProps) {
  const delta = computeDelta(current, previous);
  const tone = !delta || delta.dir === 'flat' || delta.dir === 'new' ? 'flat' : (delta.dir === 'up') !== !!invertDelta ? 'pos' : 'neg';
  return (
    <article className={['k-stat', className].filter(Boolean).join(' ')} data-source={source}>
      <header className="k-stat__head">
        {Icon && (
          <span className="k-stat__icon" aria-hidden="true">
            <Icon size={16} />
          </span>
        )}
        <span className="k-stat__label">{label}</span>
      </header>
      {loading ? (
        <Skeleton height={34} width="60%" />
      ) : (
        <div className="k-stat__value">{value}</div>
      )}
      <footer className="k-stat__foot">
        {!loading && delta && (
          <span className="k-stat__delta" data-tone={tone}>
            {formatDelta(delta)}
            {compareLabel && <span className="k-stat__cmp"> {compareLabel}</span>}
          </span>
        )}
        {hint && <span className="k-stat__hint">{hint}</span>}
      </footer>
    </article>
  );
}
