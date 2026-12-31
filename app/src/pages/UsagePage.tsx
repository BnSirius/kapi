import { useMemo } from 'react';
import { useStatsSeries, type SeriesParams, type StatsSeriesRow } from '../api';
import { BarSeries, RhythmDots, SectionHeader, Skeleton, ErrorState } from '../components';
import { formatDuration } from '../lib/format';
import { addDays, formatDayKey, type ParsedPeriod } from '../lib/period';
import { buildRhythm, type ChartPoint } from '../lib/series';
import { SOURCES } from '../lib/sources';
import { RankList } from './sections/Ranking';
import { SectionPage, type RankSpec, type SectionConfig, type SectionCtx } from './sections/SectionPage';
import { L } from '../lib/i18n';

/**
 * `/v1/stats/detail/usage` (ActivityWatch): `usage.{app,domain}` (toplanıp "ekran süresi" yapılmaz),
 * `rankings.{apps,domains}` (süre), `rankings.devices` (yalnız görünüm cihaz adına izin veriyorsa),
 * seri `app`/`domain` saniyesi. Saat dağılımı `/v1/stats/series?bucket=hour` ile gelir.
 */
const devices = (): RankSpec => ({ kind: 'devices', label: L('Cihazlar', 'Devices'), visual: 'bars', rank: 'seconds' });

/**
 * Saatlik seri en çok 400 kova verir: gün ve hafta tek istek, ay iki yarım aralık (16 + kalan gün);
 * yıl için saatlik dağılım istenmez.
 */
export function hourRanges(p: ParsedPeriod): SeriesParams[] {
  if (p.kind === 'day' || p.kind === 'week') return [{ period: p.key, bucket: 'hour' }];
  if (p.kind === 'month') {
    const mid = addDays(p.start, 16);
    return [
      { start: formatDayKey(p.start), end: formatDayKey(mid), bucket: 'hour' },
      { start: formatDayKey(mid), end: formatDayKey(p.end), bucket: 'hour' },
    ];
  }
  return [];
}

/** 24 saatlik toplam (uygulama saniyesi). */
export function hourOfDayPoints(rows: StatsSeriesRow[]): ChartPoint[] {
  const sums = new Array<number>(24).fill(0);
  for (const r of rows) {
    const h = Number(r.key.slice(11, 13));
    if (Number.isInteger(h) && h >= 0 && h < 24) sums[h]! += r.seconds.app ?? 0;
  }
  return sums.map((value, h) => {
    const hh = String(h).padStart(2, '0');
    return { key: `${hh}:00`, label: hh, value };
  });
}

function HourSection({ period }: { period: SectionCtx['period'] }) {
  const ranges = useMemo(() => hourRanges(period.parsed), [period.parsed]);
  const a = useStatsSeries(ranges[0] ?? null);
  const b = useStatsSeries(ranges[1] ?? null);
  if (ranges.length === 0) {
    return (
      <section className="k-card k-sec-chart" aria-label={L('Saatlere göre dağılım', 'By hour of day')}>
        <SectionHeader title={L('Günün saatleri', 'Hours of the day')} subtitle={L('Saatlik dağılım gün, hafta ve ay dönemlerinde gösterilir.', 'The hourly breakdown is shown for days, weeks and months.')} />
      </section>
    );
  }
  const err = a.error ?? b.error;
  if (err && !(a.data && (ranges.length < 2 || b.data))) return <ErrorState error={err} title={L('Saat dağılımı alınamadı', 'Could not load the hourly breakdown')} onRetry={() => { a.refetch(); b.refetch(); }} />;
  if (!a.data || (ranges.length > 1 && !b.data)) {
    return <Skeleton variant="block" height={368} />;
  }
  const rows = [...a.data.series, ...(b.data?.series ?? [])];
  const points = hourOfDayPoints(rows);
  const grid = period.kind === 'day' ? null : buildRhythm(rows, { kind: 'seconds', key: 'app' });
  return (
    <>
      <section className="k-card k-sec-chart" aria-label={L('Saatlere göre dağılım', 'By hour of day')}>
        <SectionHeader title={L('Günün saatleri', 'Hours of the day')} subtitle={L('Uygulama süresinin saate göre toplamı', 'App time summed by hour')} />
        <BarSeries data={points} source="usage" height={260} formatValue={(v) => formatDuration(v)} ariaLabel={L('Saatlere göre uygulama süresi', 'App time by hour')} />
      </section>
      {grid && (
        <div className="k-card k-sec-rhythm">
          <SectionHeader level={3} title={L('Haftanın ritmi', 'Weekly rhythm')} subtitle={L('Gün ve saate göre yoğunluk', 'Activity by day and hour')} />
          <RhythmDots grid={grid} source="usage" formatValue={(v) => formatDuration(v)} />
        </div>
      )}
    </>
  );
}

function DeviceSection({ detail }: { detail: SectionCtx['detail'] }) {
  const rows = detail.rankings.devices;
  if (!rows || rows.length === 0) return null;
  const total = rows.reduce((s, r) => s + (r.seconds ?? 0), 0);
  return (
    <section className="k-card" aria-label={L('Cihaz kırılımı', 'Device breakdown')}>
      <SectionHeader title={L('Cihazlar', 'Devices')} subtitle={L('Uygulama süresinin cihazlara dağılımı', 'App time split across devices')} />
      <RankList rows={rows} spec={devices()} source="usage" total={total} label={L('Cihaz kırılımı', 'Device breakdown')} />
    </section>
  );
}

const config = (): SectionConfig => ({
  source: 'usage',
  section: 'usage',
  icon: SOURCES.usage.icon,
  title: L('Kullanım', 'Usage'),
  leaderLabel: L('Dönemin en çok kullanılan uygulaması', 'Top app of the period'),
  rankings: [
    { kind: 'apps', label: L('Uygulamalar', 'Apps'), visual: 'bars', rank: 'seconds' },
    { kind: 'domains', label: L('Alan adları', 'Domains'), visual: 'bars', rank: 'seconds' },
  ],
  stats: (d) => [
    { label: L('Uygulama süresi', 'App time'), current: d.usage?.app, previous: d.comparison?.usage?.app, fmt: (n) => formatDuration(n) },
    {
      label: L('Alan adı süresi', 'Domain time'), current: d.usage?.domain, previous: d.comparison?.usage?.domain, fmt: (n) => formatDuration(n),
      hint: L('uygulama süresine eklenmez', 'not added to app time'),
    },
  ],
  series: [
    { label: L('Uygulama', 'App'), metric: { kind: 'seconds', key: 'app' }, unit: 'duration' },
    { label: L('Alan adı', 'Domain'), metric: { kind: 'seconds', key: 'domain' }, unit: 'duration' },
  ],
  extra: ({ detail, period }) => (
    <div className="k-sec-grid k-sec-usage">
      <HourSection period={period} />
      <DeviceSection detail={detail} />
    </div>
  ),
});

export function UsagePage() {
  const c = useMemo(config, []);
  return <SectionPage config={c} />;
}
