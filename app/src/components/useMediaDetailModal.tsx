import { useCallback } from 'react';
import { useLocation, useNavigate } from 'react-router';
import type { RankingRow } from '../api/types';
import type { SourceKey } from '../lib/sources';
import type { MediaDetailTarget } from './MediaDetailModal';

export type OpenMediaDetailFn = (target: MediaDetailTarget, triggerEl: HTMLElement | null) => void;

/** Bir `MediaDetailTarget` için doğrudan tam sayfa ayrıntı rotasını (`/medya/:eventId`) üretir. */
export function mediaDetailPath(target: MediaDetailTarget): string {
  const base = `/medya/${encodeURIComponent(target.eventId)}`;
  return target.scope ? `${base}?scope=${encodeURIComponent(target.scope)}` : base;
}

/**
 * Bir sıralama satırından `MediaDetailTarget` üretir; görsel/olay kimliği ya da `scope` yoksa `null` döner.
 * Böylece çağıran bileşenler `!` (non-null assertion) kullanmadan güvenli biçimde daraltabilir.
 */
export function detailTargetFor(
  row: RankingRow,
  scope: 'event' | 'show' | undefined,
  source: SourceKey,
  fallbackTitle: string,
): MediaDetailTarget | null {
  if (!scope || !row.image_event) return null;
  return {
    eventId: row.image_event,
    scope,
    fallbackTitle,
    source,
  };
}

/**
 * Medya kartına tıklandığında açılır pencere yerine doğrudan tam sayfa medya ayrıntı
 * rotasına (`/medya/:eventId`) yönlendirir.
 */
export function useMediaDetailModal() {
  const navigate = useNavigate();
  const location = useLocation();

  const openDetail = useCallback<OpenMediaDetailFn>((target) => {
    navigate(mediaDetailPath(target), {
      state: {
        fallbackTitle: target.fallbackTitle,
        source: target.source,
        from: `${location.pathname}${location.search}`,
      },
    });
  }, [navigate, location.pathname, location.search]);

  const closeDetail = useCallback(() => {}, []);

  return { openDetail, closeDetail, modal: null };
}
