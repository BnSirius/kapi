import { motion, useReducedMotion } from 'motion/react';
import { useCallback, useMemo, useRef, useState, type ReactNode } from 'react';
import { useStatsDetail, type StatsDetail } from '../../api';
import {
  AreaSeries, BarSeries, CountUp, EmptyState, ErrorState, Hero, MediaDetailModal, Poster, SectionHeader, Skeleton, StatCard,
  type MediaDetailTarget,
} from '../../components';
import { computeDelta, formatDelta, formatDuration, formatNumber } from '../../lib/format';
import { compareLabelFor, periodDays } from '../../lib/period';
import { metricValue, seriesPoints } from '../../lib/series';
import { SOURCES } from '../../lib/sources';
import { usePeriod, type PeriodState } from '../../shell/usePeriod';
import { RankingBoard, type OpenDetailFn } from './Ranking';
import {
  BUCKET_ADJ, BUCKET_NOUN, BUCKET_NOUNS, activity, bucketTitle, elapsedDays, hasData, peakRow, splitName, type SectionConfig, type Stat,
} from './model';
import { L, locale, plural } from '../../lib/i18n';
import { EmptyHint, emptyAction } from '../../shell/EmptyHint';

export type { SectionConfig, RankSpec, Stat, SeriesOption, SectionCtx } from './model';

/** Bölüm sayfaları sıralamayı 100 satıra kadar ister (ilk 5 raf + devamı liste). */
const DETAIL_LIMIT = 100;

function Reveal({ children, i = 0, className }: { children: ReactNode; i?: number; className?: string }) {
  const reduce = useReducedMotion();
  return (
    <motion.div
      className={className}
      initial={reduce ? false : { opacity: 0, y: 16 }}
      animate={{ opacity: 1, y: 0 }}
      transition={{ duration: 0.45, delay: reduce ? 0 : Math.min(i, 6) * 0.07, ease: [0.22, 1, 0.36, 1] }}
    >
      {children}
    </motion.div>
  );
}

function deltaTone(dir: string): 'pos' | 'neg' | 'flat' {
  return dir === 'up' ? 'pos' : dir === 'down' ? 'neg' : 'flat';
}

function HeroStat({ stat, compareLabel }: { stat: Stat; compareLabel: string }) {
  const delta = computeDelta(stat.current, stat.previous);
  return (
    <div className="k-sec-hero__stat">
      <dt>{stat.label}</dt>
      <dd className="k-num"><CountUp value={stat.current} format={stat.fmt} duration={1100} /></dd>
      {delta && (
        <span className="k-sec-hero__delta" data-tone={deltaTone(delta.dir)}>
          {formatDelta(delta)} <span>{compareLabel}</span>
        </span>
      )}
      {!delta && stat.hint && <span className="k-sec-hero__hint">{stat.hint}</span>}
    </div>
  );
}

function SectionHero({ config, detail, stats, period, onOpenDetail }: { config: SectionConfig; detail: StatsDetail; stats: Stat[]; period: PeriodState; onOpenDetail?: OpenDetailFn }) {
  const lead = config.rankings[0];
  const leader = lead ? detail.rankings[lead.kind]?.[0] : undefined;
  const Icon = config.icon;
  const name = leader && lead ? splitName(leader.name, lead.split) : null;
  const canOpenLeader = Boolean(onOpenDetail && lead?.detailScope && leader?.image_event && name);
  return (
    <Hero source={config.source} size="lg" backdropEventId={lead?.visual === 'poster' ? leader?.image_event : undefined} className="k-sec-hero">
      <div className="k-sec-hero__top">
        <span className="k-eyebrow k-sec-hero__eyebrow">
          <Icon size={14} aria-hidden="true" /> {config.title}
        </span>
        <span className="k-sec-hero__period">{period.label}</span>
      </div>
      <div className={canOpenLeader ? 'k-sec-hero__main k-sec-hero__main--interactive' : 'k-sec-hero__main'}>
        {leader && lead && name && lead.visual === 'poster' && (
          <div className="k-sec-hero__art" data-ratio={lead.ratio ?? '2:3'}>
            <Poster title={name.title} source={config.source} ratio={lead.ratio ?? '2:3'} eventId={leader.image_event} hover={canOpenLeader} />
          </div>
        )}
        <div className="k-sec-hero__text">
          {leader && name ? (
            <>
              <p className="k-sec-hero__kicker">{config.leaderLabel}</p>
              <h2 className="k-display k-sec-hero__title" title={leader.name}>
                {canOpenLeader ? (
                  <button
                    type="button"
                    className="k-sec-hero__trigger"
                    aria-label={L(`Ayrıntılar: ${leader.name}`, `Details: ${leader.name}`)}
                    onClick={(e) => onOpenDetail!({ eventId: leader.image_event!, scope: lead!.detailScope, fallbackTitle: name.title, source: config.source }, e.currentTarget)}
                  >
                    {name.title}
                  </button>
                ) : name.title}
              </h2>
              {name.sub && <p className="k-sec-hero__sub">{name.sub}</p>}
            </>
          ) : (
            <h2 className="k-display k-sec-hero__title">{config.title}</h2>
          )}
        </div>
      </div>
      <dl className="k-sec-hero__stats">
        {stats.slice(0, 3).map((s) => (
          <HeroStat key={s.label} stat={s} compareLabel={compareLabelFor(period.kind, detail.comparison?.partial)} />
        ))}
      </dl>
    </Hero>
  );
}

function Kpis({ config, detail, stats, period }: { config: SectionConfig; detail: StatsDetail; stats: Stat[]; period: PeriodState }) {
  const main = stats[0];
  const cards: ReactNode[] = [];
  const Icon = config.icon;
  const prevKey = detail.comparison?.period.key ?? null;
  if (main && config.average !== false && main.current !== null && main.current !== undefined && period.kind !== 'day') {
    const days = Math.max(1, elapsedDays(period.key));
    // Süren dönem karşılaştırmasında önceki dönem kısalmıştır (`partial`): ortalama kısalan aralığın gün sayısına bölünür.
    const cmpPeriod = detail.comparison?.period;
    const prevDays = detail.comparison?.partial && cmpPeriod
      ? Math.max(1, Math.round((Date.parse(cmpPeriod.end) - Date.parse(cmpPeriod.start)) / 86_400_000))
      : prevKey ? periodDays(prevKey) : 0;
    const prev = main.previous !== null && main.previous !== undefined && prevDays > 0 ? main.previous / prevDays : undefined;
    cards.push(
      <StatCard
        key="avg"
        icon={Icon}
        label={L('Günlük ortalama', 'Daily average')}
        value={<CountUp value={main.current / days} format={main.avgFmt ?? main.fmt} />}
        hint={L(`${formatNumber(days)} gün üzerinden`, `over ${formatNumber(days)} ${plural(days, 'day', 'days')}`)}
        source={config.source}
        current={main.current / days}
        previous={prev}
        compareLabel={compareLabelFor(period.kind, detail.comparison?.partial)}
      />,
    );
  }
  const opt = config.series[0];
  const bucket = detail.period.bucket;
  if (opt && bucket && detail.series.length > 0) {
    // Hero'daki "önceki döneme göre" farkı tekrarlanmaz; bunun yerine etkinliğin dönem içindeki dağılımı.
    const act = activity(detail.series, (r) => metricValue(r, opt.metric));
    if (act.active > 0) {
      cards.push(
        <StatCard
          key="active"
          icon={Icon}
          label={L(`Aktif ${BUCKET_NOUN[bucket]}`, `Active ${BUCKET_NOUNS[bucket]}`)}
          value={<CountUp value={act.active} format={(n) => formatNumber(n ?? 0)} />}
          hint={
            L(`${formatNumber(act.total)} ${BUCKET_NOUN[bucket]} içinde`, `of ${formatNumber(act.total)} ${BUCKET_NOUNS[bucket]}`)
            + (act.longest > 1 ? L(` · en uzun seri ${formatNumber(act.longest)}`, ` · longest streak ${formatNumber(act.longest)}`) : '')
          }
          source={config.source}
        />,
      );
    }
    const peak = peakRow(detail.series, (r) => metricValue(r, opt.metric));
    if (peak) {
      cards.push(
        <StatCard
          key="peak"
          icon={Icon}
          label={L(`En yoğun ${config.peakNoun ?? BUCKET_NOUN[bucket]}`, `Busiest ${config.peakNoun ?? BUCKET_NOUN[bucket]}`)}
          value={opt.unit === 'duration' ? formatDuration(peak.value) : formatNumber(peak.value)}
          hint={bucketTitle(peak.row, bucket)}
          source={config.source}
        />,
      );
    }
  }
  stats.slice(3).forEach((s) => {
    cards.push(
      <StatCard key={s.label} icon={Icon} label={s.label} value={<CountUp value={s.current} format={s.fmt} />} hint={s.hint} source={config.source} current={s.current} previous={s.previous} compareLabel={compareLabelFor(period.kind, detail.comparison?.partial)} />,
    );
  });
  if (cards.length === 0) return null;
  return (
    <section aria-label={L('Öne çıkan sayılar', 'Key numbers')} className="k-grid-stats k-sec-kpis">
      {cards}
    </section>
  );
}

function SeriesSection({ config, detail }: { config: SectionConfig; detail: StatsDetail }) {
  const [idx, setIdx] = useState(0);
  const opt = config.series[idx] ?? config.series[0];
  const bucket = detail.period.bucket;
  const points = useMemo(() => (opt ? seriesPoints(detail.series, opt.metric, bucket) : []), [detail.series, opt, bucket]);
  if (!opt || points.length === 0) return null;
  const fmt = opt.unit === 'duration' ? (v: number) => formatDuration(v) : (v: number) => formatNumber(v);
  const Chart = bucket === 'day' && points.length >= 8 ? AreaSeries : BarSeries;
  return (
    <section className="k-card k-sec-chart" aria-label={L('Zaman serisi', 'Time series')}>
      <SectionHeader
        title={config.seriesTitle ?? L('Zaman içinde', 'Over time')}
        subtitle={bucket ? `${BUCKET_ADJ[bucket]} ${opt.label.toLocaleLowerCase(locale())}` : opt.label}
        action={
          config.series.length > 1 ? (
            <div className="k-seg" role="group" aria-label={L('Ölçü', 'Measure')}>
              {config.series.map((o, i) => (
                <button key={o.label} type="button" className="k-seg__btn" aria-pressed={i === idx} onClick={() => setIdx(i)}>
                  {o.label}
                </button>
              ))}
            </div>
          ) : undefined
        }
      />
      <Chart data={points} source={config.source} height={240} formatValue={fmt} ariaLabel={L(`${opt.label} grafiği`, `${opt.label} chart`)} />
    </section>
  );
}

function SectionSkeleton({ config }: { config: SectionConfig }) {
  return (
    <div className="k-page k-sec" data-source={config.source} aria-busy="true" aria-label={L(`${config.title} yükleniyor`, `Loading ${config.title}`)}>
      <Skeleton variant="block" height={380} />
      <div className="k-grid-stats">
        {[0, 1, 2].map((i) => (
          <Skeleton key={i} variant="block" height={128} />
        ))}
      </div>
      <Skeleton variant="block" height={300} />
      <div className="k-sec-skelshelf">
        {[0, 1, 2, 3, 4].map((i) => (
          <Skeleton key={i} variant="poster" />
        ))}
      </div>
    </div>
  );
}

/**
 * Altı bölüm sayfasının ortak iskeleti: hero (dönemin 1 numarası + büyük sayılar), KPI şeridi,
 * seri grafiği, sayfaya özel ek bölüm ve sıralamalar. Veri `useStatsDetail(section)` ile tek istekte gelir
 * (yanıtın `series`i dönemin varsayılan kovasıdır; ayrı `/series` isteği gerekmez).
 */
export function SectionPage({ config }: { config: SectionConfig }) {
  const period = usePeriod();
  const params = useMemo(() => ({ period: period.key, compare: period.compare, limit: DETAIL_LIMIT }), [period.key, period.compare]);
  const q = useStatsDetail(config.section, params);
  const [detailTarget, setDetailTarget] = useState<MediaDetailTarget | null>(null);
  const returnFocusRef = useRef<HTMLElement | null>(null);
  const hasDetailModal = useMemo(() => config.rankings.some((r) => Boolean(r.detailScope)), [config.rankings]);

  const openDetail = useCallback<OpenDetailFn>((target, triggerEl) => {
    returnFocusRef.current = triggerEl;
    setDetailTarget(target);
  }, []);
  const closeDetail = useCallback(() => {
    setDetailTarget(null);
  }, []);

  if (q.error && !q.data) {
    return (
      <div className="k-page k-sec" data-source={config.source}>
        <ErrorState error={q.error} onRetry={q.refetch} />
      </div>
    );
  }
  const detail = q.data;
  if (!detail) return <SectionSkeleton config={config} />;

  const stats = config.stats(detail);
  const empty = !hasData(detail, stats);
  return (
    <div className="k-page k-sec" data-source={config.source} data-section={SOURCES[config.source].key}>
      {empty ? (
        <Reveal>
          <EmptyState
            icon={config.icon}
            title={L(`${period.label} içinde ${config.title.toLocaleLowerCase('tr-TR')} verisi yok`, `No ${config.title.toLowerCase()} data in ${period.label}`)}
            description={<EmptyHint lead={L('Başka bir dönem seç ya da aşağıdan tüm zamanların sıralamasına bak.', 'Pick another period, or see the all-time ranking below.')} />}
            action={emptyAction()}
          />
        </Reveal>
      ) : (
        <>
          <Reveal>
            <SectionHero config={config} detail={detail} stats={stats} period={period} onOpenDetail={hasDetailModal ? openDetail : undefined} />
          </Reveal>
          <Reveal i={1}>
            <Kpis config={config} detail={detail} stats={stats} period={period} />
          </Reveal>
          <Reveal i={2}>
            <SeriesSection config={config} detail={detail} />
          </Reveal>
          {config.extra?.({ detail, period })}
        </>
      )}
      <Reveal i={3}>
        <RankingBoard detail={detail} specs={config.rankings} source={config.source} periodLabel={period.label} onOpenDetail={hasDetailModal ? openDetail : undefined} />
      </Reveal>
      {hasDetailModal && (
        <MediaDetailModal
          target={detailTarget}
          returnFocusTo={returnFocusRef.current}
          onClose={closeDetail}
        />
      )}
    </div>
  );
}
