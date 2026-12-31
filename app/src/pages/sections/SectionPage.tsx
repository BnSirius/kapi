import { motion, useReducedMotion } from 'motion/react';
import { useMemo, useState, type ReactNode } from 'react';
import { useStatsDetail, type StatsDetail } from '../../api';
import {
  AreaSeries, BarSeries, CountUp, EmptyState, ErrorState, Hero, Poster, SectionHeader, Skeleton,
  detailTargetFor, useMediaDetailModal,
} from '../../components';
import { computeDelta, formatDelta, formatDuration, formatNumber } from '../../lib/format';
import { compareLabelFor } from '../../lib/period';
import { metricValue, seriesPoints } from '../../lib/series';
import { SOURCES } from '../../lib/sources';
import { usePeriod, type PeriodState } from '../../shell/usePeriod';
import { RankingBoard, type OpenDetailFn } from './Ranking';
import {
  BUCKET_ADJ, BUCKET_NOUN, BUCKET_NOUNS, activity, hasData, splitName, type SectionConfig, type Stat,
} from './model';
import { L, plural } from '../../lib/i18n';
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
      {delta ? (
        <dd className="k-sec-hero__delta" data-tone={deltaTone(delta.dir)} title={compareLabel}>
          {formatDelta(delta)} <span>{compareLabel}</span>
        </dd>
      ) : stat.hint && <dd className="k-sec-hero__hint">{stat.hint}</dd>}
    </div>
  );
}

interface SectionMetrics {
  config: SectionConfig;
  detail: StatsDetail;
  stats: Stat[];
  period: PeriodState;
  act: ReturnType<typeof activity> | null;
}

function SectionHero({ config, detail, stats, period, act, onOpenDetail }: SectionMetrics & { onOpenDetail?: OpenDetailFn }) {
  const bucket = detail.period.bucket;
  const lead = config.rankings[0];
  const leader = lead ? detail.rankings[lead.kind]?.[0] : undefined;
  const comparison = compareLabelFor(period.kind, detail.comparison?.partial);
  const hasActivity = bucket && act && act.active > 0;
  const visible = hasActivity ? 2 : 4;
  const name = leader && lead ? splitName(leader.name, lead.split) : null;
  const leaderTarget = onOpenDetail && leader && lead && name
    ? detailTargetFor(leader, lead.detailScope, config.source, name.title)
    : null;
  const canOpenLeader = Boolean(leaderTarget);
  return (
    <Hero source={config.source} size="lg" backdropEventId={lead?.visual === 'poster' ? leader?.image_event : undefined} className="k-sec-hero">
      <div className={canOpenLeader ? 'k-sec-hero__main k-sec-hero__main--interactive' : 'k-sec-hero__main'}>
        {leader && lead && name && lead.visual === 'poster' && (
          <div className="k-sec-hero__art" data-ratio={lead.ratio ?? '2:3'}>
            <Poster title={name.title} source={config.source} ratio={lead.ratio ?? '2:3'} eventId={leader.image_event} hover={canOpenLeader} />
          </div>
        )}
        <div className="k-sec-hero__text">
          <div className="k-sec-hero__top">
            <span className="k-sec-hero__kicker">{leader ? config.leaderLabel : config.title}</span>
            <span className="k-sec-hero__period">{period.label}</span>
          </div>
          {leader && name ? (
            <>
              <h2 className="k-display k-sec-hero__title" title={leader.name}>
                {onOpenDetail && leaderTarget ? (
                  <button
                    type="button"
                    className="k-sec-hero__trigger"
                    aria-label={L(`Ayrıntılar: ${leader.name}`, `Details: ${leader.name}`)}
                    onClick={(e) => onOpenDetail(leaderTarget, e.currentTarget)}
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
          <dl className="k-sec-hero__stats">
            {stats.slice(0, visible).map((s) => (
              <HeroStat key={s.label} stat={s} compareLabel={comparison} />
            ))}
            {hasActivity && (
              <>
                <div className="k-sec-hero__stat">
                  <dt>{L(`Aktif ${BUCKET_NOUN[bucket]}`, `Active ${BUCKET_NOUNS[bucket]}`)}</dt>
                  <dd className="k-num">{formatNumber(act.active)} / {formatNumber(act.total)}</dd>
                </div>
                <div className="k-sec-hero__stat">
                  <dt>{L('En uzun seri', 'Longest streak')}</dt>
                  <dd className="k-num">{formatNumber(act.longest)} {plural(act.longest, BUCKET_NOUN[bucket], BUCKET_NOUNS[bucket])}</dd>
                </div>
              </>
            )}
          </dl>
          {stats.length > visible && (
            <details className="k-sec-hero__more">
              <summary>{L('Diğer ölçüler', 'More metrics')}</summary>
              <dl className="k-sec-hero__stats">
                {stats.slice(visible).map((s) => <HeroStat key={s.label} stat={s} compareLabel={comparison} />)}
              </dl>
            </details>
          )}
        </div>
      </div>
    </Hero>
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
  const rhythm = config.section === 'music' ? L('Dinleme Ritmi', 'listening rhythm') : L('Etkinlik', 'activity');
  return (
    <section className="k-card k-sec-chart" aria-label={L('Zaman serisi', 'Time series')}>
      <SectionHeader
        title={config.seriesTitle ?? (bucket ? `${BUCKET_ADJ[bucket]} ${rhythm}` : opt.label)}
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
      <Chart data={points} source={config.source} height={260} formatValue={fmt} ariaLabel={L(`${opt.label} grafiği`, `${opt.label} chart`)} />
    </section>
  );
}

function SectionSkeleton({ config }: { config: SectionConfig }) {
  return (
    <div className="k-page k-sec" data-source={config.source} aria-busy="true" aria-label={L(`${config.title} yükleniyor`, `Loading ${config.title}`)}>
      <Skeleton variant="block" height={230} />
      {config.rankings[0]?.visual === 'poster' && <Skeleton variant="block" height={108} />}
      <div className="k-sec-grid">
        <Skeleton variant="block" height={368} />
        <Skeleton variant="block" height={368} />
      </div>
    </div>
  );
}

export function SectionPage({ config }: { config: SectionConfig }) {
  const period = usePeriod();
  const params = useMemo(() => ({ period: period.key, compare: period.compare, limit: DETAIL_LIMIT }), [period.key, period.compare]);
  const q = useStatsDetail(config.section, params);
  const { openDetail, modal } = useMediaDetailModal();
  const hasDetailModal = useMemo(() => config.rankings.some((r) => Boolean(r.detailScope)), [config.rankings]);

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
  const primary = config.series[0];
  const act = primary ? activity(detail.series, (r) => metricValue(r, primary.metric)) : null;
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
        <Reveal>
          <SectionHero config={config} detail={detail} stats={stats} period={period} act={act} onOpenDetail={hasDetailModal ? openDetail : undefined} />
        </Reveal>
      )}
      <Reveal i={1}>
        <RankingBoard
          detail={detail} specs={config.rankings} source={config.source} periodLabel={period.label}
          chart={!empty && <SeriesSection config={config} detail={detail} />}
          onOpenDetail={hasDetailModal ? openDetail : undefined}
        />
      </Reveal>
      {!empty && config.extra?.({ detail, period })}
      {hasDetailModal && modal}
    </div>
  );
}
