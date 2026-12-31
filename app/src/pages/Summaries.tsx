import { Clock3, Flame, Sparkles, Sun } from 'lucide-react';
import { useMemo, useState } from 'react';
import { Link, useLocation } from 'react-router';
import { useStatsSeries, useStatsSummary } from '../api/hooks';
import type { RankingRow, RankingKind, StatsSeriesRow, StatsSummary } from '../api/types';
import {
  BarSeries, EmptyState, ErrorState, Hero, Poster, RhythmDots, SectionHeader, Skeleton, type PosterRatio,
} from '../components';
import { computeDelta, formatDelta, formatDuration, formatNumber } from '../lib/format';
import { compareLabelFor, dayMonthLabel, isoWeekday, monthName, parseDayKey, weekdaysMonFirst, weekdaysShortMonFirst } from '../lib/period';
import { buildRhythm, metricValue, seriesPoints } from '../lib/series';
import { SOURCES, type SourceKey } from '../lib/sources';
import { usePeriod, type PeriodState } from '../shell/usePeriod';
import {
  ACTIVITY, ACTIVITY_KEYS, activitySource, isEmptySummary, rankLabel, type ActivityKey,
} from './OverviewLib';
import { PeriodSentence, Reveal, Segment } from './OverviewKit';
import { wrappedPath } from '../lib/wrapped';
import { L } from '../lib/i18n';


// ---- Kapak -----------------------------------------------------------------------------------

function Cover({ summary, period }: { summary: StatsSummary; period: PeriodState }) {
  const backdrop = TOP_CONFIG.map(({ kind }) => summary.rankings[kind]?.[0]?.image_event).find(Boolean);
  const isYear = period.kind === 'year';
  const { search } = useLocation();
  const year = period.parsed.start.getUTCFullYear();
  return (
    <Hero size="lg" className="sm-cover" backdropEventId={backdrop}>
      <div className="sm-cover__body">
        <p className="k-eyebrow sm-cover__eyebrow">{isYear ? L('Yıl özeti', 'Year in review') : L('Ay özeti', 'Month in review')}</p>
        <h2 className="sm-cover__title" aria-label={period.label}>
          {isYear ? (
            <span className="sm-cover__year">{year}</span>
          ) : (
            <>
              <span className="sm-cover__month">{monthName(period.parsed.start.getUTCMonth())}</span>
              <span className="sm-cover__year sm-cover__year--sub">{year}</span>
            </>
          )}
        </h2>
        <PeriodSentence summary={summary} periodKey={period.key} className="sm-cover__sentence" />
        {isYear && (
          <Link className="k-btn sm-cover__wrapped" to={wrappedPath(year, search)}>
            <Sparkles size={16} aria-hidden="true" /> {L(`${year} sunumunu aç`, `Open ${year} Wrapped`)}
          </Link>
        )}
      </div>
    </Hero>
  );
}

// ---- En çok kartları -------------------------------------------------------------------------

type TopCfg = { source: SourceKey; kind: RankingKind; title: string; unit: string; ratio: PosterRatio };
/** `title`/`unit` getter'dır: okunduğu anda geçerli dilde döner. */
const top = (source: SourceKey, kind: RankingKind, title: [string, string], unit: [string, string], ratio: PosterRatio): TopCfg =>
  ({ source, kind, ratio, get title() { return L(...title); }, get unit() { return L(...unit); } });

const TOP_CONFIG: TopCfg[] = [
  top('music', 'artists', ['En çok dinlediğin sanatçı', 'Top artist'], ['dinleme', 'plays'], '1:1'),
  top('watch', 'shows', ['En çok izlediğin dizi', 'Top show'], ['izleme', 'watches'], '2:3'),
  top('games', 'games', ['En çok oynadığın oyun', 'Top game'], ['oturum', 'sessions'], '16:9'),
  top('books', 'books', ['Okuduğun kitap', 'Books you read'], ['kayıt', 'entries'], '2:3'),
  top('usage', 'apps', ['En çok kullandığın uygulama', 'Top app'], ['saatlik kayıt', 'hourly entries'], '1:1'),
  top('work', 'projects', ['En çok çalıştığın proje', 'Top project'], ['görev-gün', 'task-days'], '1:1'),
];

const weight = (r: RankingRow) => (r.seconds && r.seconds > 0 ? r.seconds : r.count);

function TopCard({ cfg, rows }: { cfg: (typeof TOP_CONFIG)[number]; rows: RankingRow[] }) {
  const [first, ...rest] = rows;
  if (!first) return null;
  const list = rest.slice(0, 4);
  const max = Math.max(1, weight(first));
  const meta = SOURCES[cfg.source];
  const Icon = meta.icon;
  return (
    <article className="sm-top" data-source={cfg.source}>
      <header className="sm-top__head">
        <span className="sm-top__icon" aria-hidden="true"><Icon size={16} /></span>
        <h3 className="sm-top__title">{cfg.title}</h3>
      </header>
      <div className="sm-top__lead">
        <div className="sm-top__art" data-ratio={cfg.ratio}>
          <Poster eventId={first.image_event} title={first.name} source={cfg.source} ratio={cfg.ratio} hover={false} />
        </div>
        <div className="sm-top__leadtext">
          <span className="sm-top__rank k-num" aria-hidden="true">01</span>
          <p className="sm-top__name" title={first.name}>{first.name}</p>
          <p className="sm-top__meta k-num">
            {first.seconds && first.seconds > 0 ? `${formatDuration(first.seconds)} · ` : ''}{formatNumber(first.count)} {cfg.unit}
          </p>
        </div>
      </div>
      {list.length > 0 && (
        <ol className="sm-top__list" start={2}>
          {list.map((r, i) => (
            <li key={r.name} className="sm-row">
              <span className="sm-row__no k-num" aria-hidden="true">{rankLabel(i + 1)}</span>
              <span className="sm-row__name" title={r.name}>{r.name}</span>
              <span className="sm-row__val k-num">{r.seconds && r.seconds > 0 ? formatDuration(r.seconds) : formatNumber(r.count)}</span>
              <span className="sm-row__bar" aria-hidden="true"><span className="sm-row__fill" style={{ width: `${Math.max(4, (weight(r) / max) * 100)}%` }} /></span>
            </li>
          ))}
        </ol>
      )}
    </article>
  );
}

// ---- Önceki döneme göre ----------------------------------------------------------------------

interface ChangeRow { source: SourceKey; label: string; now: number | null; before: number | null; fmt: (n: number | null) => string }

function changeRows(s: StatsSummary): ChangeRow[] {
  const t = s.totals;
  const c = s.comparison?.totals;
  const dur = (n: number | null) => formatDuration(n);
  const cnt = (n: number | null) => formatNumber(n);
  const pick = (x: { duration_s: number | null; count: number } | undefined): number | null => (x ? x.duration_s ?? x.count : null);
  return [
    { source: 'music', label: L('Müzik', 'Music'), now: pick(t.listen), before: c ? pick(c.listen) : null, fmt: t.listen?.duration_s != null ? dur : cnt },
    { source: 'watch', label: L('İzleme', 'Watching'), now: t.watch?.count ?? null, before: c ? c.watch?.count ?? null : null, fmt: cnt },
    { source: 'games', label: L('Oyun', 'Games'), now: pick(t.game), before: c ? pick(c.game) : null, fmt: t.game?.duration_s != null ? dur : cnt },
    { source: 'books', label: L('Kitap', 'Books'), now: t.read?.count ?? null, before: c ? c.read?.count ?? null : null, fmt: cnt },
    { source: 'usage', label: L('Ekran süresi', 'Screen time'), now: s.usage.app, before: s.comparison?.usage?.app ?? null, fmt: dur },
    { source: 'work', label: L('Çalışma', 'Work'), now: pick(t.work), before: c ? pick(c.work) : null, fmt: t.work?.duration_s != null ? dur : cnt },
  ];
}

function Changes({ summary, period }: { summary: StatsSummary; period: PeriodState }) {
  const rows = changeRows(summary).filter((r) => (r.now ?? 0) > 0 || (r.before ?? 0) > 0);
  if (!summary.comparison || rows.length === 0) return null;
  return (
    <section aria-label={L('Önceki döneme göre', 'Compared with the previous period')}>
      <SectionHeader title={L('Geçen döneme göre', 'Versus last period')} subtitle={L(`Karşılaştırma: ${compareLabelFor(period.kind, summary.comparison?.partial)}`, `Comparison: ${compareLabelFor(period.kind, summary.comparison?.partial)}`)} />
      <div className="sm-changes">
        {rows.map((r, i) => {
          const d = computeDelta(r.now, r.before);
          const tone = !d || d.dir === 'flat' || d.dir === 'new' ? 'flat' : d.dir === 'up' ? 'pos' : 'neg';
          const max = Math.max(1, r.now ?? 0, r.before ?? 0);
          return (
            <Reveal key={r.source} delay={0.04 * i} className="sm-change-wrap">
              <div className="sm-change" data-source={r.source}>
                <div className="sm-change__head">
                  <span className="sm-change__label">{r.label}</span>
                  <span className="sm-change__delta k-num" data-tone={tone}>{formatDelta(d)}</span>
                </div>
                <div className="sm-change__bars" aria-hidden="true">
                  <span className="sm-change__bar sm-change__bar--now" style={{ width: `${((r.now ?? 0) / max) * 100}%` }} />
                  <span className="sm-change__bar sm-change__bar--before" style={{ width: `${((r.before ?? 0) / max) * 100}%` }} />
                </div>
                <div className="sm-change__vals k-num">
                  <span><b>{r.fmt(r.now)}</b> {L('bu dönem', 'this period')}</span>
                  <span className="k-muted">{r.fmt(r.before)} {L('önce', 'before')}</span>
                </div>
              </div>
            </Reveal>
          );
        })}
      </div>
    </section>
  );
}

// ---- En yoğun gün / saat ---------------------------------------------------------------------

interface Peaks { day: { date: string; value: number } | null; weekdays: number[]; hour: number | null; grid: number[][] | null }

export function computePeaks(dayRows: StatsSeriesRow[], hourRows: StatsSeriesRow[] | null): Peaks {
  const metric = ACTIVITY.all.metric;
  let day: Peaks['day'] = null;
  const weekdays = new Array<number>(7).fill(0);
  for (const r of dayRows) {
    const v = metricValue(r, metric);
    if (v > 0 && (!day || v > day.value)) day = { date: r.date, value: v };
    const d = parseDayKey(r.date);
    if (d) weekdays[isoWeekday(d) - 1]! += v;
  }
  let hour: number | null = null;
  let grid: number[][] | null = null;
  if (hourRows) {
    grid = buildRhythm(hourRows, metric);
    const byHour = new Array<number>(24).fill(0);
    for (const row of grid) row.forEach((v, h) => { byHour[h]! += v; });
    const best = Math.max(...byHour);
    if (best > 0) hour = byHour.indexOf(best);
  }
  return { day, weekdays, hour, grid };
}

const hh = (h: number) => String(h).padStart(2, '0');

function Highlights({ peaks, period }: { peaks: Peaks; period: PeriodState }) {
  const maxWd = Math.max(...peaks.weekdays);
  const bestWd = maxWd > 0 ? peaks.weekdays.indexOf(maxWd) : -1;
  const dayDate = peaks.day ? parseDayKey(peaks.day.date) : null;
  return (
    <section aria-label={L('En yoğun zamanlar', 'Busiest times')}>
      <SectionHeader title={L('En yoğun zamanların', 'Your busiest times')} subtitle={L('Müzik, izleme, oyun, kitap ve çalışma süresi birlikte', 'Music, watching, games, books and work combined')} />
      <div className="sm-peaks">
        <div className="sm-peak" data-tone="a">
          <Flame size={18} aria-hidden="true" />
          <p className="sm-peak__label">{L('En yoğun gün', 'Busiest day')}</p>
          <p className="sm-peak__value">{dayDate ? dayMonthLabel(dayDate, true) : '—'}</p>
          <p className="sm-peak__sub k-num">{peaks.day ? formatDuration(peaks.day.value) : L('veri yok', 'no data')}</p>
        </div>
        <div className="sm-peak" data-tone="b">
          <Clock3 size={18} aria-hidden="true" />
          <p className="sm-peak__label">{L('En yoğun saat', 'Busiest hour')}</p>
          <p className="sm-peak__value k-num">{peaks.hour !== null ? `${hh(peaks.hour)}:00–${hh((peaks.hour + 1) % 24)}:00` : '—'}</p>
          <p className="sm-peak__sub">{period.kind === 'year' ? L('yıl için saat dökümü yok', 'no hourly data for a year') : L('günün en yoğun dilimi', 'busiest time of day')}</p>
        </div>
        <div className="sm-peak" data-tone="c">
          <Sun size={18} aria-hidden="true" />
          <p className="sm-peak__label">{L('En aktif gün türü', 'Most active weekday')}</p>
          <p className="sm-peak__value">{bestWd >= 0 ? weekdaysMonFirst()[bestWd] : '—'}</p>
          <p className="sm-peak__sub k-num">{bestWd >= 0 ? L(`toplam ${formatDuration(maxWd)}`, `${formatDuration(maxWd)} total`) : L('veri yok', 'no data')}</p>
        </div>
      </div>
      <div className="sm-peaks__charts">
        <div className="k-card sm-weekdays">
          <h3 className="ov-panel__title">{L('Haftanın günlerine dağılım', 'By day of the week')}</h3>
          <div className="sm-weekdays__bars" role="img" aria-label={L('Haftanın günlerine göre toplam süre', 'Total time by day of the week')}>
            {peaks.weekdays.map((v, i) => (
              <div key={weekdaysShortMonFirst()[i]} className="sm-wd" data-best={i === bestWd}>
                <span className="sm-wd__track"><span className="sm-wd__fill" style={{ height: `${maxWd > 0 ? Math.max(3, (v / maxWd) * 100) : 3}%` }} title={formatDuration(v)} /></span>
                <span className="sm-wd__label">{weekdaysShortMonFirst()[i]}</span>
              </div>
            ))}
          </div>
        </div>
        {peaks.grid && (
          <div className="k-card sm-rhythm">
            <h3 className="ov-panel__title">{L('Gün ve saat ritmi', 'Day and hour rhythm')}</h3>
            <RhythmDots grid={peaks.grid} formatValue={(v) => formatDuration(v)} />
          </div>
        )}
      </div>
    </section>
  );
}

// ---- Seri grafiği ----------------------------------------------------------------------------

function SeriesSection({ summary, period }: { summary: StatsSummary; period: PeriodState }) {
  const [act, setAct] = useState<ActivityKey>('all');
  const points = useMemo(() => seriesPoints(summary.series, ACTIVITY[act].metric, summary.period.bucket), [summary, act]);
  return (
    <section aria-label={L('Seri', 'Series')}>
      <SectionHeader
        title={period.kind === 'year' ? L('Ay ay yılın', 'Your year, month by month') : L('Gün gün ayın', 'Your month, day by day')} subtitle={L('Toplam süre', 'Total time')}
        action={<Segment label={L('Etkinlik türü', 'Activity type')} value={act} onChange={setAct} options={ACTIVITY_KEYS.map((k) => ({ value: k, label: ACTIVITY[k].label }))} />}
      />
      <div className="k-card sm-series">
        <BarSeries data={points} source={activitySource(act)} height={250} formatValue={(v) => formatDuration(v)} ariaLabel={L('Dönem serisi', 'Period series')} />
      </div>
    </section>
  );
}

// ---- Sayfa -----------------------------------------------------------------------------------

/** Yıl özeti: yalnız yıl (nav.ts `kinds: ['year']`; ay ve gün özetleri Genel bakış'tadır). */
function SummariesBody({ period }: { period: PeriodState }) {
  const summary = useStatsSummary({ ...period.params, limit: 5 });
  // Yılın gün serisi (366 kova): en yoğun gün ve gün türü buradan çıkar.
  const daySeries = useStatsSeries({ period: period.key, bucket: 'day' });
  const dayRows = daySeries.data?.series;
  const peaks = useMemo(() => (dayRows ? computePeaks(dayRows, null) : null), [dayRows]);

  if (summary.loading) {
    return (
      <div className="sm-skel" aria-busy="true" aria-label={L('Yükleniyor', 'Loading')}>
        <Skeleton variant="block" height={300} />
        <div className="sm-skel__row">{[0, 1, 2].map((i) => <Skeleton key={i} variant="block" height={280} />)}</div>
      </div>
    );
  }
  if (summary.error) return <ErrorState error={summary.error} onRetry={summary.refetch} />;
  const s = summary.data;
  if (!s) return null;
  if (isEmptySummary(s)) return <EmptyState title={L('Bu dönemde özet çıkarılacak veri yok', 'Not enough data for a recap')} description={L(`${period.label} için hiçbir kaynaktan kayıt bulunamadı. Başka bir dönem seçebilirsin.`, `No source has records for ${period.label}. Try another period.`)} />;

  return (
    <>
      <Reveal><Cover summary={s} period={period} /></Reveal>
      <section aria-label={L('En çok', 'Top')}>
        <SectionHeader title={L('Yılın en çokları', 'Top of the year')} subtitle={L('Her kaynaktan öne çıkanlar', 'Highlights from every source')} />
        <div className="sm-tops">
          {TOP_CONFIG.map((cfg, i) => {
            const rows = s.rankings[cfg.kind] ?? [];
            return rows.length > 0 ? <Reveal key={cfg.kind} delay={0.05 * i}><TopCard cfg={cfg} rows={rows} /></Reveal> : null;
          })}
        </div>
      </section>
      <Changes summary={s} period={period} />
      {peaks ? <Highlights peaks={peaks} period={period} /> : daySeries.error ? <ErrorState error={daySeries.error} onRetry={daySeries.refetch} /> : <Skeleton variant="block" height={200} />}
      <SeriesSection summary={s} period={period} />
    </>
  );
}

export function Summaries() {
  const period = usePeriod();
  return <div className="k-page sm-page"><SummariesBody period={period} /></div>;
}
