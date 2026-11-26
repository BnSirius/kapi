import type { PeriodBucket, SeriesCountKey, SeriesSecondsKey, StatsSeriesRow, Total } from '../api/types';
import { isoWeekday, monthShort, parseDayKey } from './period';

export type Metric = { kind: 'seconds'; key: SeriesSecondsKey } | { kind: 'counts'; key: SeriesCountKey };

export function metricValue(row: StatsSeriesRow, m: Metric | Metric[]): number {
  const list = Array.isArray(m) ? m : [m];
  let sum = 0;
  for (const x of list) sum += (x.kind === 'seconds' ? row.seconds[x.key] : row.counts[x.key]) ?? 0;
  return sum;
}

/** Seri satırının kısa eksen etiketi: saat "13", gün "19", hafta "W47", ay "Kas". */
export function bucketLabel(row: StatsSeriesRow, bucket: PeriodBucket | null): string {
  switch (bucket) {
    case 'hour':
      return row.key.slice(11, 13);
    case 'week':
      return `H${row.key.slice(-2)}`;
    case 'month':
      return monthShort(Number(row.key.slice(5, 7)) - 1);
    default:
      return String(Number(row.date.slice(8, 10)));
  }
}

export interface ChartPoint { key: string; label: string; value: number }

export function seriesPoints(rows: StatsSeriesRow[], metric: Metric | Metric[], bucket: PeriodBucket | null): ChartPoint[] {
  return rows.map((r) => ({ key: r.key, label: bucketLabel(r, bucket), value: metricValue(r, metric) }));
}

/**
 * Saatlik seriden 7 (Pzt…Paz) × 24 matris: aynı hafta günü ve saatin değerleri toplanır.
 * Satır anahtarı yerel saat etiketidir (`2026-11-19T13`), saat dilimi dönüşümü gerekmez.
 */
export function buildRhythm(rows: StatsSeriesRow[], metric: Metric | Metric[]): number[][] {
  const grid = Array.from({ length: 7 }, () => new Array<number>(24).fill(0));
  for (const r of rows) {
    const day = parseDayKey(r.key.slice(0, 10));
    const hour = Number(r.key.slice(11, 13));
    if (!day || !Number.isInteger(hour) || hour < 0 || hour > 23) continue;
    grid[isoWeekday(day) - 1]![hour]! += metricValue(r, metric);
  }
  return grid;
}

/** Gün serisinden ısı haritası girdisi. */
export function dayValues(rows: StatsSeriesRow[], metric: Metric | Metric[]): Array<{ date: string; value: number }> {
  return rows.map((r) => ({ date: r.date, value: metricValue(r, metric) }));
}

/** Toplam satırının süresi (bilinmiyorsa null). */
export const totalSeconds = (t: Total | undefined): number | null => (t ? t.duration_s : null);
