import { getJson, type Query } from './client';
import type {
  AppSession, CalendarResponse, Wrapped, ContinueResponse, DetailSection, NowState, RankingKind,
  StatsDetail, StatsSeries, StatsSummary, StatsTop, SummaryResult, PeriodBucket, TitleList,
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
/**
 * Yıllık öne çıkanlar (`docs/WRAPPED.md`). 202 ise iş bitene dek yoklanır (`onPending` haber verir); 202 boş
 * yıl değildir. `tz` verilmezse kasa ayarı geçerlidir (uygulama genelinde olduğu gibi).
 */
export const getWrapped = (year: number, o: Sig & { tz?: string; onPending?: (jobId: string) => void } = {}) =>
  getJson<Wrapped>(`/v1/wrapped/${encodeURIComponent(String(year))}`, { signal: o.signal, onPending: o.onPending, query: { tz: o.tz } });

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

/** Görsel proxy adresi (img src). Olay kimliği dışında bir şey kabul edilmez. */
export const eventImageUrl = (eventId: string) => `/v1/image/events/${encodeURIComponent(eventId)}`;
