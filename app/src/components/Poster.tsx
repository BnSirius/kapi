import { useState } from 'react';
import { eventImageUrl } from '../api/endpoints';
import type { SourceKey } from '../lib/sources';

export type PosterRatio = '2:3' | '1:1' | '16:9';

export interface PosterProps {
  /** `/v1/image/events/{id}` için olay kimliği. Yoksa (ya da yüklenemezse) kaynak renginde yedek görünür. */
  eventId?: string | null;
  /** Alt metin ve yedekteki baş harf için. */
  title: string;
  source?: SourceKey;
  /** 2:3 poster (varsayılan), 1:1 albüm kapağı, 16:9 geniş görsel. */
  ratio?: PosterRatio;
  /** Üzerine gelince hafif büyüme/aydınlanma. */
  hover?: boolean;
  className?: string;
}

function hashOf(s: string): number {
  let h = 2166136261;
  for (let i = 0; i < s.length; i++) h = Math.imul(h ^ s.charCodeAt(i), 16777619);
  return h >>> 0;
}

/** Yedekteki baş harf (Türkçe büyük harf kurallarıyla). */
export function initialOf(title: string): string {
  const ch = Array.from(title.trim())[0] ?? '?';
  return ch.toLocaleUpperCase('tr-TR');
}

export function Poster({ eventId, title, source, ratio = '2:3', hover = true, className }: PosterProps) {
  const [failedId, setFailedId] = useState<string | null>(null);
  const [loadedId, setLoadedId] = useState<string | null>(null);
  const showImg = !!eventId && failedId !== eventId;
  const angle = 120 + (hashOf(title) % 120);
  return (
    <div
      className={['k-poster', hover ? 'k-poster--hover' : '', className].filter(Boolean).join(' ')}
      data-source={source}
      data-ratio={ratio}
      style={{ ['--angle' as string]: `${angle}deg` }}
    >
      <div className="k-poster__fallback" aria-hidden={showImg}>
        <span className="k-poster__initial">{initialOf(title)}</span>
      </div>
      {showImg && (
        <img
          className="k-poster__img"
          data-loaded={loadedId === eventId}
          src={eventImageUrl(eventId)}
          alt={title}
          loading="lazy"
          decoding="async"
          draggable={false}
          onLoad={() => setLoadedId(eventId)}
          onError={() => setFailedId(eventId)}
        />
      )}
    </div>
  );
}
