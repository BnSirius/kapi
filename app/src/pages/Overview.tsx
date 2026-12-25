import { ArrowUpRight } from 'lucide-react';
import { useCallback, useMemo, useRef, useState } from 'react';
import { Link, useLocation } from 'react-router';
import { useNow, useStatsSeries, useStatsSummary } from '../api/hooks';
import type { SeriesParams } from '../api/endpoints';
import type { NowState, StatsSummary } from '../api/types';
import {
  CountUp, EmptyState, ErrorState, Heatmap, Hero, MediaDetailModal, Poster, RhythmDots, SectionHeader, Shelf, ShelfItem, Skeleton, StatCard,
  type MediaDetailTarget,
} from '../components';
import { formatDuration, formatNumber, formatRelative } from '../lib/format';
import { addDays, compareLabelFor, formatDayKey, localToday, type ParsedPeriod } from '../lib/period';
import { buildRhythm, dayValues } from '../lib/series';
import { SOURCES, type SourceKey } from '../lib/sources';
import { usePeriod, type PeriodState } from '../shell/usePeriod';
import {
  ACTIVITY, ACTIVITY_KEYS, activitySource, episodeCode, isEmptySummary, watchHint, type ActivityKey,
} from './OverviewLib';
import { PeriodSentence, RankCard, Reveal, Segment, useKeepSearch } from './OverviewKit';
import { L, plural } from '../lib/i18n';
import { EmptyHint, emptyAction } from '../shell/EmptyHint';

// ---- Şimdi hero'su ---------------------------------------------------------------------------

interface NowView {
  source: SourceKey;
  label: string;
  /** Aynı anda rozetindeki kısa etiket ("izliyorsun"). */
  chip: string;
  title: string;
  sub: string;
  since: string;
  ratio: '1:1' | '2:3' | '16:9';
  /** `/v1/now` slotunun `image_event` kimliği (yoksa görselsiz yedek). */
  eventId?: string;
}

/** `/v1/now` slotlarından hero'nun ana içeriğini (öncelik: müzik, izleme, oyun, uygulama) ve ikincil rozetleri çıkarır. */
export function nowViews(now: NowState | undefined): NowView[] {
  if (!now) return [];
  const out: NowView[] = [];
  const l = now.listening;
  if (l) out.push({ source: 'music', label: L('Şimdi çalıyor', 'Now playing'), chip: L('çalıyor', 'playing'), title: l.title, sub: [l.artist, l.album].filter(Boolean).join(' · '), since: l.since, ratio: '1:1', eventId: l.image_event });
  const w = now.watching;
  if (w) {
    const code = episodeCode(w.season, w.episode_number);
    const sub = w.type === 'movie' ? L('Film', 'Movie') : [code, w.episode].filter(Boolean).join(' · ');
    out.push({ source: 'watch', label: L('Şimdi izliyorsun', 'Now watching'), chip: L('izliyorsun', 'watching'), title: w.show ?? w.title, sub, since: w.started_at ?? w.since, ratio: '2:3', eventId: w.image_event });
  }
  if (now.game) out.push({ source: 'games', label: L('Şimdi oynuyorsun', 'Now playing'), chip: L('oynuyorsun', 'playing'), title: now.game.name, sub: L('Oyun', 'Game'), since: now.game.since, ratio: '16:9', eventId: now.game.image_event });
  if (now.app) out.push({ source: 'usage', label: L('Şimdi aktif', 'Active now'), chip: L('aktif', 'active'), title: now.app.name, sub: L('Uygulama', 'App'), since: now.app.since, ratio: '1:1' });
  return out;
}

function NowHero({ views }: { views: NowView[] }) {
  const [main, ...rest] = views;
  if (!main) return null;
  const hasArt = !!main.eventId;
  const Icon = SOURCES[main.source].icon;
  return (
    <Hero source={main.source} size={hasArt ? 'lg' : 'md'} backdropEventId={main.eventId} className="ov-now">
      <div className="ov-now__layout" data-art={hasArt ? 'image' : 'none'}>
        <div className="ov-now__text">
          <p className="k-eyebrow ov-now__eyebrow">
            <span className="ov-pulse" aria-hidden="true" />
            {main.label}
          </p>
          <h2 className="ov-now__title">{main.title}</h2>
          {main.sub && <p className="ov-now__sub">{main.sub}</p>}
          <p className="ov-now__since k-muted">{L(`${formatRelative(main.since)} başladı`, `started ${formatRelative(main.since)}`)}</p>
          {rest.length > 0 && (
            <ul className="ov-now__chips" aria-label={L('Aynı anda', 'At the same time')}>
              {rest.map((v) => (
                <li key={v.source} className="ov-chip" data-source={v.source}>
                  {v.eventId ? (
                    <span className="ov-chip__art" aria-hidden="true">
                      <Poster title={v.title} source={v.source} ratio="1:1" eventId={v.eventId} hover={false} />
                    </span>
                  ) : (
                    <span className="ov-chip__dot" aria-hidden="true" />
                  )}
                  <span className="ov-chip__label">{v.chip}</span>
                  <strong>{v.title}</strong>
                </li>
              ))}
            </ul>
          )}
        </div>
        {hasArt && (
          <div className="ov-now__art" aria-hidden="true">
            <Poster title={main.title} source={main.source} ratio={main.ratio} eventId={main.eventId} hover={false} />
          </div>
        )}
      </div>
      {!hasArt && (
        <span className="ov-now__glyph" data-source={main.source} aria-hidden="true">
          <Icon size={96} strokeWidth={1.25} />
        </span>
      )}
    </Hero>
  );
}

// ---- Ayın özeti ------------------------------------------------------------------------------

/**
 * Genel bakış ayın (gün/haftanın) özetidir: dönem cümlesi, sayılar, raflar, ritim. Yılın hikâyesi ayrı sayfadadır
 * (Yıl özeti + Wrapped); buradan oraya tek bağlantı gider. Canlı veri yoksa cümle hero'nun yerini alır.
 */
function PeriodHero({ summary, period, withGlow }: { summary: StatsSummary; period: PeriodState; withGlow: boolean }) {
  const { search } = useLocation();
  const year = period.parsed.start.getUTCFullYear();
  const q = new URLSearchParams(search);
  q.set('period', String(year));
  const yearLink = `/ozetler?${q.toString()}`;
  const body = (
    <>
      <p className="k-eyebrow ov-sentence__eyebrow">{period.label}</p>
      <PeriodSentence summary={summary} periodKey={period.key} />
      <Link to={yearLink} className="k-btn ov-strip__link">
        {L(`${year} yıl özeti`, `${year} in review`)} <ArrowUpRight size={16} aria-hidden="true" />
      </Link>
    </>
  );
  return withGlow ? (
    <Hero size="md" className="ov-period-hero">
      <div className="ov-period-hero__body">{body}</div>
    </Hero>
  ) : (
    <div className="ov-period-plain">{body}</div>
  );
}

// ---- KPI -------------------------------------------------------------------------------------

function Kpis({ summary, period }: { summary: StatsSummary; period: PeriodState }) {
  const keep = useKeepSearch();
  const cmp = period.compare ? summary.comparison : null;
  const t = summary.totals;
  const c = cmp?.totals;
  const items: Array<{
    source: SourceKey; raw: number | null; fmt: (n: number | null | undefined) => string; hint: string; current: number | null; previous: number | null;
  }> = [
    { source: 'music', raw: t.listen?.duration_s ?? null, fmt: formatDuration, hint: `${formatNumber(t.listen?.count ?? 0)} ${L('dinleme', plural(t.listen?.count ?? 0, 'play', 'plays'))}`, current: t.listen?.duration_s ?? t.listen?.count ?? null, previous: c ? c.listen?.duration_s ?? c.listen?.count ?? null : null },
    { source: 'watch', raw: t.watch?.count ?? 0, fmt: (n) => formatNumber(n ?? 0), hint: watchHint(t.watch), current: t.watch?.count ?? null, previous: c ? c.watch?.count ?? null : null },
    { source: 'games', raw: t.game?.duration_s ?? null, fmt: formatDuration, hint: `${formatNumber(t.game?.count ?? 0)} ${L('oturum', plural(t.game?.count ?? 0, 'session', 'sessions'))}`, current: t.game?.duration_s ?? t.game?.count ?? null, previous: c ? c.game?.duration_s ?? c.game?.count ?? null : null },
    { source: 'books', raw: t.read?.count ?? 0, fmt: (n) => formatNumber(n ?? 0), hint: L('bitirilen kitap', 'books finished'), current: t.read?.count ?? null, previous: c ? c.read?.count ?? null : null },
    { source: 'usage', raw: summary.usage.app, fmt: formatDuration, hint: L('uygulama süresi', 'app time'), current: summary.usage.app, previous: cmp?.usage?.app ?? null },
    { source: 'work', raw: t.work?.duration_s ?? null, fmt: formatDuration, hint: `${formatNumber(t.work?.count ?? 0)} ${L('görev-gün', plural(t.work?.count ?? 0, 'task-day', 'task-days'))}`, current: t.work?.duration_s ?? t.work?.count ?? null, previous: c ? c.work?.duration_s ?? c.work?.count ?? null : null },
  ];
  return (
    <div className="k-grid-stats ov-kpis">
      {items.map((it, i) => {
        const meta = SOURCES[it.source];
        return (
          <Reveal key={it.source} delay={0.05 * i}>
            <Link to={keep(meta.path)} className="ov-kpi" aria-label={L(`${meta.label} sayfasına git`, `Go to ${meta.label}`)}>
              <StatCard
                icon={meta.icon} label={meta.label} value={<CountUp value={it.raw} format={it.fmt} />} hint={it.hint} source={it.source}
                current={it.current} previous={it.previous} compareLabel={compareLabelFor(period.kind, cmp?.partial)}
              />
              <ArrowUpRight className="ov-kpi__go" size={16} aria-hidden="true" />
            </Link>
          </Reveal>
        );
      })}
    </div>
  );
}

// ---- Raflar ----------------------------------------------------------------------------------

function AllLink({ source }: { source: SourceKey }) {
  const keep = useKeepSearch();
  return (
    <Link to={keep(SOURCES[source].path)} className="ov-all">
      {L('Tümü', 'All')} <ArrowUpRight size={14} aria-hidden="true" />
    </Link>
  );
}

function Shelves({ summary, period, onOpenDetail }: {
  summary: StatsSummary;
  period: PeriodState;
  onOpenDetail: (target: MediaDetailTarget, trigger: HTMLElement) => void;
}) {
  const [music, setMusic] = useState<'albums' | 'artists'>('albums');
  const [watch, setWatch] = useState<'shows' | 'movies'>('shows');
  const r = summary.rankings;

  const musicKind = (r[music]?.length ?? 0) > 0 ? music : music === 'albums' ? 'artists' : 'albums';
  const musicRows = r[musicKind] ?? [];
  const watchKind = (r[watch]?.length ?? 0) > 0 ? watch : watch === 'shows' ? 'movies' : 'shows';
  const watchRows = r[watchKind] ?? [];
  const gameRows = r.games ?? [];
  const bookRows = r.books ?? [];

  return (
    <div className="ov-shelves">
      {musicRows.length > 0 && (
        <Reveal>
          <Shelf
            title={L('En çok dinlediklerin', 'Most played')} subtitle={period.label} className="ov-shelf" 
            action={
              <>
                <Segment label={L('Müzik sıralaması', 'Music ranking')} value={musicKind} onChange={setMusic}
                  options={[{ value: 'albums', label: L('Albümler', 'Albums') }, { value: 'artists', label: L('Sanatçılar', 'Artists') }]} />
                <AllLink source="music" />
              </>
            }
          >
            {musicRows.map((row, i) => (
              <ShelfItem key={`${musicKind}-${row.name}`} width={176}>
                <RankCard row={row} rank={i} source="music" ratio="1:1" unit={L('dinleme', 'plays')} unitOne="play" />
              </ShelfItem>
            ))}
          </Shelf>
        </Reveal>
      )}
      {watchRows.length > 0 && (
        <Reveal>
          <Shelf
            title={L('En çok izlediklerin', 'Most watched')} subtitle={period.label} className="ov-shelf"
            action={
              <>
                <Segment label={L('İzleme sıralaması', 'Watch ranking')} value={watchKind} onChange={setWatch}
                  options={[{ value: 'shows', label: L('Diziler', 'Shows') }, { value: 'movies', label: L('Filmler', 'Movies') }]} />
                <AllLink source="watch" />
              </>
            }
          >
            {watchRows.map((row, i) => (
              <ShelfItem key={`${watchKind}-${row.name}`} width={160}>
                <RankCard
                  row={row}
                  rank={i}
                  source="watch"
                  ratio="2:3"
                  unit={L('izleme', 'watches')}
                  unitOne="watch"
                  onOpen={row.image_event ? (el) => onOpenDetail({
                    eventId: row.image_event!,
                    scope: watchKind === 'shows' ? 'show' : 'event',
                    fallbackTitle: row.name,
                    source: 'watch',
                  }, el) : undefined}
                />
              </ShelfItem>
            ))}
          </Shelf>
        </Reveal>
      )}
      {gameRows.length > 0 && (
        <Reveal>
          <Shelf title={L('En çok oynadığın oyunlar', 'Most played games')} subtitle={period.label} className="ov-shelf" action={<AllLink source="games" />}>
            {gameRows.map((row, i) => (
              <ShelfItem key={row.name} width={264}>
                <RankCard
                  row={row}
                  rank={i}
                  source="games"
                  ratio="16:9"
                  unit={L('oturum', 'sessions')}
                  unitOne="session"
                  onOpen={row.image_event ? (el) => onOpenDetail({
                    eventId: row.image_event!,
                    scope: 'event',
                    fallbackTitle: row.name,
                    source: 'games',
                  }, el) : undefined}
                />
              </ShelfItem>
            ))}
          </Shelf>
        </Reveal>
      )}
      {bookRows.length > 0 && (
        <Reveal>
          <Shelf title={L('Okuduğun kitaplar', 'Books read')} subtitle={period.label} className="ov-shelf" action={<AllLink source="books" />}>
            {bookRows.map((row, i) => (
              <ShelfItem key={row.name} width={160}>
                <RankCard
                  row={row}
                  rank={i}
                  source="books"
                  ratio="2:3"
                  unit={L('bitirme', 'finishes')}
                  unitOne="finish"
                  onOpen={row.image_event ? (el) => onOpenDetail({
                    eventId: row.image_event!,
                    scope: 'event',
                    fallbackTitle: row.name,
                    source: 'books',
                  }, el) : undefined}
                />
              </ShelfItem>
            ))}
          </Shelf>
        </Reveal>
      )}
    </div>
  );
}

// ---- Ritim ve ısı haritası -------------------------------------------------------------------

const RHYTHM_DAYS = 16;

/** Saatlik seri için aralık: gün/hafta dönemleri tam; ay/yıl için (400 kova sınırı) dönemin son 16 günü. */
export function rhythmRange(p: ParsedPeriod, today: Date = localToday()): { start: Date; end: Date; partial: boolean } | null {
  const tomorrow = addDays(today, 1);
  const end = p.end > tomorrow ? tomorrow : p.end;
  const partial = p.kind === 'month' || p.kind === 'year';
  const start = partial && addDays(end, -RHYTHM_DAYS) > p.start ? addDays(end, -RHYTHM_DAYS) : p.start;
  return start < end ? { start, end, partial } : null;
}

/** "Aralık 2026: son 16 gün": ay/yıl döneminde gösterilen gerçek gün sayısı (dönem yeni başladıysa 16'dan az). */
export function rhythmHeading(label: string, range: { start: Date; end: Date }): string {
  const n = Math.max(1, Math.min(RHYTHM_DAYS, Math.round((range.end.getTime() - range.start.getTime()) / 86_400_000)));
  return L(`${label}: son ${n} gün`, `${label}: last ${n} ${n === 1 ? 'day' : 'days'}`);
}

/** Isı haritası: yıl döneminde o yıl, aksi halde son 12 ay (365 gün kovası; 400 sınırının altında). */
export function heatRange(p: ParsedPeriod, today: Date = localToday()): { from: Date; to: Date } {
  if (p.kind === 'year') return { from: p.start, to: addDays(p.end, -1) };
  return { from: addDays(today, -364), to: today };
}

type SeriesQuery = ReturnType<typeof useStatsSeries>;

function Rhythm({ period, range, heat, rhythmQ, heatQ }: {
  period: PeriodState;
  range: ReturnType<typeof rhythmRange>;
  heat: ReturnType<typeof heatRange>;
  rhythmQ: SeriesQuery;
  heatQ: SeriesQuery;
}) {
  const [act, setAct] = useState<ActivityKey>('all');
  const metric = ACTIVITY[act].metric;
  const source = activitySource(act);
  const grid = useMemo(() => (rhythmQ.data ? buildRhythm(rhythmQ.data.series, metric) : null), [rhythmQ.data, metric]);
  const days = useMemo(() => (heatQ.data ? dayValues(heatQ.data.series, metric) : null), [heatQ.data, metric]);

  return (
    <section className="ov-rhythm" aria-label={L('Ritim', 'Rhythm')}>
      <SectionHeader
        title={L('Ritmin', 'Your rhythm')} subtitle={L('Ne zaman, ne yoğunlukta?', 'When, and how much?')}
        action={<Segment label={L('Etkinlik türü', 'Activity type')} value={act} onChange={setAct} options={ACTIVITY_KEYS.map((k) => ({ value: k, label: ACTIVITY[k].label }))} />}
      />
      <div className="ov-rhythm__grid">
        <div className="k-card ov-panel">
          <h3 className="ov-panel__title">{L('Haftanın günü ve saati', 'Weekday and hour')}</h3>
          <p className="ov-panel__sub">{range?.partial ? rhythmHeading(period.label, range) : period.label}</p>
          {!grid ? <Skeleton variant="block" height={190} /> : range ? (
            <RhythmDots grid={grid} source={source} formatValue={(v) => formatDuration(v)} />
          ) : <p className="k-muted">{L('Bu dönem henüz başlamadı.', 'This period has not started yet.')}</p>}
        </div>
        <div className="k-card ov-panel">
          <h3 className="ov-panel__title">{period.kind === 'year' ? L(`${period.label} yılı gün gün`, `${period.label}, day by day`) : L('Son 12 ay gün gün', 'Last 12 months, day by day')}</h3>
          <p className="ov-panel__sub">{L('Koyu hücre, yoğun gün', 'Darker cell, busier day')}</p>
          {!days ? <Skeleton variant="block" height={140} /> : (
            <Heatmap days={days} source={source} from={formatDayKey(heat.from)} to={formatDayKey(heat.to)} formatValue={(v) => formatDuration(v)} />
          )}
        </div>
      </div>
    </section>
  );
}

// ---- Sayfa -----------------------------------------------------------------------------------

function OverviewSkeleton() {
  return (
    <div className="ov-skel" aria-busy="true" aria-label={L('Yükleniyor', 'Loading')}>
      <Skeleton variant="block" height={190} />
      <div className="k-grid-stats">
        {Array.from({ length: 6 }, (_, i) => <Skeleton key={i} variant="block" height={132} />)}
      </div>
      <div className="ov-skel__shelf">
        {Array.from({ length: 6 }, (_, i) => <Skeleton key={i} variant="square" />)}
      </div>
    </div>
  );
}

export function Overview() {
  const period = usePeriod();
  const summary = useStatsSummary({ ...period.params, limit: 12 });
  const now = useNow();
  const views = nowViews(now.data);
  const live = views.length > 0;
  const range = useMemo(() => rhythmRange(period.parsed), [period.parsed]);
  const heat = useMemo(() => heatRange(period.parsed), [period.parsed]);
  const rhythmQ = useStatsSeries(range ? { start: formatDayKey(range.start), end: formatDayKey(range.end), bucket: 'hour' } satisfies SeriesParams : null);
  const heatQ = useStatsSeries({ start: formatDayKey(heat.from), end: formatDayKey(addDays(heat.to, 1)), bucket: 'day' });

  const [detailTarget, setDetailTarget] = useState<MediaDetailTarget | null>(null);
  const returnFocusRef = useRef<HTMLElement | null>(null);
  const openDetail = useCallback((target: MediaDetailTarget, trigger: HTMLElement) => {
    returnFocusRef.current = trigger;
    setDetailTarget(target);
  }, []);
  const closeDetail = useCallback(() => setDetailTarget(null), []);

  // Özet, ritim ve ısı haritası aynı dönemden beslenir; hepsi başarısız olunca tek uyarı gösterilir.
  const failed = [summary, rhythmQ, heatQ].filter((q) => q.error);
  const firstError = failed[0]?.error;
  const retryAll = () => failed.forEach((q) => q.refetch());
  const showRhythm = !summary.error && !(rhythmQ.error || heatQ.error);

  return (
    <div className="k-page ov-page">
      {live && <Reveal><NowHero views={views} /></Reveal>}
      {summary.loading ? (
        <OverviewSkeleton />
      ) : summary.error ? null : summary.data ? (
        isEmptySummary(summary.data) ? (
          <EmptyState title={L('Bu dönemde kayıt yok', 'Nothing recorded in this period')} description={<EmptyHint lead={L(`${period.label} için hiçbir kaynaktan veri bulunamadı; başka bir dönem de seçebilirsin.`, `No source has data for ${period.label}; you can also pick another period.`)} />} action={emptyAction()} />
        ) : (
          <>
            <Reveal><PeriodHero summary={summary.data} period={period} withGlow={!live} /></Reveal>
            <Kpis summary={summary.data} period={period} />
            <Shelves summary={summary.data} period={period} onOpenDetail={openDetail} />
          </>
        )
      ) : null}
      {failed.length > 0 && <ErrorState error={firstError} onRetry={retryAll} />}
      {showRhythm && <Rhythm period={period} range={range} heat={heat} rhythmQ={rhythmQ} heatQ={heatQ} />}
      <MediaDetailModal target={detailTarget} returnFocusTo={returnFocusRef.current} onClose={closeDetail} />
    </div>
  );
}
