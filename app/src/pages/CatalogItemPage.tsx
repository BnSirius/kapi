import {
  ArrowLeft, BookOpen, Calendar, Clapperboard, Clock, Disc3, Gamepad2, Globe,
  Hash, History, Layers, Lock, Music, Star, TriangleAlert, Tv, User,
} from 'lucide-react';
import { useCallback, useEffect, useId, useRef, useState } from 'react';
import { Link, useNavigate, useParams } from 'react-router';
import { getCatalogHistory } from '../api/endpoints';
import { describeError } from '../api/errors';
import { useCatalogChildren, useCatalogItem } from '../api/hooks';
import type { CatalogMediaKind, MediaItemChild, MediaItemDetail, MediaItemHistoryEntry } from '../api/types';
import { ErrorState, Skeleton, SpoilerText } from '../components';
import { formatDuration, formatNumber } from '../lib/format';
import { L, plural } from '../lib/i18n';
import { formatReviewDate } from '../lib/reviews';
import type { SourceKey } from '../lib/sources';
import './CatalogItemPage.css';

const HISTORY_PAGE_LIMIT = 15;

function sourceForKind(kind: string): SourceKey {
  switch (kind) {
    case 'game': return 'games';
    case 'book': return 'books';
    case 'artist':
    case 'album':
    case 'track':
      return 'music';
    default: return 'watch';
  }
}

function kindMeta(kind: string) {
  switch (kind) {
    case 'show': return { label: L('Dizi', 'Show'), Icon: Tv };
    case 'season': return { label: L('Sezon', 'Season'), Icon: Tv };
    case 'episode': return { label: L('Bölüm', 'Episode'), Icon: Tv };
    case 'movie': return { label: L('Film', 'Movie'), Icon: Clapperboard };
    case 'game': return { label: L('Oyun', 'Game'), Icon: Gamepad2 };
    case 'book': return { label: L('Kitap', 'Book'), Icon: BookOpen };
    case 'artist': return { label: L('Sanatçı', 'Artist'), Icon: User };
    case 'album': return { label: L('Albüm', 'Album'), Icon: Disc3 };
    case 'track': return { label: L('Parça', 'Track'), Icon: Music };
    default: return { label: kind, Icon: Hash };
  }
}

function childrenHeading(kind: CatalogMediaKind): string {
  switch (kind) {
    case 'show': return L('Sezonlar ve bölümler', 'Seasons & episodes');
    case 'season': return L('Bölümler', 'Episodes');
    case 'artist': return L('Albümler', 'Albums');
    case 'album': return L('Parçalar', 'Tracks');
    default: return L('Alt öğeler', 'Related items');
  }
}

function countLabelFor(kind: CatalogMediaKind, count: number): string {
  switch (kind) {
    case 'show':
    case 'movie':
    case 'episode':
    case 'season':
      return L(`${formatNumber(count)} izleme`, `${formatNumber(count)} ${plural(count, 'watch', 'watches')}`);
    case 'game':
      return L(`${formatNumber(count)} oturum`, `${formatNumber(count)} ${plural(count, 'session', 'sessions')}`);
    case 'book':
      return L(`${formatNumber(count)} bitirme`, `${formatNumber(count)} ${plural(count, 'finish', 'finishes')}`);
    case 'artist':
    case 'album':
    case 'track':
      return L(`${formatNumber(count)} dinleme`, `${formatNumber(count)} ${plural(count, 'play', 'plays')}`);
  }
}

function hasChildren(detail: MediaItemDetail): boolean {
  const cs = detail.children_summary;
  const counts = [cs.season_count, cs.episode_count, cs.album_count, cs.track_count];
  if (counts.some((n) => typeof n === 'number' && n > 0)) return true;
  return detail.kind === 'show' || detail.kind === 'season' || detail.kind === 'artist' || detail.kind === 'album';
}

function readString(obj: Record<string, unknown>, key: string): string | null {
  const v = obj[key];
  return typeof v === 'string' && v.trim().length > 0 ? v.trim() : null;
}

function readNumber(obj: Record<string, unknown>, key: string): number | null {
  const v = obj[key];
  return typeof v === 'number' && Number.isFinite(v) ? v : null;
}

function readStringArray(obj: Record<string, unknown>, key: string): string[] {
  const v = obj[key];
  if (!Array.isArray(v)) return [];
  return v.filter((x): x is string => typeof x === 'string' && x.trim().length > 0);
}

function ChildRow({ child }: { child: MediaItemChild }) {
  const { label, Icon } = kindMeta(child.kind);
  const lastDate = child.last_at ? formatReviewDate(child.last_at) : '';
  return (
    <li>
      <Link to={`/katalog/${encodeURIComponent(child.id)}`} className="cat-child">
        <div className="cat-child__pos k-num" aria-hidden="true">
          {child.position !== null ? child.position : <Icon size={15} />}
        </div>
        <div className="cat-child__main">
          <div className="cat-child__head">
            <span className="cat-child__title">{child.title}</span>
            <span className="cat-badge">{label}</span>
          </div>
          {(child.subtitle || child.release_year !== null) && (
            <div className="cat-child__sub">
              {child.subtitle && <span>{child.subtitle}</span>}
              {child.release_year !== null && <span className="k-num">{child.release_year}</span>}
            </div>
          )}
        </div>
        <div className="cat-child__stats k-num">
          {child.play_count > 0 && (
            <span>{L(`${formatNumber(child.play_count)}×`, `${formatNumber(child.play_count)}×`)}</span>
          )}
          {child.total_seconds > 0 && <span>{formatDuration(child.total_seconds)}</span>}
          {lastDate && <time dateTime={child.last_at ?? undefined}>{lastDate}</time>}
        </div>
      </Link>
    </li>
  );
}

export function CatalogItemPage() {
  const { id } = useParams<{ id: string }>();
  const navigate = useNavigate();

  const [selectedSeason, setSelectedSeason] = useState<number | undefined>(undefined);
  const [revealedSpoiler, setRevealedSpoiler] = useState(false);

  const [historyItems, setHistoryItems] = useState<MediaItemHistoryEntry[]>([]);
  const [nextCursor, setNextCursor] = useState<string | null>(null);
  const [historyLoading, setHistoryLoading] = useState(Boolean(id));
  const [historyLoadingMore, setHistoryLoadingMore] = useState(false);
  const [historyError, setHistoryError] = useState<string | null>(null);
  const histReqSeq = useRef(0);
  const histAbortRef = useRef<AbortController | null>(null);
  const spoilerBodyId = useId();

  const [knownSeasons, setKnownSeasons] = useState<number[]>([]);

  useEffect(() => {
    setSelectedSeason(undefined);
    setKnownSeasons([]);
    setRevealedSpoiler(false);
  }, [id]);

  const itemQuery = useCatalogItem(id);
  const detail = itemQuery.data;
  const shouldLoadChildren = Boolean(detail && hasChildren(detail));
  const childrenQuery = useCatalogChildren(
    shouldLoadChildren ? id : null,
    { season: detail?.kind === 'show' ? selectedSeason : undefined },
  );

  useEffect(() => {
    if (detail?.kind !== 'show' || selectedSeason !== undefined) return;
    const items = childrenQuery.data?.items;
    if (!items) return;
    const nums = Array.from(
      new Set(
        items
          .map((item) => item.position)
          .filter((n): n is number => typeof n === 'number' && Number.isInteger(n) && n > 0),
      ),
    ).sort((a, b) => a - b);
    if (nums.length > 0) setKnownSeasons(nums);
  }, [detail?.kind, selectedSeason, childrenQuery.data]);

  const loadHistory = useCallback(async (targetId: string, cursor?: string) => {
    const append = cursor !== undefined;
    histAbortRef.current?.abort();
    const ctrl = new AbortController();
    histAbortRef.current = ctrl;
    const seq = ++histReqSeq.current;

    if (append) setHistoryLoadingMore(true);
    else {
      setHistoryItems([]);
      setNextCursor(null);
      setHistoryLoading(true);
      setHistoryError(null);
    }

    try {
      const page = await getCatalogHistory(
        targetId,
        { limit: HISTORY_PAGE_LIMIT, cursor },
        { signal: ctrl.signal },
      );
      if (ctrl.signal.aborted || seq !== histReqSeq.current) return;
      setHistoryItems((prev) => {
        if (!append) return page.items;
        const seen = new Set(prev.map((entry) => entry.id));
        const merged = [...prev];
        for (const entry of page.items) {
          if (!seen.has(entry.id)) {
            seen.add(entry.id);
            merged.push(entry);
          }
        }
        return merged;
      });
      setNextCursor(page.next_cursor);
      setHistoryError(null);
    } catch (err) {
      if (ctrl.signal.aborted || seq !== histReqSeq.current) return;
      setHistoryError(describeError(err));
    } finally {
      if (seq === histReqSeq.current) {
        setHistoryLoading(false);
        setHistoryLoadingMore(false);
      }
    }
  }, []);

  useEffect(() => {
    if (!id) {
      setHistoryItems([]);
      setNextCursor(null);
      setHistoryLoading(false);
      return;
    }
    void loadHistory(id);
    return () => histAbortRef.current?.abort();
  }, [id, loadHistory]);

  const handleBack = () => {
    if (window.history.length > 1) navigate(-1);
    else navigate('/ara');
  };

  const activeSource: SourceKey = detail ? sourceForKind(detail.kind) : 'watch';

  const renderSummaryChips = (d: MediaItemDetail) => {
    const chips: { key: string; node: React.ReactNode }[] = [];
    if (d.release_year !== null) {
      chips.push({ key: 'year', node: <><Calendar size={12} aria-hidden="true" /><span className="k-num">{d.release_year}</span></> });
    }
    const dev = readString(d.metadata, 'developer');
    if (dev) chips.push({ key: 'dev', node: <span>{dev}</span> });
    const author = readString(d.metadata, 'author');
    if (author) chips.push({ key: 'author', node: <><User size={12} aria-hidden="true" /><span>{author}</span></> });
    const platform = readString(d.metadata, 'platform');
    if (platform) chips.push({ key: 'platform', node: <span>{platform}</span> });
    const dur = readNumber(d.metadata, 'duration_s');
    if (dur !== null && dur > 0) {
      chips.push({ key: 'dur', node: <><Clock size={12} aria-hidden="true" /><span className="k-num">{formatDuration(dur)}</span></> });
    }
    const cs = d.children_summary;
    if (typeof cs.season_count === 'number' && cs.season_count > 0) {
      chips.push({ key: 'seasons', node: <span className="k-num">{L(`${formatNumber(cs.season_count)} sezon`, `${formatNumber(cs.season_count)} ${plural(cs.season_count, 'season', 'seasons')}`)}</span> });
    }
    if (typeof cs.episode_count === 'number' && cs.episode_count > 0) {
      chips.push({ key: 'episodes', node: <span className="k-num">{L(`${formatNumber(cs.episode_count)} bölüm`, `${formatNumber(cs.episode_count)} ${plural(cs.episode_count, 'episode', 'episodes')}`)}</span> });
    }
    if (typeof cs.album_count === 'number' && cs.album_count > 0) {
      chips.push({ key: 'albums', node: <span className="k-num">{L(`${formatNumber(cs.album_count)} albüm`, `${formatNumber(cs.album_count)} ${plural(cs.album_count, 'album', 'albums')}`)}</span> });
    }
    if (typeof cs.track_count === 'number' && cs.track_count > 0) {
      chips.push({ key: 'tracks', node: <span className="k-num">{L(`${formatNumber(cs.track_count)} parça`, `${formatNumber(cs.track_count)} ${plural(cs.track_count, 'track', 'tracks')}`)}</span> });
    }
    if (chips.length === 0) return null;
    return (
      <div className="cat-chips">
        {chips.map((c) => <span key={c.key} className="cat-chip">{c.node}</span>)}
      </div>
    );
  };

  const renderReviewCard = (d: MediaItemDetail) => {
    const rev = d.review;
    if (!rev) return null;
    const rating = typeof rev.rating === 'number' && Number.isFinite(rev.rating) ? rev.rating : null;
    const body = typeof rev.body === 'string' ? rev.body : '';
    const spoiler = rev.spoiler === true;
    const visibility = rev.visibility === 'public' || rev.visibility === 'private' ? rev.visibility : null;
    const updatedAt = typeof rev.updated_at === 'string' ? rev.updated_at : '';
    const dateText = updatedAt ? formatReviewDate(updatedAt) : '';

    return (
      <section className="cat-card" aria-label={L('İnceleme özeti', 'Review summary')}>
        <div className="cat-card__head">
          <h3 className="cat-card__title">
            <Star size={16} aria-hidden="true" />
            <span>{L('İncelemen', 'Your review')}</span>
          </h3>
          <Link to="/incelemeler" className="cat-link">{L('Tüm incelemeler', 'All reviews')}</Link>
        </div>

        <div className="cat-review__meta">
          {rating !== null && (
            <span className="cat-rating k-num" aria-label={L(`Puan: ${rating} / 10`, `Rating: ${rating} / 10`)}>
              <Star size={12} aria-hidden="true" />
              <span>{rating}/10</span>
            </span>
          )}
          {visibility && (
            <span className={`cat-badge ${visibility === 'public' ? 'cat-badge--public' : ''}`}>
              {visibility === 'public' ? <Globe size={11} aria-hidden="true" /> : <Lock size={11} aria-hidden="true" />}
              {visibility === 'public' ? L('Herkese açık', 'Public') : L('Özel', 'Private')}
            </span>
          )}
          {spoiler && (
            <span className="cat-badge cat-badge--spoiler">
              <TriangleAlert size={11} aria-hidden="true" />
              {L('Spoiler', 'Spoiler')}
            </span>
          )}
          {dateText && <time dateTime={updatedAt}>{dateText}</time>}
        </div>

        {body && (
          <SpoilerText
            body={body}
            spoiler={spoiler}
            revealed={revealedSpoiler}
            bodyId={spoilerBodyId}
            onToggle={() => setRevealedSpoiler((v) => !v)}
          />
        )}
      </section>
    );
  };

  const renderChildrenSection = (d: MediaItemDetail) => {
    if (!shouldLoadChildren) return null;
    const seasonCount = typeof d.children_summary.season_count === 'number' ? d.children_summary.season_count : 0;
    const seasons = d.kind === 'show'
      ? (knownSeasons.length > 0
        ? knownSeasons
        : seasonCount > 0 ? Array.from({ length: seasonCount }, (_, i) => i + 1) : [])
      : [];
    const items = childrenQuery.data?.items ?? [];

    return (
      <section className="cat-card" aria-label={childrenHeading(d.kind)}>
        <div className="cat-card__head">
          <h3 className="cat-card__title">
            <Layers size={16} aria-hidden="true" />
            <span>{childrenHeading(d.kind)}</span>
          </h3>
          {seasons.length > 0 && (
            <div className="cat-seasons" role="group" aria-label={L('Sezon seçici', 'Season selector')}>
              <button
                type="button"
                className="cat-season-btn"
                aria-pressed={selectedSeason === undefined}
                onClick={() => setSelectedSeason(undefined)}
              >
                {L('Sezonlar', 'Seasons')}
              </button>
              {seasons.map((n) => (
                <button
                  key={n}
                  type="button"
                  className="cat-season-btn k-num"
                  aria-pressed={selectedSeason === n}
                  onClick={() => setSelectedSeason(n)}
                >
                  {L(`Sezon ${n}`, `Season ${n}`)}
                </button>
              ))}
            </div>
          )}
        </div>

        {childrenQuery.loading ? (
          <div className="cat-skel-rows" aria-busy="true">
            {[0, 1, 2].map((i) => <Skeleton key={i} variant="block" height={54} />)}
          </div>
        ) : childrenQuery.error !== undefined ? (
          <ErrorState
            error={childrenQuery.error}
            title={L('Alt öğeler alınamadı', 'Could not load children')}
            onRetry={() => childrenQuery.refetch()}
          />
        ) : items.length === 0 ? (
          <p className="cat-empty">{L('Bu seçim için kayıtlı alt öğe yok.', 'No child items found for this selection.')}</p>
        ) : (
          <ul className="cat-children-list">
            {items.map((child) => <ChildRow key={child.id} child={child} />)}
          </ul>
        )}
      </section>
    );
  };

  return (
    <div className="k-page cat-page" data-source={activeSource}>
      <nav className="cat-nav" aria-label={L('Sayfa gezintisi', 'Page navigation')}>
        <button type="button" className="cat-back" onClick={handleBack}>
          <ArrowLeft size={16} aria-hidden="true" />
          <span>{L('Geri', 'Back')}</span>
        </button>
        <Link to="/ara" className="cat-crumb">{L('Ara', 'Search')}</Link>
      </nav>

      {itemQuery.loading ? (
        <div className="cat-skel" aria-busy="true" aria-label={L('Yükleniyor', 'Loading')}>
          <Skeleton variant="block" height={200} />
          <div className="cat-body">
            <Skeleton variant="block" height={220} />
            <Skeleton variant="block" height={220} />
          </div>
        </div>
      ) : itemQuery.error !== undefined ? (
        <ErrorState
          error={itemQuery.error}
          title={L('Katalog öğesi alınamadı', 'Could not load catalog item')}
          onRetry={() => itemQuery.refetch()}
        />
      ) : detail ? (() => {
        const { label, Icon } = kindMeta(detail.kind);
        const overview = readString(detail.metadata, 'overview');
        const tagline = readString(detail.metadata, 'tagline');
        const genres = readStringArray(detail.metadata, 'genres');
        const attribution = readString(detail.metadata, 'attribution');
        const reviewRating = detail.review && typeof detail.review.rating === 'number' && Number.isFinite(detail.review.rating)
          ? detail.review.rating
          : null;
        const firstDate = detail.history_summary.first_at ? formatReviewDate(detail.history_summary.first_at) : '';
        const lastDate = detail.history_summary.last_at ? formatReviewDate(detail.history_summary.last_at) : '';

        return (
          <>
            <header className="cat-hero">
              <div className="cat-artwork" aria-hidden="true">
                <Icon size={44} />
              </div>

              <div className="cat-head">
                <div className="cat-badges">
                  <span className="cat-type">
                    <Icon size={12} aria-hidden="true" />
                    <span>{label}</span>
                  </span>
                  {reviewRating !== null && (
                    <span className="cat-rating k-num" aria-label={L(`Puanın: ${reviewRating} / 10`, `Your rating: ${reviewRating} / 10`)}>
                      <Star size={12} aria-hidden="true" />
                      <span>{reviewRating}/10</span>
                    </span>
                  )}
                </div>

                <h2 className="cat-title">{detail.title}</h2>
                {detail.subtitle && <p className="cat-subtitle">{detail.subtitle}</p>}
                {tagline && <p className="cat-tagline">{tagline}</p>}

                {renderSummaryChips(detail)}

                {genres.length > 0 && (
                  <div className="cat-genres" aria-label={L('Türler', 'Genres')}>
                    {genres.map((g) => <span key={g} className="cat-genre">{g}</span>)}
                  </div>
                )}

                {overview && <p className="cat-overview">{overview}</p>}

                {detail.identifiers.length > 0 && (
                  <div className="cat-idents" aria-label={L('Harici kimlikler', 'External identifiers')}>
                    {detail.identifiers.map((ident) => (
                      <span key={`${ident.scheme}:${ident.value}`} className="cat-ident">
                        <span className="cat-ident__scheme">{ident.scheme.toUpperCase()}</span>
                        <span className="cat-ident__value k-num">{ident.value}</span>
                      </span>
                    ))}
                  </div>
                )}

                {attribution && <p className="cat-attribution">{attribution}</p>}
              </div>
            </header>

            <div className="cat-body">
              <div className="cat-main">
                <div className="cat-stats" aria-label={L('Geçmiş özeti', 'History summary')}>
                  <div className="cat-stat">
                    <span className="cat-stat__label">{L('Kayıt', 'Activity')}</span>
                    <strong className="cat-stat__value k-num">{countLabelFor(detail.kind, detail.history_summary.count)}</strong>
                  </div>
                  <div className="cat-stat">
                    <span className="cat-stat__label">{L('Toplam süre', 'Total duration')}</span>
                    <strong className="cat-stat__value k-num">
                      {detail.history_summary.total_seconds > 0
                        ? formatDuration(detail.history_summary.total_seconds)
                        : '—'}
                    </strong>
                  </div>
                  <div className="cat-stat">
                    <span className="cat-stat__label">{L('İlk tarih', 'First seen')}</span>
                    <strong className="cat-stat__value">{firstDate || '—'}</strong>
                  </div>
                  <div className="cat-stat">
                    <span className="cat-stat__label">{L('Son tarih', 'Last seen')}</span>
                    <strong className="cat-stat__value">{lastDate || '—'}</strong>
                  </div>
                </div>
                {renderChildrenSection(detail)}
                {renderReviewCard(detail)}
              </div>

              <aside className="cat-aside">
                <section className="cat-card" aria-label={L('Kişisel zaman çizelgesi', 'Personal timeline')}>
                  <h3 className="cat-card__title">
                    <History size={16} aria-hidden="true" />
                    <span>{L('Kişisel zaman çizelgesi', 'Personal timeline')}</span>
                  </h3>

                  {historyLoading ? (
                    <div className="cat-skel-rows" aria-busy="true">
                      {[0, 1, 2].map((i) => <Skeleton key={i} variant="block" height={48} />)}
                    </div>
                  ) : historyError && historyItems.length === 0 ? (
                    <div className="cat-hist-err">
                      <p>{historyError}</p>
                      {id && (
                        <button type="button" className="k-btn k-btn--sm" onClick={() => void loadHistory(id)}>
                          {L('Yeniden dene', 'Try again')}
                        </button>
                      )}
                    </div>
                  ) : historyItems.length === 0 ? (
                    <p className="cat-empty">{L('Henüz geçmiş kaydı yok.', 'No history entries yet.')}</p>
                  ) : (
                    <>
                      <ul className="cat-history-list">
                        {historyItems.map((entry) => {
                          const d = formatReviewDate(entry.started_at);
                          return (
                            <li key={entry.id} className="cat-history-row">
                              <div className="cat-history-row__top">
                                {d && <time className="cat-history-row__date" dateTime={entry.started_at}>{d}</time>}
                                <span className="cat-badge">{entry.source}</span>
                                {entry.duration_s !== null && entry.duration_s > 0 && (
                                  <span className="cat-history-row__dur k-num">{formatDuration(entry.duration_s)}</span>
                                )}
                              </div>
                              <div className="cat-history-row__title">{entry.title}</div>
                              {entry.subtitle && <div className="cat-history-row__sub">{entry.subtitle}</div>}
                            </li>
                          );
                        })}
                      </ul>

                      {historyError && <p className="cat-hist-err__inline" role="alert">{historyError}</p>}

                      {nextCursor && id && (
                        <div className="cat-more">
                          <button
                            type="button"
                            className="k-btn"
                            disabled={historyLoadingMore}
                            aria-busy={historyLoadingMore}
                            onClick={() => void loadHistory(id, nextCursor)}
                          >
                            {historyLoadingMore ? L('Yükleniyor…', 'Loading…') : L('Daha fazla yükle', 'Load more')}
                          </button>
                        </div>
                      )}
                    </>
                  )}
                </section>
              </aside>
            </div>
          </>
        );
      })() : null}
    </div>
  );
}
