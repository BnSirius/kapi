import { useCallback, useState } from 'react';
import type { RankingRow } from '../api/types';
import type { SourceKey } from '../lib/sources';
import { MediaDetailModal, type MediaDetailTarget } from './MediaDetailModal';

export type OpenMediaDetailFn = (target: MediaDetailTarget, triggerEl: HTMLElement | null) => void;

interface ModalState {
  target: MediaDetailTarget;
  returnFocusTo: HTMLElement | null;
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
 * `MediaDetailModal` durumunu ve odak dönüş hedefini tek React state'te tutar;
 * render sırasında `ref.current` okunmasını ortadan kaldırır.
 */
export function useMediaDetailModal() {
  const [state, setState] = useState<ModalState | null>(null);

  const openDetail = useCallback<OpenMediaDetailFn>((target, triggerEl) => {
    setState({ target, returnFocusTo: triggerEl });
  }, []);

  const closeDetail = useCallback(() => {
    setState(null);
  }, []);

  const modal = state ? (
    <MediaDetailModal
      target={state.target}
      returnFocusTo={state.returnFocusTo}
      onClose={closeDetail}
    />
  ) : null;

  return { openDetail, closeDetail, modal };
}
