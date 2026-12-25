// Bölüm sayfalarının ortak tipleri ve saf yardımcıları (React yok; testlenebilir).
import type { LucideIcon } from 'lucide-react';
import type { ReactNode } from 'react';
import type { PeriodBucket, RankingKind, RankingRow, StatsDetail, StatsSeriesRow } from '../../api';
import type { PosterRatio } from '../../components';
import { formatDuration, formatNumber } from '../../lib/format';
import { dayLabel, localToday, monthName, parseDayKey, parsePeriod, periodDays, weekName } from '../../lib/period';
import type { PeriodState } from '../../shell/usePeriod';
import type { Metric } from '../../lib/series';
import type { SourceKey } from '../../lib/sources';
import { byLang, isEn } from '../../lib/i18n';

/** Bir sıralama türünün sayfadaki sunumu. */
export interface RankSpec {
  kind: RankingKind;
  /** Sekme adı ve raf başlığı ("Sanatçılar"). */
  label: string;
  /** `poster`: ilk 5 büyük görselli raf + yoğun liste. `bars`: yalnız çubuklu liste (görselsiz kaynaklar). */
  visual: 'poster' | 'bars';
  ratio?: PosterRatio;
  /** Sıralama ölçütü: `count` ya da `seconds` (API tablosuna göre). */
  rank: 'count' | 'seconds';
  /** Sayının birimi ("dinleme"); yoksa sayı gösterilmez (apps/domains: saatlik satır sayısı anlamsızdır). */
  countLabel?: string;
  /** İngilizce tekil birim ("play"); sayı 1 iken `countLabel` yerine. */
  countOne?: string;
  /** Raf kartı genişliği (px). */
  shelfWidth?: number;
  /** Yuvarlak görsel (sanatçı). */
  round?: boolean;
  /** Ad "Ana · Alt" biçimindeyse (parça, albüm, bölüm, kitap) ikiye ayrılır. */
  split?: boolean;
  /** Satırda `tmdb_id` varsa takip düğmesi gösterilir (yalnız `movies`/`shows`). */
  follow?: 'movie' | 'show';
  /** Satırda `image_event` varsa ayrıntı penceresini açar (`GET /v1/media/events/{id}/detail?scope=…`). */
  detailScope?: 'event' | 'show';
}

/** Hero'daki büyük sayı. */
export interface Stat {
  label: string;
  current: number | null | undefined;
  previous?: number | null;
  fmt: (n: number | null | undefined) => string;
  /** Günlük ortalama biçimi (varsayılan `fmt`). */
  avgFmt?: (n: number | null | undefined) => string;
  hint?: string;
}

export interface SeriesOption {
  label: string;
  metric: Metric | Metric[];
  unit: 'duration' | 'count';
  /** "dinleme" gibi; tooltip ve erişilebilir ad için. */
  noun?: string;
}

export interface SectionCtx {
  detail: StatsDetail;
  period: PeriodState;
}

export interface SectionConfig {
  source: SourceKey;
  section: 'music' | 'watch' | 'games' | 'books' | 'usage' | 'work';
  icon: LucideIcon;
  title: string;
  /** İlk sıralama hero'daki 1 numarayı verir. */
  rankings: RankSpec[];
  /** İlk öğe birincil sayıdır (karşılaştırma, günlük ortalama, en yoğun dönem ondan türer). */
  stats: (d: StatsDetail) => Stat[];
  series: SeriesOption[];
  seriesTitle?: string;
  /** Birincil sayı günlük ortalamaya uygun mu (kitaplar için değil). */
  average?: boolean;
  /** "Önceki dönem"/"en yoğun" kartlarında kullanılacak ad ("gün" yerine). */
  peakNoun?: string;
  /** Seri grafiğinin altına eklenen bölüm (kullanım: saat dağılımı ve cihazlar). */
  extra?: (ctx: SectionCtx) => ReactNode;
  /** Hero 1 numara etiketi ("Dönemin sanatçısı"). */
  leaderLabel: string;
}

export const RANK_PAGE = 25;
export const TOP_COUNT = 5;

export function splitName(name: string, on: boolean | undefined): { title: string; sub: string } {
  if (!on) return { title: name, sub: '' };
  const i = name.indexOf(' · ');
  return i < 0 ? { title: name, sub: '' } : { title: name.slice(0, i), sub: name.slice(i + 3) };
}

/** Satırın sıralama ölçütü değeri (bilinmeyen süre 0 sayılır). */
export function rankValue(row: RankingRow, spec: RankSpec): number {
  return spec.rank === 'seconds' ? (row.seconds ?? 0) : row.count;
}

/** Sayıya uyan birim: EN'de 1 için tekil. */
export function countUnit(spec: RankSpec, n: number): string {
  return isEn() && n === 1 && spec.countOne ? spec.countOne : spec.countLabel ?? '';
}

export function secondaryText(row: RankingRow, spec: RankSpec): string {
  if (spec.rank === 'seconds') {
    if (!spec.countLabel) return '';
    return `${row.estimated_count > 0 ? '~' : ''}${formatNumber(row.count)} ${countUnit(spec, row.count)}`;
  }
  return row.seconds !== null && row.seconds > 0 ? formatDuration(row.seconds) : '';
}

export function primaryText(row: RankingRow, spec: RankSpec): string {
  return spec.rank === 'seconds' ? formatDuration(row.seconds) : `${formatNumber(row.count)} ${countUnit(spec, row.count)}`.trim();
}

/** Dönemin geçmiş kısmındaki gün sayısı (içinde bulunulan dönemde bugüne kadar). */
export function elapsedDays(key: string, now: Date = new Date()): number {
  const p = parsePeriod(key);
  if (!p) return 0;
  const total = periodDays(key);
  const today = localToday(now);
  if (today >= p.start && today < p.end) return Math.round((today.getTime() - p.start.getTime()) / 86_400_000) + 1;
  return total;
}

export interface Peak { value: number; row: StatsSeriesRow }

export function peakRow(rows: StatsSeriesRow[], metricOf: (r: StatsSeriesRow) => number): Peak | null {
  let best: Peak | null = null;
  for (const row of rows) {
    const v = metricOf(row);
    if (v > 0 && (!best || v > best.value)) best = { value: v, row };
  }
  return best;
}

/** Seride etkinlik olan kova sayısı, toplam kova ve ardışık en uzun etkin kova dizisi (yalnız API serisinden). */
export function activity(rows: StatsSeriesRow[], metricOf: (r: StatsSeriesRow) => number): { active: number; total: number; longest: number } {
  let active = 0;
  let run = 0;
  let longest = 0;
  for (const r of rows) {
    if (metricOf(r) > 0) {
      active += 1;
      run += 1;
      longest = Math.max(longest, run);
    } else run = 0;
  }
  return { active, total: rows.length, longest };
}

/** Kovanın okunur adı: saat "13:00", gün "19 Kasım 2026", hafta "47. hafta", ay "Kasım". */
export function bucketTitle(row: StatsSeriesRow, bucket: PeriodBucket | null): string {
  switch (bucket) {
    case 'hour':
      return `${row.key.slice(11, 13)}:00`;
    case 'week':
      return weekName(Number(row.key.slice(-2)));
    case 'month':
      return monthName(Number(row.key.slice(5, 7)) - 1);
    default: {
      const d = parseDayKey(row.date);
      return d ? dayLabel(d) : row.date;
    }
  }
}

export const BUCKET_ADJ: Record<PeriodBucket, string> = byLang({ hour: ['Saatlik', 'Hourly'], day: ['Günlük', 'Daily'], week: ['Haftalık', 'Weekly'], month: ['Aylık', 'Monthly'] });
export const BUCKET_NOUN: Record<PeriodBucket, string> = byLang({ hour: ['saat', 'hour'], day: ['gün', 'day'], week: ['hafta', 'week'], month: ['ay', 'month'] });
/** Sayılan kova adı: TR yalın ("gün"), EN çoğul ("days"). */
export const BUCKET_NOUNS: Record<PeriodBucket, string> = byLang({ hour: ['saat', 'hours'], day: ['gün', 'days'], week: ['hafta', 'weeks'], month: ['ay', 'months'] });

/** Bölümde gösterilecek veri var mı? (Sıralama satırı ya da birincil sayı > 0.) */
export function hasData(d: StatsDetail, stats: Stat[]): boolean {
  if (Object.values(d.rankings).some((r) => (r?.length ?? 0) > 0)) return true;
  return stats.some((s) => (s.current ?? 0) > 0);
}
