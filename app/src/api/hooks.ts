import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { getReadState, subscribeReadState, type ReadState } from './client';
import {
  deleteReview, getCatalogChildren, getCatalogHistory, getCatalogItem, getDiscoverCalendar, getDiscoverContinue,
  getDiscoverFollows, getDiscoverRecommendations, getDiscoverSimilar, getInstanceRole, getNow, getSession,
  getStatsDetail, getStatsSeries, getStatsSummary, getStatsTop, searchCatalog, upsertReview,
  type CatalogChildrenParams, type CatalogHistoryParams, type CatalogSearchParams,
  type PeriodParams, type SeedParams, type SeriesParams, type TopParams,
} from './endpoints';
import type { DetailSection, ReviewItem, ReviewKind, ReviewPutBody } from './types';
import { useQuery, type QueryOptions } from './useQuery';

/**
 * `/app` oturumu (`kind`, `read_only`). Salt okunur oturumda (parolasız masaüstü `local`, `view`) yönetim
 * bağlantıları "parola gerekir" diye işaretlenir. Oturum seyrek değişir; 5 dk önbellekte durur.
 */
export function useSession(o?: QueryOptions) {
  return useQuery('session', (s) => getSession({ signal: s }), { staleMs: 300_000, ...o });
}

/**
 * Örnek rolü (`server` | `desktop`). Bilinmezken (yükleniyor, hata, alan yok) `undefined`: masaüstü davranışı korunur.
 * Sunucu rolünde VDS sayfası menüden ve rotadan kalkar (Ö12-1).
 */
export function useInstanceRole(): { role: 'server' | 'desktop' | undefined; loading: boolean } {
  const q = useQuery('instance-role', (s) => getInstanceRole({ signal: s }), { staleMs: 300_000 });
  return { role: q.data, loading: q.loading };
}

/** Salt okunur oturum mu? Oturum bilgisi gelmeden ya da alınamazsa false (yönetim bağlantısı olduğu gibi kalır; sunucu yine 403 verir). */
export function useReadOnly(): boolean {
  return useSession().data?.read_only === true;
}

/** Oturum inceleme/puan yazma yetkisine sahip mi (doğrulanmış owner ve salt okunur değil)? */
export function useCanWriteSession(): boolean {
  const session = useSession();
  return Boolean(session.data?.authenticated && session.data?.kind === 'owner' && session.data?.read_only !== true);
}

export type ReviewMutationResult<T> =
  | { status: 'ok'; data: T }
  | { status: 'aborted' }
  | { status: 'error'; error: unknown };

/**
 * İnceleme kaydetme/silme mutasyonlarını tek bir `AbortController` + nesil sayacıyla yönetir.
 * Bileşen kaldırıldığında veya `resetKey` değiştiğinde süren istek iptal edilir ve durum sıfırlanır.
 */
export function useReviewMutations(resetKey?: unknown) {
  const [saving, setSaving] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const writeAbortRef = useRef<AbortController | null>(null);
  const writeGenRef = useRef(0);

  useEffect(() => {
    writeGenRef.current += 1;
    writeAbortRef.current?.abort();
    writeAbortRef.current = null;
    setSaving(false);
    setDeleting(false);
    return () => {
      writeGenRef.current += 1;
      writeAbortRef.current?.abort();
      writeAbortRef.current = null;
    };
  }, [resetKey]);

  const save = useCallback(async (
    kind: ReviewKind,
    itemKey: string,
    body: ReviewPutBody,
  ): Promise<ReviewMutationResult<ReviewItem>> => {
    const gen = ++writeGenRef.current;
    writeAbortRef.current?.abort();
    const ctrl = new AbortController();
    writeAbortRef.current = ctrl;
    setSaving(true);
    try {
      const data = await upsertReview(kind, itemKey, body, { signal: ctrl.signal });
      if (ctrl.signal.aborted || writeGenRef.current !== gen) return { status: 'aborted' };
      return { status: 'ok', data };
    } catch (error) {
      if (ctrl.signal.aborted || writeGenRef.current !== gen) return { status: 'aborted' };
      return { status: 'error', error };
    } finally {
      if (writeGenRef.current === gen) {
        writeAbortRef.current = null;
        setSaving(false);
      }
    }
  }, []);

  const remove = useCallback(async (
    kind: ReviewKind,
    itemKey: string,
  ): Promise<ReviewMutationResult<void>> => {
    const gen = ++writeGenRef.current;
    writeAbortRef.current?.abort();
    const ctrl = new AbortController();
    writeAbortRef.current = ctrl;
    setDeleting(true);
    try {
      await deleteReview(kind, itemKey, { signal: ctrl.signal });
      if (ctrl.signal.aborted || writeGenRef.current !== gen) return { status: 'aborted' };
      return { status: 'ok', data: undefined };
    } catch (error) {
      if (ctrl.signal.aborted || writeGenRef.current !== gen) return { status: 'aborted' };
      return { status: 'error', error };
    } finally {
      if (writeGenRef.current === gen) {
        writeAbortRef.current = null;
        setDeleting(false);
      }
    }
  }, []);

  return { saving, deleting, save, remove };
}

/** Dönem istatistikleri: `/v1/stats/summary`. */
export function useStatsSummary(p: PeriodParams | null, o?: QueryOptions) {
  return useQuery(p && `summary|${p.period}|${p.limit ?? ''}|${p.compare === false ? 0 : 1}|${p.deviceId ?? ''}`, (s) => getStatsSummary(p!, { signal: s }), o);
}

/** Alan ayrıntısı: `/v1/stats/detail/{section}`. */
export function useStatsDetail(section: DetailSection, p: PeriodParams | null, o?: QueryOptions) {
  return useQuery(p && `detail|${section}|${p.period}|${p.limit ?? ''}|${p.compare === false ? 0 : 1}|${p.deviceId ?? ''}`, (s) => getStatsDetail(section, p!, { signal: s }), o);
}

export function useStatsSeries(p: SeriesParams | null, o?: QueryOptions) {
  return useQuery(p && `series|${p.period ?? ''}|${p.start ?? ''}|${p.end ?? ''}|${p.bucket ?? ''}|${p.deviceId ?? ''}`, (s) => getStatsSeries(p!, { signal: s }), o);
}

export function useStatsTop(p: TopParams | null, o?: QueryOptions) {
  return useQuery(p && `top|${p.kind}|${p.period ?? ''}|${p.start ?? ''}|${p.end ?? ''}|${p.limit ?? ''}|${p.deviceId ?? ''}`, (s) => getStatsTop(p!, { signal: s }), o);
}

export function useDiscoverContinue(limit?: number, o?: QueryOptions) {
  return useQuery(`discover-continue|${limit ?? ''}`, (s) => getDiscoverContinue(limit, { signal: s }), o);
}

export function useDiscoverCalendar(days?: number, o?: QueryOptions) {
  return useQuery(`discover-calendar|${days ?? ''}`, (s) => getDiscoverCalendar(days, { signal: s }), o);
}

/** Takip listesi (`GET /v1/discover/follows`). */
export function useDiscoverFollows(o?: QueryOptions) {
  return useQuery('discover-follows', (s) => getDiscoverFollows({ signal: s }), o);
}

export function useDiscoverRecommendations(p: SeedParams = {}, o?: QueryOptions) {
  return useQuery(`discover-rec|${p.kind ?? ''}|${p.tmdbId ?? ''}|${p.limit ?? ''}`, (s) => getDiscoverRecommendations(p, { signal: s }), o);
}

/** Benzer yapımlar; tohum (tür + TMDB kimliği) yoksa (`null`) istek atılmaz. */
export function useDiscoverSimilar(p: { kind: 'movie' | 'show'; tmdbId: number; limit?: number } | null, o?: QueryOptions) {
  return useQuery(p && `discover-similar|${p.kind}|${p.tmdbId}|${p.limit ?? ''}`, (s) => getDiscoverSimilar(p!, { signal: s }), o);
}

/** Yerel katalog ve inceleme araması (`GET /v1/search`). Sorgu yoksa (`null` veya boş) istek atılmaz. */
export function useCatalogSearch(p: CatalogSearchParams | null, o?: QueryOptions) {
  const q = p?.q.trim() ?? '';
  const key = p && q.length > 0 ? `catalog-search|${q}|${p.kind ?? ''}|${p.limit ?? ''}` : null;
  return useQuery(key, (s) => searchCatalog({ ...p!, q }, { signal: s }), { staleMs: 30_000, ...o });
}

/** Kalıcı medya öğesi detayı (`GET /v1/media/{id}`). */
export function useCatalogItem(id: string | null | undefined, o?: QueryOptions) {
  return useQuery(id ? `catalog-item|${id}` : null, (s) => getCatalogItem(id!, { signal: s }), { staleMs: 30_000, ...o });
}

/** Medya öğesi alt hiyerarşisi (`GET /v1/media/{id}/children`). */
export function useCatalogChildren(id: string | null | undefined, p: CatalogChildrenParams = {}, o?: QueryOptions) {
  return useQuery(id ? `catalog-children|${id}|${p.season ?? ''}` : null, (s) => getCatalogChildren(id!, p, { signal: s }), { staleMs: 30_000, ...o });
}

/** Medya öğesi geçmişi (`GET /v1/media/{id}/history`). */
export function useCatalogHistory(id: string | null | undefined, p: CatalogHistoryParams = {}, o?: QueryOptions) {
  return useQuery(
    id ? `catalog-history|${id}|${p.limit ?? ''}|${p.cursor ?? ''}` : null,
    (s) => getCatalogHistory(id!, p, { signal: s }),
    { staleMs: 30_000, ...o },
  );
}

export const NOW_POLL_MS = 15_000;

/**
 * `/v1/now`, `intervalMs`'de bir yoklanır. Sekme gizliyken yoklama durur; yeniden görününce
 * veri bayatsa hemen yenilenir.
 */
export function useNow(intervalMs: number = NOW_POLL_MS) {
  const q = useQuery('now', (s) => getNow({ signal: s }), { staleMs: 0 });
  const refetchRef = useRef(q.refetch);
  refetchRef.current = q.refetch;
  const lastRef = useRef(Date.now());
  const tick = useCallback(() => {
    lastRef.current = Date.now();
    refetchRef.current();
  }, []);

  useEffect(() => {
    let timer: ReturnType<typeof setInterval> | undefined;
    const start = () => {
      stop();
      timer = setInterval(tick, intervalMs);
    };
    const stop = () => {
      if (timer !== undefined) clearInterval(timer);
      timer = undefined;
    };
    const onVisibility = () => {
      if (document.hidden) return stop();
      if (Date.now() - lastRef.current >= intervalMs) tick();
      start();
    };
    if (!document.hidden) start();
    document.addEventListener('visibilitychange', onVisibility);
    return () => {
      stop();
      document.removeEventListener('visibilitychange', onVisibility);
    };
  }, [intervalMs, tick]);

  return q;
}

/**
 * K31: son okuma eskimiş bir kopyadan mı geldi (`staleAt` doluysa evet; değer VDS'nin o kopyayı verdiği andır).
 * Genel bir "çevrimdışı, son bilinen veri" şeridi içindir; tek bir sorgunun kaynağı için `onMeta` kullanılır.
 */
export function useReadState(): ReadState {
  return useSyncExternalStore(subscribeReadState, getReadState, getReadState);
}
