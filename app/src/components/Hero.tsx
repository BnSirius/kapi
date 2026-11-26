import { useState, type ReactNode } from 'react';
import { eventImageUrl } from '../api/endpoints';
import type { SourceKey } from '../lib/sources';

export interface HeroProps {
  /** Backdrop için olay kimliği (bulanıklaştırılır). Yoksa kaynak renginde ışıma görünür. */
  backdropEventId?: string | null;
  source?: SourceKey;
  /** İçerik yüksekliği: md ≈ 320px, lg ≈ 460px. */
  size?: 'md' | 'lg';
  children: ReactNode;
  className?: string;
}

/** Bulanık backdrop + karartma degradesi + içerik yuvası. */
export function Hero({ backdropEventId, source, size = 'md', children, className }: HeroProps) {
  const [failed, setFailed] = useState<string | null>(null);
  const showImg = !!backdropEventId && failed !== backdropEventId;
  return (
    <section className={['k-hero', className].filter(Boolean).join(' ')} data-source={source} data-size={size}>
      <div className="k-hero__bg" aria-hidden="true">
        <div className="k-hero__glow" />
        {showImg && (
          <img className="k-hero__img" src={eventImageUrl(backdropEventId)} alt="" decoding="async" onError={() => setFailed(backdropEventId)} />
        )}
      </div>
      <div className="k-hero__shade" aria-hidden="true" />
      <div className="k-hero__body">{children}</div>
    </section>
  );
}
