import { ArrowRight } from 'lucide-react';
import { useState } from 'react';
import { Link, useLocation } from 'react-router';
import { useNow, useStatsSeries, useStatsSummary } from '../api/hooks';
import { useQuery } from '../api/useQuery';
import { listReviews } from '../api/endpoints';
import type { NowState, StatsSummary } from '../api/types';
import {
  MultiAreaSeries, EmptyState, ErrorState, Heatmap, Hero, Poster, RhythmDots, Skeleton,
  detailTargetFor, useMediaDetailModal, type OpenMediaDetailFn,
} from '../components';
import { computeDelta, formatDelta, formatDuration, formatNumber, formatRelative } from '../lib/format';
import { addDays, compareLabelFor, formatDayKey, localToday, type ParsedPeriod } from '../lib/period';
import { bucketLabel, buildRhythm, dayValues } from '../lib/series';
import { SOURCES, type SourceKey } from '../lib/sources';
import { usePeriod, type PeriodState } from '../shell/usePeriod';
import {
  ACTIVITY, ACTIVITY_KEYS, activitySource, episodeCode, isEmptySummary, watchHint, type ActivityKey,
} from './OverviewLib';
import { PeriodSentence, RankCard, Reveal, Segment, useKeepSearch } from './OverviewKit';
import { L } from '../lib/i18n';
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
  if (l) out.push({ source: 'music', label: L('Şimdi dinleniyor', 'Now playing'), chip: L('çalıyor', 'playing'), title: l.title, sub: [l.artist, l.album].filter(Boolean).join(' · '), since: l.since, ratio: '1:1', eventId: l.image_event });
  const w = now.watching;
  if (w) {
    const code = episodeCode(w.season, w.episode_number);
    const sub = w.type === 'movie' ? L('Film', 'Movie') : [code, w.episode].filter(Boolean).join(' · ');
    out.push({ source: 'watch', label: L('Şimdi izliyorsun', 'Now watching'), chip: L('İzleniyor', 'Watching'), title: w.show ?? w.title, sub, since: w.started_at ?? w.since, ratio: '2:3', eventId: w.image_event });
  }
  if (now.game) out.push({ source: 'games', label: L('Şimdi oynuyorsun', 'Now playing'), chip: L('Oynanıyor', 'Playing'), title: now.game.name, sub: L('Oyun', 'Game'), since: now.game.since, ratio: '16:9', eventId: now.game.image_event });
  if (now.app) out.push({ source: 'usage', label: L('Şimdi aktif', 'Active now'), chip: L('Aktif', 'Active'), title: now.app.name, sub: L('Uygulama', 'App'), since: now.app.since, ratio: '1:1' });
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
          <div className="ov-now__progress" aria-hidden="true" />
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
                  <span className="ov-chip__label">{v.chip}:</span>
                  <strong>{v.title}</strong>
                </li>
              ))}
            </ul>
          )}
        </div>
        {hasArt && (
          <div className="ov-now__art" data-ratio={main.ratio} aria-hidden="true">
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

function YearLink({ period }: { period: PeriodState }) {
  const year = period.parsed.start.getUTCFullYear();
  const q = new URLSearchParams(useLocation().search);
  q.set('period', String(year));
  return <Link className="ov-all ov-strip__link" to={'/ozetler?' + q}>
    {L(`${year} yıl özeti`, `${year} in review`)} <ArrowRight size={14} aria-hidden="true" />
  </Link>;
}

type PeriodProps = { summary: StatsSummary; period: PeriodState };

function PeriodHero({ summary, period }: PeriodProps) {
  const keep = useKeepSearch();
  const t = summary.totals;
  return <Hero size="md" className="ov-period-hero">
    <div className="ov-row"><p className="k-eyebrow">{period.label}</p><YearLink period={period} /></div>
    <PeriodSentence summary={summary} periodKey={period.key} />
    <div className="ov-row ov-inline">
      <Link to={keep(SOURCES.music.path)}>{formatNumber(t.listen?.count ?? 0)} {L('dinleme', 'plays')}</Link>
      <Link to={keep(SOURCES.watch.path)}>{watchHint(t.watch)}</Link>
      <Link to={keep(SOURCES.books.path)}>{SOURCES.books.label} · {formatNumber(t.read?.count ?? 0)}</Link>
      <Link to={keep(SOURCES.work.path)}>{SOURCES.work.label} · {formatDuration(t.work?.duration_s)}</Link>
    </div>
  </Hero>;
}

type Category = 'all' | 'music' | 'watch' | 'games' | 'books';

function Showcase({ summary, onOpenDetail }: { summary: StatsSummary; onOpenDetail: OpenMediaDetailFn }) {
  const keep = useKeepSearch();
  const r = summary.rankings;
  const [category, setCategory] = useState<Category>('all');
  const [music, setMusic] = useState<'albums' | 'artists'>(r.albums?.length ? 'albums' : 'artists');
  const [watch, setWatch] = useState<'shows' | 'movies'>(r.shows?.length ? 'shows' : 'movies');
  const groups = {
    shows: ['watch', L('Dizi', 'Show'), L('izleme', 'watches'), 'watch'],
    movies: ['watch', L('Film', 'Movie'), L('izleme', 'watches'), 'watch'],
    games: ['games', L('Oyun', 'Game'), L('oturum', 'sessions'), 'session'],
    books: ['books', L('Kitap', 'Book'), L('bitirme', 'finishes'), 'finish'],
    albums: ['music', L('Albüm', 'Album'), L('dinleme', 'plays'), 'play'],
    artists: ['music', L('Sanatçı', 'Artist'), L('dinleme', 'plays'), 'play'],
  } as const;
  const kinds: (keyof typeof groups)[] = category === 'all'
    ? ['shows', 'movies', 'games', 'books', r.albums?.length ? 'albums' : 'artists']
    : [category === 'music' ? music : category === 'watch' ? watch : category];
  // Her türün birincisini, sonra ikincisini alarak boş yerleri doldur.
  const entries = kinds.flatMap(kind => (r[kind] ?? []).map((row, index) => ({ kind, row, index })))
    .sort((a, b) => a.index - b.index);
  return <section className="ov-showcase">
    <header className="ov-row">
      <h2>{L('Devam Et ve Son Medyalar', 'Continue and Recent Media')} <span aria-hidden="true">{Math.min(entries.length, 5)}</span></h2>
      <Segment<Category> label={L('Medya türü', 'Media type')} value={category} onChange={setCategory} options={[
        { value: 'all', label: L('Tümü', 'All') }, { value: 'music', label: L('Müzik', 'Music') },
        { value: 'watch', label: L('İzleme', 'Watching') }, { value: 'games', label: L('Oyunlar', 'Games') },
        { value: 'books', label: L('Kitaplar', 'Books') },
      ]} />
      {category === 'music' && <Segment<'albums' | 'artists'> label={L('Müzik sıralaması', 'Music ranking')} value={music} onChange={setMusic}
        options={[{ value: 'albums', label: L('Albümler', 'Albums') }, { value: 'artists', label: L('Sanatçılar', 'Artists') }]} />}
      {category === 'watch' && <Segment<'shows' | 'movies'> label={L('İzleme sıralaması', 'Watch ranking')} value={watch} onChange={setWatch}
        options={[{ value: 'shows', label: L('Diziler', 'Shows') }, { value: 'movies', label: L('Filmler', 'Movies') }]} />}
      <Link className="ov-all" to={keep(category === 'all' ? '/kesif' : SOURCES[category].path)}>{L('Tümü', 'All')} →</Link>
    </header>
    <div className="ov-posters">
      {entries.slice(0, 5).map(({ row, kind, index }) => {
        const [source, label, unit, unitOne] = groups[kind];
        const target = source === 'music' ? null : detailTargetFor(row, kind === 'shows' ? 'show' : 'event', source, row.name);
        const groupCount = r[kind]?.reduce((sum, entry) => sum + entry.count, 0) ?? 0;
        return <RankCard groupCount={groupCount} key={kind + index} row={row} kind={label} source={source} unit={unit} unitOne={unitOne}
          onOpen={target ? el => onOpenDetail(target, el) : undefined} />;
      })}
    </div>
    {!entries.length && <p className="k-muted">{L('Bu seçimde medya yok.', 'No media for this selection.')}</p>}
  </section>;
}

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

const sources = [
  { key: 'music', color: '#f0506e', total: 'listen' },
  { key: 'watch', color: '#a98bfa', total: 'watch' },
  { key: 'games', color: '#25b9e8', total: 'game' },
  { key: 'usage', color: '#38d39f', total: 'app' },
] as const;

function Rhythm({ summary, period, live }: PeriodProps & { live: boolean }) {
  const [mode, setMode] = useState<'chart' | 'heat' | 'hour'>('chart');
  const [act, setAct] = useState<ActivityKey>('all');
  const keep = useKeepSearch();
  const range = rhythmRange(period.parsed);
  const heat = heatRange(period.parsed);
  const bucket = period.kind === 'day' ? 'hour' : 'day';
  const query = useStatsSeries(mode === 'chart' ? { period: period.key, bucket }
    : mode === 'heat' ? { start: formatDayKey(heat.from), end: formatDayKey(addDays(heat.to, 1)), bucket: 'day' }
    : range ? { start: formatDayKey(range.start), end: formatDayKey(range.end), bucket: 'hour' } : null);
  const rows = query.data?.series;
  const cmp = period.compare ? summary.comparison : null;
  const metric = ACTIVITY[act].metric;
  const title = period.kind === 'day' ? L('Günlük Aktivite Ritmi', 'Daily Activity Rhythm')
    : period.kind === 'week' ? L('Haftalık Aktivite Ritmi', 'Weekly Activity Rhythm') : L('Aylık Aktivite Ritmi', 'Monthly Activity Rhythm');
  return <section className="k-card ov-panel ov-rhythm">
    <header className="ov-row">
      <div><h2>{title}</h2><p className="ov-sentence__eyebrow">{period.label}</p></div>
      <div className="ov-totals">
        {sources.map(({ key, color, total }) => {
          const current = total === 'app' ? summary.usage.app : summary.totals[total]?.duration_s;
          const previous = total === 'app' ? cmp?.usage?.app : cmp?.totals?.[total]?.duration_s;
          const delta = computeDelta(current, previous);
          return <Link key={key} to={keep(SOURCES[key].path)}>
            <span><svg width="10" height="10" aria-hidden="true"><circle cx="4" cy="5" r="3.5" fill={color} /></svg>{key === 'usage' ? L('Ekran', 'Screen') : key === 'games' ? L('Oyun', 'Games') : ACTIVITY[key].label}</span>
            <b>{formatDuration(current)}</b>
            {delta && <span>{formatDelta(delta)}</span>}
          </Link>;
        })}
      </div>
    </header>
    <div className="ov-row">
      <Segment<'chart' | 'heat' | 'hour'> label={L('Ritim görünümü', 'Rhythm view')} value={mode} onChange={setMode} options={[
        { value: 'chart', label: L('Ritim', 'Rhythm') }, { value: 'heat', label: L('Isı haritası', 'Heatmap') },
        { value: 'hour', label: L('Saatlik', 'Hourly') },
      ]} />
      {live && <YearLink period={period} />}
      {cmp && <small>{compareLabelFor(period.kind, cmp.partial)}</small>}
    </div>
    {mode !== 'chart' && <Segment<ActivityKey> label={L('Etkinlik türü', 'Activity type')} value={act} onChange={setAct}
      options={ACTIVITY_KEYS.map(value => ({ value, label: ACTIVITY[value].label }))} />}
    {query.error ? <ErrorState error={query.error} onRetry={query.refetch} />
      : mode === 'hour' && !range ? <p>{L('Bu dönem henüz başlamadı.', 'This period has not started yet.')}</p>
      : !rows ? <Skeleton variant="block" height={250} />
      : mode === 'chart' ? <MultiAreaSeries height={250} ariaLabel={title + ' · ' + period.label} formatValue={formatDuration}
        series={sources.map(({ key, color }) => ({ key, color, label: ACTIVITY[key].label }))}
        data={rows.map(row => ({
          key: row.key, label: bucketLabel(row, bucket), music: row.seconds.listen ?? 0,
          watch: row.seconds.watch ?? 0, games: row.seconds.game ?? 0, usage: row.seconds.app ?? 0,
        }))} />
      : mode === 'heat' ? <>
        <h3>{L('Son 12 ay gün gün', 'Last 12 months, day by day')}</h3>
        <Heatmap days={dayValues(rows, metric)} source={activitySource(act)} from={formatDayKey(heat.from)} to={formatDayKey(heat.to)} formatValue={formatDuration} />
      </> : <>
        <h3>{L('Haftanın günü ve saati', 'Weekday and hour')}</h3>
        {range?.partial && <p>{rhythmHeading(period.label, range)}</p>}
        <RhythmDots grid={buildRhythm(rows, metric)} source={activitySource(act)} formatValue={formatDuration} />
      </>}
  </section>;
}

function Notes({ summary }: { summary: StatsSummary }) {
  const keep = useKeepSearch();
  const query = useQuery('reviews|updated|4', signal => listReviews({ limit: 4, sort: 'updated' }, { signal }), { staleMs: 0 });
  const reviews = query.error ? [] : query.data?.items ?? [];
  const r = summary.rankings;
  const topWatch = [r.shows?.[0], r.movies?.[0]].sort((a,b) => (b?.count ?? 0) - (a?.count ?? 0))[0];
  const picks = [
    ['music', r.artists?.[0]], ['watch', topWatch], ['games', r.games?.[0]], ['usage', r.apps?.[0]],
    ['books', r.books?.[0]], ['work', r.tasks?.[0]],
  ] as const;
  const reviewKinds = { show: 'shows', movie: 'movies', game: 'games', book: 'books' } as const;
  const reviewSources = { show: 'watch', movie: 'watch', game: 'games', book: 'books' } as const;
  if (query.loading) return <Skeleton variant="block" height={260} />;
  return <section className="k-card ov-panel ov-notes">
    <header className="ov-row">
      <h2>{reviews.length ? L('Son İncelemeler ve Notlar', 'Recent Reviews and Notes') : L('Dönemin Öne Çıkanları', 'Period Highlights')}</h2>
      <Link className="ov-all" to="/incelemeler">{reviews.length ? L('Tümü', 'All') : L('İncelemeler', 'Reviews')} →</Link>
    </header>
    {reviews.length ? reviews.slice(0, 4).map(item => {
      const source = reviewSources[item.kind];
      const Icon = SOURCES[source].icon;
      const matches = r[reviewKinds[item.kind]]?.filter(row => row.name === item.title);
      const cover = matches?.length === 1 ? matches[0]?.image_event : undefined;
      const stars = Math.min(5, Math.max(0, Math.round((item.rating ?? 0) / 2)));
      return <Link className="ov-note" key={item.kind + item.item_key} to="/incelemeler">
        {cover ? <Poster title={item.title} eventId={cover} source={source} ratio="2:3" hover={false} />
          : <span className="ov-kind" data-source={source}><Icon size={18} aria-label={SOURCES[source].label} /></span>}
        <div><strong>{item.title}</strong>
          {item.rating !== null && <b><span aria-hidden="true">{'★'.repeat(stars)}{'☆'.repeat(5 - stars)}</span> {item.rating}/10</b>}
          <p>{item.spoiler ? L('Spoiler içerir', 'Contains spoilers') : item.body}</p>
        </div>
      </Link>;
    }) : picks.flatMap(([source, row]) => row ? [
      <Link className="ov-note" key={source} to={keep(SOURCES[source].path)}>
        <Poster source={source} eventId={row.image_event} title={row.name} hover={false} />
        <div>
          <h3>{source === 'music' ? L('En çok dinlediklerin', 'Most played') : SOURCES[source].label}</h3>
          <strong>{row.name}</strong><p>{row.seconds ? formatDuration(row.seconds) : formatNumber(row.count)}</p>
        </div>
      </Link>,
    ] : []).slice(0, 4)}
  </section>;
}

export function Overview() {
  const period = usePeriod();
  const summary = useStatsSummary({ ...period.params, limit: 12 });
  const now = useNow();
  const views = nowViews(now.data);
  const live = views.length > 0;
  const { openDetail, modal } = useMediaDetailModal();
  return (
    <div className="k-page ov-page">
      {live && <Reveal><NowHero views={views} /></Reveal>}
      {summary.loading ? <Skeleton variant="block" height={200} />
        : summary.error ? <ErrorState error={summary.error} onRetry={summary.refetch} />
        : summary.data && (isEmptySummary(summary.data) ? (
          <EmptyState title={L('Bu dönemde kayıt yok', 'Nothing recorded in this period')} description={<EmptyHint lead={L(`${period.label} için hiçbir kaynaktan veri bulunamadı; başka bir dönem de seçebilirsin.`, `No source has data for ${period.label}; you can also pick another period.`)} />} action={emptyAction()} />
        ) : <>
          {!live && !now.loading && <PeriodHero summary={summary.data} period={period} />}
          <Showcase key={period.key} summary={summary.data} onOpenDetail={openDetail} />
          <div className="ov-bottom">
            <Rhythm period={period} summary={summary.data} live={live} />
            <Notes summary={summary.data} />
          </div>
        </>)}
      {modal}
    </div>
  );
}
