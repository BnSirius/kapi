import { useCallback, useEffect, useRef, useState } from 'react';
import { isAbort } from './errors';

interface CacheEntry<T> { data: T; at: number }
const cache = new Map<string, CacheEntry<unknown>>();
const MAX_ENTRIES = 200;

export function clearQueryCache(prefix?: string): void {
  if (!prefix) return cache.clear();
  for (const k of cache.keys()) if (k.startsWith(prefix)) cache.delete(k);
}

function remember(key: string, data: unknown): void {
  cache.delete(key);
  cache.set(key, { data, at: Date.now() });
  if (cache.size > MAX_ENTRIES) cache.delete(cache.keys().next().value as string);
}

export interface QueryOptions {
  /** Önbellekteki veri bu süreden tazeyse istek atılmaz (varsayılan 60 sn). */
  staleMs?: number;
  /** false → hiçbir şey yapılmaz (koşullu sorgu). */
  enabled?: boolean;
}

export interface QueryResult<T> {
  data: T | undefined;
  error: unknown;
  /** Henüz gösterilecek veri yok ve istek sürüyor. */
  loading: boolean;
  /** Veri var (önbellekten olabilir) ve arka planda yenileniyor. */
  refreshing: boolean;
  refetch: () => void;
}

interface State<T> { key: string | null; data?: T; error?: unknown; pending: boolean }

/**
 * Basit sorgu kancası: önbellek anahtarı, yükleniyor/hata/veri ve iptal. Anahtar değişince ya da
 * bileşen kalkınca uçuştaki istek AbortSignal ile iptal edilir. Önceki anahtarın verisi gösterilmez;
 * yeni anahtar için önbellek varsa o gösterilir (bayatsa arka planda yenilenir).
 */
export function useQuery<T>(
  key: string | null,
  fetcher: (signal: AbortSignal) => Promise<T>,
  { staleMs = 60_000, enabled = true }: QueryOptions = {},
): QueryResult<T> {
  const [state, setState] = useState<State<T>>({ key: null, pending: false });
  const [nonce, setNonce] = useState(0);
  const fetcherRef = useRef(fetcher);
  fetcherRef.current = fetcher;
  const forceRef = useRef(false);

  useEffect(() => {
    if (key === null || !enabled) return;
    const hit = cache.get(key) as CacheEntry<T> | undefined;
    const force = forceRef.current;
    forceRef.current = false;
    if (hit && !force && Date.now() - hit.at < staleMs) {
      setState({ key, data: hit.data, pending: false });
      return;
    }
    const ctrl = new AbortController();
    setState((s) => ({ key, data: hit ? hit.data : s.key === key ? s.data : undefined, pending: true }));
    fetcherRef
      .current(ctrl.signal)
      .then((data) => {
        if (ctrl.signal.aborted) return;
        remember(key, data);
        setState({ key, data, pending: false });
      })
      .catch((error: unknown) => {
        if (ctrl.signal.aborted || isAbort(error)) return;
        setState((s) => ({ key, data: s.key === key ? s.data : undefined, error, pending: false }));
      });
    return () => ctrl.abort();
  }, [key, enabled, staleMs, nonce]);

  const refetch = useCallback(() => {
    forceRef.current = true;
    setNonce((n) => n + 1);
  }, []);

  if (key === null || !enabled) return { data: undefined, error: undefined, loading: false, refreshing: false, refetch };
  // Efekt henüz çalışmadıysa (ilk render / anahtar yeni değişti) önbelleği doğrudan göster.
  const current = state.key === key ? state : undefined;
  const cached = (cache.get(key) as CacheEntry<T> | undefined)?.data;
  const data = current?.data ?? cached;
  const error = current?.error;
  const pending = current ? current.pending : true;
  return {
    data,
    error,
    loading: data === undefined && error === undefined && pending,
    refreshing: data !== undefined && pending,
    refetch,
  };
}
