import { useSyncExternalStore } from 'react';

/** Telefon kırılımı (shell.css'teki `@media (max-width: 860px)` ile aynı). */
export const PHONE_QUERY = '(max-width: 860px)';

/** `matchMedia` yoksa (eski ortam/test) `false`. */
export function useMediaQuery(query: string): boolean {
  return useSyncExternalStore(
    (cb) => {
      const m = typeof matchMedia === 'function' ? matchMedia(query) : null;
      m?.addEventListener?.('change', cb);
      return () => m?.removeEventListener?.('change', cb);
    },
    () => (typeof matchMedia === 'function' ? matchMedia(query).matches : false),
    () => false,
  );
}
