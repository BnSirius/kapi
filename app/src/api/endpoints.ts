import { getJson, writeJson, type Query } from './client';
import type {
  AppSession, CalendarResponse, CatalogMediaKind, CatalogSearchResult, ContinueResponse, DetailSection, FollowList, FollowState,
  MediaEventDetail, MediaItemChildren, MediaItemDetail, MediaItemHistory, NowState, PeriodBucket, RankingKind,
  ReviewItem, ReviewKind, ReviewList, ReviewPutBody, ReviewSort, ReviewVisibility,
  StatsDetail, StatsSeries, StatsSummary, StatsTop, SummaryResult, TitleList, UpdateStatus,
  Wrapped, WrappedBusiestDays, WrappedDayParts, WrappedGenres, WrappedMonthly,
} from './types';

type Sig = { signal?: AbortSignal };

export interface PeriodParams {
  period: string;
  limit?: number;
  /** false → `compare=false` (yanıtta `comparison: null`). */
  compare?: boolean;
  deviceId?: string;
}

const periodQuery = (p: PeriodParams): Query => ({
  period: p.period,
  limit: p.limit,
  compare: p.compare === false ? 'false' : undefined,
  device_id: p.deviceId,
});

export const getSession = (o: Sig = {}) => getJson<AppSession>('/v1/app/session', o);
/** `GET /v1/panel/session` (açık uç) içinden yalnız `instance_role`; alan yoksa `undefined`. Uygulama oturumu bu alanı taşımaz. */
export const getInstanceRole = async (o: Sig = {}): Promise<'server' | 'desktop' | undefined> => {
  const r = (await getJson<{ instance_role?: string }>('/v1/panel/session', o)).instance_role;
  return r === 'server' || r === 'desktop' ? r : undefined;
};
/**
 * Yıllık öne çıkanlar (`docs/WRAPPED.md`). 202 ise iş bitene dek yoklanır (`onPending` haber verir); 202 boş
 * yıl değildir. `tz` verilmezse kasa ayarı geçerlidir (uygulama genelinde olduğu gibi).
 */
export const getWrapped = (year: number, o: Sig & { tz?: string; onPending?: (jobId: string) => void } = {}) =>
  getJson<Wrapped>(`/v1/wrapped/${encodeURIComponent(String(year))}`, { signal: o.signal, onPending: o.onPending, query: { tz: o.tz } });

type WrappedOpts = Sig & { tz?: string; onPending?: (jobId: string) => void };
const wrappedPart = <T>(year: number, part: string, o: WrappedOpts) =>
  getJson<T>(`/v1/wrapped/${encodeURIComponent(String(year))}/${part}`, { signal: o.signal, onPending: o.onPending, query: { tz: o.tz } });
/** K19 ek belgeleri: her biri ayrı uç, aynı yetki/görünüm/yıl sınırı/`partial` kuralları (`docs/WRAPPED.md`). */
export const getWrappedMonthlyTop = (year: number, o: WrappedOpts = {}) => wrappedPart<WrappedMonthly>(year, 'monthly-top', o);
export const getWrappedDayParts = (year: number, o: WrappedOpts = {}) => wrappedPart<WrappedDayParts>(year, 'day-parts', o);
export const getWrappedBusiestDays = (year: number, o: WrappedOpts = {}) => wrappedPart<WrappedBusiestDays>(year, 'busiest-days', o);
export const getWrappedGenres = (year: number, o: WrappedOpts = {}) => wrappedPart<WrappedGenres>(year, 'genres', o);

export const getNow = (o: Sig = {}) => getJson<NowState>('/v1/now', o);

export const getStatsSummary = (p: PeriodParams, o: Sig = {}) =>
  getJson<StatsSummary>('/v1/stats/summary', { ...o, query: periodQuery(p) });

export const getStatsDetail = (section: DetailSection, p: PeriodParams, o: Sig = {}) =>
  getJson<StatsDetail>(`/v1/stats/detail/${section}`, { ...o, query: periodQuery(p) });

export interface SeriesParams {
  /** `period` ya da `start`+`end` (YYYY-MM-DD, end hariç). */
  period?: string;
  start?: string;
  end?: string;
  bucket?: PeriodBucket;
  deviceId?: string;
}

export const getStatsSeries = (p: SeriesParams, o: Sig = {}) =>
  getJson<StatsSeries>('/v1/stats/series', {
    ...o,
    query: { period: p.period, start: p.start, end: p.end, bucket: p.bucket, device_id: p.deviceId },
  });

export interface TopParams {
  kind: RankingKind;
  /** Dönem anahtarı, `all` (tüm zamanlar) ya da `start`+`end`. */
  period?: string;
  start?: string;
  end?: string;
  limit?: number;
  deviceId?: string;
}

export const getStatsTop = (p: TopParams, o: Sig = {}) =>
  getJson<StatsTop>('/v1/stats/top', {
    ...o,
    query: { kind: p.kind, period: p.period, start: p.start, end: p.end, limit: p.limit, device_id: p.deviceId },
  });

export const getSummary = (query: Query = {}, o: Sig = {}) => getJson<SummaryResult>('/v1/summary', { ...o, query });

export const getDiscoverContinue = (limit?: number, o: Sig = {}) =>
  getJson<ContinueResponse>('/v1/discover/continue', { ...o, query: { limit } });

export const getDiscoverCalendar = (days?: number, o: Sig = {}) =>
  getJson<CalendarResponse>('/v1/discover/calendar', { ...o, query: { days } });

export interface SeedParams { kind?: 'movie' | 'show'; tmdbId?: number; limit?: number }

export const getDiscoverRecommendations = (p: SeedParams = {}, o: Sig = {}) =>
  getJson<TitleList>('/v1/discover/recommendations', { ...o, query: { kind: p.kind, tmdb_id: p.tmdbId, limit: p.limit } });

export const getDiscoverSimilar = (p: Required<Pick<SeedParams, 'kind' | 'tmdbId'>> & { limit?: number }, o: Sig = {}) =>
  getJson<TitleList>('/v1/discover/similar', { ...o, query: { kind: p.kind, tmdb_id: p.tmdbId, limit: p.limit } });

export const getDiscoverFollows = (o: Sig = {}) => getJson<FollowList>('/v1/discover/follows', o);

const followPath = (kind: 'movie' | 'show', tmdbId: number) => `/v1/discover/follows/${kind}/${Math.trunc(tmdbId)}`;

/** Diziyi/filmi takip et (idempotent). `title` TMDB bilinmezken görüntüleme yedeğidir. */
export const putDiscoverFollow = (kind: 'movie' | 'show', tmdbId: number, title?: string, o: Sig = {}) =>
  writeJson<FollowState>('PUT', followPath(kind, tmdbId), { signal: o.signal, body: title ? { title } : undefined });

/** Takibi bırak (idempotent); bırakılan dizi izleme geçmişi olsa da takvime dönmez. */
export const deleteDiscoverFollow = (kind: 'movie' | 'show', tmdbId: number, o: Sig = {}) =>
  writeJson<FollowState>('DELETE', followPath(kind, tmdbId), o);

/** Görsel proxy adresi (img src). Olay kimliği dışında bir şey kabul edilmez. */
export const eventImageUrl = (eventId: string) => `/v1/image/events/${encodeURIComponent(eventId)}`;

/**
 * Keşif afişi adresi: yalnız `recommendations`/`similar`/`calendar`/`continue`/`follows` ile gösterilmiş başlıklar için çalışır
 * (sunucu eşlemeyi kendi tutar; dosya adı ya da URL verilmez).
 */
export const discoverImageUrl = (kind: 'movie' | 'show', tmdbId: number) => `/v1/image/discover/${kind}/${Math.trunc(tmdbId)}`;

/** Önbellekteki sürüm denetimi durumu (ağa çıkmaz). Görünüme bağlı oturumda 403, güncelleme hizmeti olmayan çekirdekte 404 verir. */
export const getUpdate = (o: Sig = {}) => getJson<UpdateStatus>('/v1/update', o);

/**
 * "Şimdi denetle": çekirdek imzalı denetimi hemen bir kez çalıştırır (en çok ~40 sn sürebilir). `429` sunucu genelinde dakikada
 * bir (otomatik yeniden denenmez; kullanıcıya süre söylenir), `409 UPDATE_DISABLED` otomatik denetim kapalıyken.
 */
export const checkUpdate = (o: Sig = {}) => writeJson<UpdateStatus>('POST', '/v1/update/check', { signal: o.signal, noRetry429: true });

// ---- İncelemeler (/v1/reviews) -------------------------------------------------------------

export interface ReviewListParams {
  kind?: ReviewKind;
  visibility?: ReviewVisibility;
  minRating?: number;
  sort?: ReviewSort;
  limit?: number;
  cursor?: string;
}

const reviewPath = (kind: ReviewKind, itemKey: string) => `/v1/reviews/${kind}/${encodeURIComponent(itemKey)}`;

/** İnceleme listesi (`GET /v1/reviews`). Kısıtlı görünümde `visibility: 'private'` 403 döner. */
export const listReviews = (p: ReviewListParams = {}, o: Sig = {}) =>
  getJson<ReviewList>('/v1/reviews', {
    ...o,
    query: {
      kind: p.kind,
      visibility: p.visibility,
      min_rating: p.minRating,
      sort: p.sort,
      limit: p.limit,
      cursor: p.cursor,
    },
  });

/** İnceleme oluşturur veya günceller (`PUT /v1/reviews/{kind}/{item_key}`). Varsayılan görünürlük `private`. */
export const upsertReview = (kind: ReviewKind, itemKey: string, body: ReviewPutBody, o: Sig = {}) =>
  writeJson<ReviewItem>('PUT', reviewPath(kind, itemKey), { signal: o.signal, body });

/** İncelemeyi LWW mezar taşıyla siler (`DELETE /v1/reviews/{kind}/{item_key}`, idempotent 204). */
export const deleteReview = (kind: ReviewKind, itemKey: string, o: Sig = {}) =>
  writeJson<void>('DELETE', reviewPath(kind, itemKey), o);

// ---- Medya ayrıntısı (/v1/media/events/{event_id}/detail) ----------------------------------

/** Tekil medya olayının metadata, kişisel geçmiş ve inceleme bilgisini getirir. */
export const getMediaEventDetail = (
  eventId: string,
  opts: Sig & { scope?: 'event' | 'show' } = {},
) =>
  getJson<MediaEventDetail>(`/v1/media/events/${encodeURIComponent(eventId)}/detail`, {
    signal: opts.signal,
    query: { scope: opts.scope },
  });

// ---- Birleşik medya kataloğu ve yerel arama (/v1/search, /v1/media/{id}*) -------------------

export interface CatalogSearchParams {
  q: string;
  kind?: CatalogMediaKind;
  limit?: number;
}

/** Görünüm kapsamlı yerel katalog ve inceleme araması (`GET /v1/search`). */
export const searchCatalog = (p: CatalogSearchParams, o: Sig = {}) =>
  getJson<CatalogSearchResult>('/v1/search', {
    signal: o.signal,
    query: { q: p.q, kind: p.kind, limit: p.limit },
  });

/** Kalıcı medya öğesi birleşik detayı (`GET /v1/media/{id}`). */
export const getCatalogItem = (id: string, o: Sig = {}) =>
  getJson<MediaItemDetail>(`/v1/media/${encodeURIComponent(id)}`, { signal: o.signal });

export interface CatalogChildrenParams {
  season?: number;
}

/** Medya öğesinin alt hiyerarşisi (`GET /v1/media/{id}/children`). */
export const getCatalogChildren = (id: string, p: CatalogChildrenParams = {}, o: Sig = {}) =>
  getJson<MediaItemChildren>(`/v1/media/${encodeURIComponent(id)}/children`, {
    signal: o.signal,
    query: { season: p.season },
  });

export interface CatalogHistoryParams {
  limit?: number;
  cursor?: string;
}

/** Medya öğesinin imleçli kişisel geçmişi (`GET /v1/media/{id}/history`). */
export const getCatalogHistory = (id: string, p: CatalogHistoryParams = {}, o: Sig = {}) =>
  getJson<MediaItemHistory>(`/v1/media/${encodeURIComponent(id)}/history`, {
    signal: o.signal,
    query: { limit: p.limit, cursor: p.cursor },
  });
