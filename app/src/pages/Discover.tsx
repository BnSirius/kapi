import { CalendarDays, Compass, PlugZap, Sparkles, Tv } from 'lucide-react';
import { useMemo, useState, type ReactNode } from 'react';
import { useDiscoverCalendar, useDiscoverContinue, useDiscoverRecommendations, useDiscoverSimilar } from '../api/hooks';
import { describeError, isApiError } from '../api/errors';
import type { CalendarItem, ContinueItem, TitleResult } from '../api/types';
import { EmptyState, ErrorState, Poster, SectionHeader, Shelf, ShelfItem, Skeleton } from '../components';
import { formatRelative } from '../lib/format';
import { dayLabel, localToday, parseDayKey } from '../lib/period';
import { episodeCode } from './OverviewLib';
import { Reveal } from './OverviewKit';
import { byLang, L, locale } from '../lib/i18n';

/** 409 `TMDB_NOT_CONFIGURED`: sunucuda TMDB anahtarı yok. */
export const isTmdbMissing = (e: unknown) => isApiError(e) && e.status === 409 && e.code === 'TMDB_NOT_CONFIGURED';

/** `what`: [TR, EN] başlık ("Takvim" / "Calendar"). */
export function TmdbNote({ what }: { what: [string, string] }) {
  const [tr, en] = what;
  return (
    <div className="dc-note" role="status" data-kind="tmdb">
      <span className="dc-note__icon" aria-hidden="true"><PlugZap size={20} /></span>
      <div>
        <p className="dc-note__title">{L(`${tr} için TMDB gerekiyor`, `${en} needs TMDB`)}</p>
        <p className="dc-note__text">
          {L(
            `TMDB henüz bağlı değil. Yönetim panelinden TMDB'yi aç; ${tr.toLocaleLowerCase('tr-TR')} burada görünmeye başlar.`,
            `TMDB is not connected yet. Turn it on in the admin panel and ${en.toLowerCase()} will show up here.`,
          )}{' '}
          <a className="dc-note__link" href="/panel/">{L('Yönetim paneline git', 'Open the admin panel')}</a>
        </p>
      </div>
    </div>
  );
}

const stateLabel: Record<ContinueItem['state'], string> = byLang({ ready: ['Hazır', 'Ready'], upcoming: ['Yakında', 'Soon'], unknown: ['Bilinmiyor', 'Unknown'] });

/** "3 gün sonra" gibi; air_date gün anahtarıdır, yerel gün başına göre. */
function dayDistance(key: string, today: Date = localToday()): string {
  const d = parseDayKey(key);
  if (!d) return key;
  const n = Math.round((d.getTime() - today.getTime()) / 86_400_000);
  if (n === 0) return L('Bugün', 'Today');
  if (n === 1) return L('Yarın', 'Tomorrow');
  if (n === -1) return L('Dün', 'Yesterday');
  return n > 0 ? L(`${n} gün sonra`, `in ${n} days`) : L(`${-n} gün önce`, `${-n} days ago`);
}

// ---- İzlemeye devam --------------------------------------------------------------------------

function ContinueCard({ item }: { item: ContinueItem }) {
  const { show, last_watched: last, next, state } = item;
  const nextCaption = state === 'ready' ? L('Sıradaki', 'Up next') : state === 'upcoming' ? (next?.air_date ? dayDistance(next.air_date) : L('Yakında', 'Soon')) : L('Bilinmiyor', 'Unknown');
  return (
    <article className="dc-continue" data-source="watch" data-state={state}>
      <div className="dc-continue__art"><Poster title={show.name} source="watch" ratio="2:3" /></div>
      <div className="dc-continue__body">
        <span className="dc-continue__state">{stateLabel[state]}</span>
        <h3 className="dc-continue__name" title={show.name}>{show.name}</h3>
        <ol className="dc-steps" aria-label={L('İlerleme', 'Progress')}>
          <li className="dc-steps__item" data-done="true">
            <span className="dc-steps__dot" aria-hidden="true" />
            <span className="dc-steps__code k-num">{episodeCode(last.season, last.episode)}</span>
            <span className="dc-steps__cap">{L(`${formatRelative(last.watched_at)} izledin`, `watched ${formatRelative(last.watched_at)}`)}</span>
          </li>
          <li className="dc-steps__item" data-done="false" data-state={state}>
            <span className="dc-steps__dot" aria-hidden="true" />
            <span className="dc-steps__code k-num">{next ? episodeCode(next.season, next.episode) : '—'}</span>
            <span className="dc-steps__cap">{nextCaption}</span>
          </li>
        </ol>
      </div>
    </article>
  );
}

function ContinueSection({ q }: { q: ReturnType<typeof useDiscoverContinue> }) {
  const head = <SectionHeader title={L('İzlemeye devam et', 'Continue watching')} subtitle={L('Bıraktığın yerden, sıradaki bölümle.', 'Pick up where you left off.')} />;
  if (q.loading) return <div>{head}<div className="dc-skel-row">{[0, 1, 2].map((i) => <Skeleton key={i} variant="block" height={176} />)}</div></div>;
  if (q.error) return <div>{head}<ErrorState error={q.error} onRetry={q.refetch} /></div>;
  if (!q.data || q.data.items.length === 0) {
    return <div>{head}<EmptyState icon={Tv} title={L('Devam edecek dizi yok', 'Nothing to continue')} description={L("Trakt'tan bir dizi izlediğinde sıradaki bölümü burada göreceksin.", 'When you watch a show on Trakt, the next episode shows up here.')} /></div>;
  }
  return (
    <div>
      {!q.data.enriched && <p className="dc-hint dc-hint--top">{L('TMDB bağlı olmadığı için sıradaki bölüm bilgisi eksik olabilir.', 'TMDB is not connected, so next-episode details may be missing.')}</p>}
      <Shelf title={L('İzlemeye devam et', 'Continue watching')} subtitle={L('Bıraktığın yerden, sıradaki bölümle.', 'Pick up where you left off.')} className="dc-shelf">
        {q.data.items.map((it) => (
          <div key={it.show.tmdb_id} className="k-shelf__item dc-continue-item"><ContinueCard item={it} /></div>
        ))}
      </Shelf>
    </div>
  );
}

// ---- Takvim ----------------------------------------------------------------------------------

function groupByDay(items: CalendarItem[]): Array<{ day: string; items: CalendarItem[] }> {
  const map = new Map<string, CalendarItem[]>();
  for (const it of [...items].sort((a, b) => a.air_date.localeCompare(b.air_date) || a.show.name.localeCompare(b.show.name, locale()))) {
    map.set(it.air_date, [...(map.get(it.air_date) ?? []), it]);
  }
  return [...map].map(([day, list]) => ({ day, items: list }));
}

function CalendarSection({ q }: { q: ReturnType<typeof useDiscoverCalendar> }) {
  const groups = useMemo(() => (q.data ? groupByDay(q.data.items) : []), [q.data]);
  return (
    <div>
      <SectionHeader title={L('Yaklaşan bölümler', 'Upcoming episodes')} subtitle={L('Takip ettiğin dizilerin önümüzdeki iki haftası.', 'The next two weeks of the shows you follow.')} />
      {q.loading ? (
        <div className="dc-skel-row">{[0, 1, 2].map((i) => <Skeleton key={i} variant="block" height={150} />)}</div>
      ) : isTmdbMissing(q.error) ? (
        <TmdbNote what={['Takvim', 'Calendar']} />
      ) : q.error ? (
        <ErrorState error={q.error} onRetry={q.refetch} />
      ) : groups.length === 0 ? (
        <EmptyState icon={CalendarDays} title={L('Önümüzdeki günlerde yeni bölüm yok', 'No new episodes coming up')} description={L('Takip ettiğin dizilerden yayın tarihi yaklaşan olduğunda burada görünür.', 'Episodes of the shows you follow appear here as they get close to airing.')} />
      ) : (
        <>
          {q.data?.partial && <p className="dc-hint">{L('Bazı dizilerin takvimi alınamadı; liste eksik olabilir.', 'Some shows could not be loaded; the list may be incomplete.')}</p>}
          <div className="dc-cal">
            {groups.map((g, gi) => {
              const d = parseDayKey(g.day);
              return (
                <Reveal key={g.day} delay={Math.min(gi, 6) * 0.04} className="dc-day">
                  <header className="dc-day__head">
                    <span className="dc-day__rel">{dayDistance(g.day)}</span>
                    <span className="dc-day__date">{d ? dayLabel(d, true) : g.day}</span>
                  </header>
                  <ul className="dc-day__list">
                    {g.items.map((it) => (
                      <li key={`${it.show.tmdb_id}-${it.season}-${it.episode}`} className="dc-ep" data-source="watch">
                        <div className="dc-ep__art"><Poster title={it.show.name} source="watch" ratio="2:3" hover={false} /></div>
                        <div className="dc-ep__text">
                          <strong className="dc-ep__show">{it.show.name}</strong>
                          <span className="dc-ep__sub">
                            <span className="k-num">{episodeCode(it.season, it.episode)}</span>
                            {it.episode_name ? ` · ${it.episode_name}` : ''}
                          </span>
                        </div>
                      </li>
                    ))}
                  </ul>
                </Reveal>
              );
            })}
          </div>
        </>
      )}
    </div>
  );
}

// ---- Öneriler ve benzerler -------------------------------------------------------------------

function TitleCard({ t }: { t: TitleResult }) {
  return (
    <article className="dc-title" data-source="watch" title={t.overview || undefined}>
      <Poster title={t.title} source="watch" ratio="2:3" />
      <h3 className="dc-title__name">{t.title}</h3>
      <p className="dc-title__meta">
        <span className="dc-title__kind">{t.kind === 'movie' ? L('Film', 'Movie') : L('Dizi', 'Show')}</span>
        {t.year ? <span className="k-num"> · {t.year}</span> : null}
        {t.genres.length > 0 ? ` · ${t.genres.slice(0, 2).join(', ')}` : ''}
      </p>
    </article>
  );
}

function TitleShelf({ title, subtitle, results, icon, emptyText, action }: {
  title: string; subtitle?: string; results: TitleResult[]; icon?: typeof Sparkles; emptyText: string; action?: ReactNode;
}) {
  if (results.length === 0) return <EmptyState icon={icon} title={title} description={emptyText} />;
  return (
    <Shelf title={title} subtitle={subtitle} action={action} className="dc-shelf">
      {results.map((t) => (
        <ShelfItem key={`${t.kind}-${t.tmdb_id}`} width={160}><TitleCard t={t} /></ShelfItem>
      ))}
    </Shelf>
  );
}

function RecommendationsSection({ q }: { q: ReturnType<typeof useDiscoverRecommendations> }) {
  return (
    <div>
      {q.loading ? (
        <>
          <SectionHeader title={L('Sana önerilenler', 'Picked for you')} />
          <div className="dc-skel-row dc-skel-row--posters">{Array.from({ length: 6 }, (_, i) => <Skeleton key={i} variant="poster" />)}</div>
        </>
      ) : isTmdbMissing(q.error) ? (
        <>
          <SectionHeader title={L('Sana önerilenler', 'Picked for you')} />
          <TmdbNote what={['Öneriler', 'Recommendations']} />
        </>
      ) : q.error ? (
        <>
          <SectionHeader title={L('Sana önerilenler', 'Picked for you')} />
          <ErrorState error={q.error} onRetry={q.refetch} />
        </>
      ) : q.data ? (
        <TitleShelf
          title={L('Sana önerilenler', 'Picked for you')}
          subtitle={q.data.seed?.title ? L(`${q.data.seed.title} izleme geçmişine göre`, `Based on watching ${q.data.seed.title}`) : L('İzleme geçmişine göre', 'Based on your watch history')}
          results={q.data.results} icon={Sparkles} emptyText={L('Öneri üretmek için biraz daha izleme geçmişi gerekiyor.', 'A bit more watch history is needed for recommendations.')}
        />
      ) : null}
    </div>
  );
}

interface Seed { kind: 'movie' | 'show'; tmdbId: number; title: string }

function SimilarSection({ seeds, recs }: { seeds: Seed[]; recs: ReturnType<typeof useDiscoverRecommendations> }) {
  const [picked, setPicked] = useState<number | null>(null);
  const seed = seeds.find((s) => s.tmdbId === picked) ?? seeds[0] ?? null;
  const q = useDiscoverSimilar(seed ? { kind: seed.kind, tmdbId: seed.tmdbId, limit: 20 } : null);
  const select = seeds.length > 1 && (
    <label className="dc-select">
      <span className="dc-select__label">{L('Tohum', 'Based on')}</span>
      <select value={seed?.tmdbId} onChange={(e) => setPicked(Number(e.target.value))} aria-label={L('Benzerlerin baz alınacağı yapım', 'Title to find similar ones for')}>
        {seeds.map((s) => <option key={s.tmdbId} value={s.tmdbId}>{s.title}</option>)}
      </select>
    </label>
  );
  const title = seed ? L(`${seed.title} gibi`, `Like ${seed.title}`) : L('Benzer yapımlar', 'Similar titles');
  return (
    <div>
      {!seed ? (
        <>
          <SectionHeader title={L('Benzer yapımlar', 'Similar titles')} />
          {isTmdbMissing(recs.error) ? <TmdbNote what={['Benzer yapımlar', 'Similar titles']} /> : recs.loading ? (
            <div className="dc-skel-row dc-skel-row--posters">{Array.from({ length: 6 }, (_, i) => <Skeleton key={i} variant="poster" />)}</div>
          ) : (
            <EmptyState icon={Compass} title={L('Henüz bir tohum yok', 'Nothing to start from yet')} description={L('Bir dizi izlediğinde ona benzer yapımları burada önereceğiz.', 'Watch a show and similar titles will be suggested here.')} />
          )}
        </>
      ) : q.loading ? (
        <>
          <SectionHeader title={title} action={select || undefined} />
          <div className="dc-skel-row dc-skel-row--posters">{Array.from({ length: 6 }, (_, i) => <Skeleton key={i} variant="poster" />)}</div>
        </>
      ) : isTmdbMissing(q.error) ? (
        <>
          <SectionHeader title={L('Benzer yapımlar', 'Similar titles')} />
          <TmdbNote what={['Benzer yapımlar', 'Similar titles']} />
        </>
      ) : q.error ? (
        <>
          <SectionHeader title={title} action={select || undefined} />
          <ErrorState error={q.error} onRetry={q.refetch} />
        </>
      ) : q.data ? (
        <TitleShelf title={title} subtitle={L('Aynı tadı verenler', 'In the same vein')} results={q.data.results} action={select || undefined} emptyText={L('Bu yapıma benzer bir şey bulunamadı.', 'Nothing similar was found.')} />
      ) : null}
    </div>
  );
}

// ---- Sayfa -----------------------------------------------------------------------------------

export function Discover() {
  const cont = useDiscoverContinue(12);
  const cal = useDiscoverCalendar(14);
  const recs = useDiscoverRecommendations({ limit: 20 });

  const seeds = useMemo<Seed[]>(() => {
    const out: Seed[] = (cont.data?.items ?? []).slice(0, 8).map((i) => ({ kind: 'show', tmdbId: i.show.tmdb_id, title: i.show.name }));
    const s = recs.data?.seed;
    if (s && s.title && !out.some((x) => x.tmdbId === s.tmdb_id)) out.push({ kind: s.kind, tmdbId: s.tmdb_id, title: s.title });
    return out;
  }, [cont.data, recs.data]);

  // Birden çok bölüm aynı nedenle (ör. bağlantı yok) düşerse tek uyarı gösterilir.
  const failed = [cont, cal, recs].filter((q) => q.error && !isTmdbMissing(q.error));
  if (failed.length > 1 && failed.every((q) => describeError(q.error) === describeError(failed[0]!.error))) {
    return (
      <div className="k-page dc-page" data-source="watch">
        <ErrorState error={failed[0]!.error} onRetry={() => failed.forEach((q) => q.refetch())} />
      </div>
    );
  }

  return (
    <div className="k-page dc-page" data-source="watch">
      <Reveal><ContinueSection q={cont} /></Reveal>
      <Reveal delay={0.06}><CalendarSection q={cal} /></Reveal>
      <Reveal delay={0.1}><RecommendationsSection q={recs} /></Reveal>
      <Reveal delay={0.14}><SimilarSection seeds={seeds} recs={recs} /></Reveal>
    </div>
  );
}
