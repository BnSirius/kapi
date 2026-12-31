import {
  ArrowLeft, BookOpen, Calendar, Clapperboard, Clock, Gamepad2, History, Star, Tv, User,
} from 'lucide-react';
import { useCallback, useEffect, useId, useRef, useState, type FormEvent } from 'react';
import { Link, useLocation, useNavigate, useParams, useSearchParams } from 'react-router';
import { eventImageUrl, getMediaEventDetail } from '../api/endpoints';
import { useCanWriteSession, useReviewMutations } from '../api/hooks';
import type { MediaDetailType, MediaEventDetail, ReviewVisibility } from '../api/types';
import { ErrorState, InlineDeleteConfirm, Poster, ReviewForm, Skeleton, SpoilerText } from '../components';
import { formatDuration, formatNumber } from '../lib/format';
import { L, plural } from '../lib/i18n';
import { formatReviewDate, formatReviewWriteError, validateReviewBody } from '../lib/reviews';
import type { SourceKey } from '../lib/sources';
import './MediaDetailPage.css';

interface MediaRouteState {
  fallbackTitle?: string;
  source?: SourceKey;
  from?: string;
}

function sourceOfType(type: MediaDetailType): SourceKey {
  if (type === 'game') return 'games';
  if (type === 'book') return 'books';
  return 'watch';
}

function categoryLinkFor(type: MediaDetailType): { to: string; label: string } {
  switch (type) {
    case 'game': return { to: '/oyunlar', label: L('Oyunlar', 'Games') };
    case 'book': return { to: '/kitaplar', label: L('Kitaplar', 'Books') };
    default: return { to: '/izleme', label: L('İzleme', 'Watching') };
  }
}

function fallbackPathForSource(source?: SourceKey): string {
  if (source === 'games') return '/oyunlar';
  if (source === 'books') return '/kitaplar';
  return '/izleme';
}

function typeMeta(type: MediaDetailType) {
  switch (type) {
    case 'show': return { label: L('Dizi', 'Show'), Icon: Tv };
    case 'movie': return { label: L('Film', 'Movie'), Icon: Clapperboard };
    case 'episode': return { label: L('Bölüm', 'Episode'), Icon: Tv };
    case 'game': return { label: L('Oyun', 'Game'), Icon: Gamepad2 };
    case 'book': return { label: L('Kitap', 'Book'), Icon: BookOpen };
  }
}

function historyCountLabel(type: MediaDetailType, count: number): string {
  switch (type) {
    case 'show': return L(`${formatNumber(count)} bölüm`, `${formatNumber(count)} ${plural(count, 'episode', 'episodes')}`);
    case 'movie':
    case 'episode': return L(`${formatNumber(count)} izleme`, `${formatNumber(count)} ${plural(count, 'watch', 'watches')}`);
    case 'game': return L(`${formatNumber(count)} oturum`, `${formatNumber(count)} ${plural(count, 'session', 'sessions')}`);
    case 'book': return L(`${formatNumber(count)} bitirme`, `${formatNumber(count)} ${plural(count, 'finish', 'finishes')}`);
  }
}

export function MediaDetailPage() {
  const { eventId } = useParams<{ eventId: string }>();
  const [searchParams] = useSearchParams();
  const navigate = useNavigate();
  const location = useLocation();
  const routeState = (location.state ?? null) as MediaRouteState | null;

  const rawScope = searchParams.get('scope');
  const scope: 'event' | 'show' | undefined =
    rawScope === 'show' || rawScope === 'event' ? rawScope : undefined;

  const targetKey = `${eventId ?? ''}|${scope ?? ''}`;
  const canWrite = useCanWriteSession();
  const { saving, deleting, save, remove } = useReviewMutations(targetKey);

  const [detail, setDetail] = useState<MediaEventDetail | null>(null);
  const [loading, setLoading] = useState(Boolean(eventId));
  const [error, setError] = useState<unknown>(undefined);
  const [reloadTick, setReloadTick] = useState(0);

  const [rating, setRating] = useState<number | null>(null);
  const [body, setBody] = useState('');
  const [spoiler, setSpoiler] = useState(false);
  const [visibility, setVisibility] = useState<ReviewVisibility>('private');
  const [confirmingDelete, setConfirmingDelete] = useState(false);
  const [formError, setFormError] = useState<string | null>(null);
  const [statusMessage, setStatusMessage] = useState<string | null>(null);
  const [revealedSpoiler, setRevealedSpoiler] = useState(false);

  const spoilerBodyId = useId();
  const deleteBtnRef = useRef<HTMLButtonElement>(null);

  const syncReviewForm = useCallback((next: MediaEventDetail) => {
    const r = next.review;
    setRating(r?.rating ?? null);
    setBody(r?.body ?? '');
    setSpoiler(r?.spoiler ?? false);
    setVisibility(r?.visibility ?? 'private');
    setConfirmingDelete(false);
    setRevealedSpoiler(false);
    setFormError(null);
  }, []);

  const cancelConfirmDelete = useCallback(() => {
    setConfirmingDelete(false);
    requestAnimationFrame(() => {
      if (deleteBtnRef.current?.isConnected) deleteBtnRef.current.focus();
    });
  }, []);

  useEffect(() => {
    if (!eventId) {
      setDetail(null);
      setLoading(false);
      setError(new Error('missing_event_id'));
      return;
    }
    const ctrl = new AbortController();
    setLoading(true);
    setError(undefined);
    setStatusMessage(null);
    setFormError(null);
    setConfirmingDelete(false);
    setRevealedSpoiler(false);

    getMediaEventDetail(eventId, { scope, signal: ctrl.signal })
      .then((res) => {
        if (ctrl.signal.aborted) return;
        setDetail(res);
        syncReviewForm(res);
      })
      .catch((err) => {
        if (ctrl.signal.aborted) return;
        setError(err);
      })
      .finally(() => {
        if (!ctrl.signal.aborted) setLoading(false);
      });

    return () => ctrl.abort();
  }, [eventId, scope, reloadTick, syncReviewForm]);

  const activeSource: SourceKey = detail ? sourceOfType(detail.media_type) : (routeState?.source ?? 'watch');
  const ratio = detail?.media_type === 'game' ? '16:9' : '2:3';
  const reviewTarget = detail?.review_target ?? null;

  const handleBack = () => {
    if (routeState?.from) {
      navigate(routeState.from);
    } else if (window.history.length > 1) {
      navigate(-1);
    } else {
      navigate(detail ? categoryLinkFor(detail.media_type).to : fallbackPathForSource(routeState?.source));
    }
  };

  const handleSave = async (e: FormEvent) => {
    e.preventDefault();
    if (!detail || !reviewTarget || saving || deleting) return;

    const normalizedBody = validateReviewBody(body);
    if (normalizedBody === null) {
      setFormError(L(
        'İnceleme metni en fazla 8000 karakter olabilir ve geçersiz kontrol karakteri içeremez.',
        'Review text must be at most 8000 characters and contain no invalid control characters.',
      ));
      return;
    }
    if (rating === null && normalizedBody.length === 0) {
      setFormError(L('En az bir puan veya inceleme metni girilmeli.', 'Enter at least a rating or review text.'));
      return;
    }

    setFormError(null);
    setStatusMessage(null);
    const result = await save(reviewTarget.kind, reviewTarget.item_key, {
      title: reviewTarget.title,
      rating,
      body: normalizedBody,
      spoiler,
      visibility,
    });
    if (result.status === 'aborted') return;
    if (result.status === 'error') {
      setFormError(formatReviewWriteError(result.error));
      return;
    }
    const updated: MediaEventDetail = { ...detail, review: result.data };
    setDetail(updated);
    setBody(result.data.body);
    setRating(result.data.rating);
    setSpoiler(result.data.spoiler);
    setVisibility(result.data.visibility);
    setStatusMessage(L('İnceleme kaydedildi.', 'Review saved.'));
  };

  const handleDelete = async () => {
    if (!detail || !reviewTarget || deleting || saving) return;
    setFormError(null);
    setStatusMessage(null);
    const result = await remove(reviewTarget.kind, reviewTarget.item_key);
    if (result.status === 'aborted') return;
    if (result.status === 'error') {
      setFormError(formatReviewWriteError(result.error));
      return;
    }
    const updated: MediaEventDetail = { ...detail, review: null };
    setDetail(updated);
    syncReviewForm(updated);
    setStatusMessage(L('İnceleme silindi.', 'Review deleted.'));
  };

  const renderOverview = (d: MediaEventDetail) => {
    const { overview, show_overview: showOverview } = d.metadata;
    if (d.media_type === 'episode') {
      if (overview) {
        const hasSeparateShowOverview = Boolean(showOverview && showOverview.trim() !== overview.trim());
        return (
          <div className="mdp-overview-block">
            <p className="mdp-overview">{overview}</p>
            {hasSeparateShowOverview && (
              <details className="mdp-show-overview">
                <summary>{L('Dizi özeti', 'Show overview')}</summary>
                <p>{showOverview}</p>
              </details>
            )}
          </div>
        );
      }
      if (showOverview) {
        return (
          <div className="mdp-overview-block">
            <span className="mdp-overview-label">{L('Dizi özeti', 'Show overview')}</span>
            <p className="mdp-overview">{showOverview}</p>
          </div>
        );
      }
    } else if (overview) {
      return <p className="mdp-overview">{overview}</p>;
    }
    return (
      <p className="mdp-overview--empty">
        {L('Bu yapım için henüz önbelleğe alınmış bir özet yok.', 'No cached summary is available for this title yet.')}
      </p>
    );
  };

  const renderChips = (d: MediaEventDetail) => {
    const m = d.metadata;
    const chips: { key: string; node: React.ReactNode }[] = [];
    if (m.release_year !== null) {
      chips.push({ key: 'year', node: <><Calendar size={12} aria-hidden="true" /> <span className="k-num">{m.release_year}</span></> });
    }
    if (m.developer) chips.push({ key: 'dev', node: <span>{m.developer}</span> });
    if (m.author) chips.push({ key: 'author', node: <><User size={12} aria-hidden="true" /> <span>{m.author}</span></> });
    if (m.platform) chips.push({ key: 'platform', node: <span>{m.platform}</span> });
    if (m.seasons_count !== null && m.seasons_count > 0) {
      chips.push({
        key: 'seasons',
        node: <span className="k-num">{L(`${formatNumber(m.seasons_count)} sezon`, `${formatNumber(m.seasons_count)} ${plural(m.seasons_count, 'season', 'seasons')}`)}</span>,
      });
    }
    if (m.episodes_count !== null && m.episodes_count > 0) {
      chips.push({
        key: 'episodes',
        node: <span className="k-num">{L(`${formatNumber(m.episodes_count)} bölüm`, `${formatNumber(m.episodes_count)} ${plural(m.episodes_count, 'episode', 'episodes')}`)}</span>,
      });
    }
    if (m.duration_s !== null && m.duration_s > 0) {
      chips.push({ key: 'dur', node: <><Clock size={12} aria-hidden="true" /> <span className="k-num">{formatDuration(m.duration_s)}</span></> });
    }
    if (chips.length === 0) return null;
    return (
      <div className="mdp-chips">
        {chips.map((c) => <span key={c.key} className="mdp-chip">{c.node}</span>)}
      </div>
    );
  };

  const renderReviewSection = (d: MediaEventDetail) => {
    if (!d.review_target || (!canWrite && !d.review)) return null;
    const rt = d.review_target;
    const heading = d.media_type === 'episode'
      ? L(`Diziye puan ver: ${rt.title}`, `Rate show: ${rt.title}`)
      : L('Puanın ve incelemen', 'Your rating & review');

    if (!canWrite && d.review) {
      const r = d.review;
      const dateText = formatReviewDate(r.updated_at);
      return (
        <section className="mdp-card" aria-label={heading}>
          <h3 className="mdp-card__title">
            <Star size={16} aria-hidden="true" />
            <span>{heading}</span>
          </h3>
          <div className="mdp-readonly-review">
            <div className="mdp-readonly-review__head">
              {r.rating !== null && (
                <span className="mdp-rating-badge k-num" aria-label={L(`Puan: ${r.rating} / 10`, `Rating: ${r.rating} / 10`)}>
                  <Star size={12} aria-hidden="true" />
                  <span>{r.rating}/10</span>
                </span>
              )}
              {dateText && <time dateTime={r.updated_at}>{dateText}</time>}
            </div>
            {r.body && (
              <SpoilerText
                body={r.body}
                spoiler={r.spoiler}
                revealed={revealedSpoiler}
                bodyId={spoilerBodyId}
                onToggle={() => setRevealedSpoiler((v) => !v)}
              />
            )}
          </div>
        </section>
      );
    }

    return (
      <section className="mdp-card" aria-label={heading}>
        <div className="mdp-card__head">
          <h3 className="mdp-card__title">
            <Star size={16} aria-hidden="true" />
            <span>{heading}</span>
          </h3>
          <Link to="/incelemeler" className="mdp-archive-link">
            {L('Tüm incelemeler', 'All reviews')}
          </Link>
        </div>
        <ReviewForm
          rating={rating}
          onRatingChange={setRating}
          body={body}
          onBodyChange={setBody}
          spoiler={spoiler}
          onSpoilerChange={setSpoiler}
          visibility={visibility}
          onVisibilityChange={setVisibility}
          saving={saving}
          deleting={deleting}
          statusMessage={statusMessage}
          errorMessage={formError}
          onSubmit={handleSave}
          deleteSlot={d.review ? (
            <InlineDeleteConfirm
              confirming={confirmingDelete}
              deleting={deleting}
              disabled={saving}
              triggerRef={deleteBtnRef}
              onStart={() => {
                setFormError(null);
                setStatusMessage(null);
                setConfirmingDelete(true);
              }}
              onConfirm={() => void handleDelete()}
              onCancel={cancelConfirmDelete}
            />
          ) : undefined}
        />
      </section>
    );
  };

  return (
    <div className="k-page mdp-page" data-source={activeSource}>
      <nav className="mdp-nav" aria-label={L('Sayfa gezintisi', 'Page navigation')}>
        <button type="button" className="mdp-back" onClick={handleBack}>
          <ArrowLeft size={16} aria-hidden="true" />
          <span>{L('Geri', 'Back')}</span>
        </button>
        {detail && (() => {
          const cat = categoryLinkFor(detail.media_type);
          return (
            <Link to={cat.to} className="mdp-crumb">
              {cat.label}
            </Link>
          );
        })()}
      </nav>

      {loading ? (
        <div className="mdp-skel" aria-busy="true" aria-label={L('Ayrıntılar yükleniyor', 'Loading details')}>
          <div className="mdp-skel__hero">
            <Skeleton variant="poster" />
            <div className="mdp-skel__lines">
              <Skeleton variant="text" height={18} width="24%" />
              <Skeleton variant="text" height={40} width="78%" />
              <Skeleton variant="text" height={18} width="48%" />
              <Skeleton variant="block" height={110} />
            </div>
          </div>
          <div className="mdp-body">
            <Skeleton variant="block" height={240} />
            <Skeleton variant="block" height={240} />
          </div>
        </div>
      ) : error !== undefined ? (
        <ErrorState
          error={error}
          title={L('Ayrıntılar alınamadı', 'Could not load details')}
          onRetry={() => setReloadTick((t) => t + 1)}
        />
      ) : detail ? (
        <>
          <header className="mdp-hero" data-ratio={ratio}>
            {detail.image_event && (
              <img className="mdp-backdrop" src={eventImageUrl(detail.image_event)} alt="" decoding="async" />
            )}
            <div className="mdp-poster-wrap">
              <Poster
                eventId={detail.image_event}
                title={detail.title}
                source={activeSource}
                ratio={ratio}
                hover={false}
              />
            </div>

            <div className="mdp-head">
              <div className="mdp-badges">
                {(() => {
                  const { label, Icon } = typeMeta(detail.media_type);
                  return (
                    <span className="mdp-type">
                      <Icon size={12} aria-hidden="true" />
                      <span>{label}</span>
                    </span>
                  );
                })()}
                {detail.review?.rating !== null && detail.review?.rating !== undefined && (
                  <span
                    className="mdp-rating-badge k-num"
                    aria-label={L(`Puanın: ${detail.review.rating} / 10`, `Your rating: ${detail.review.rating} / 10`)}
                  >
                    <Star size={12} aria-hidden="true" />
                    <span>{detail.review.rating}/10</span>
                  </span>
                )}
              </div>

              <h2 className="mdp-title">{detail.title}</h2>
              {detail.subtitle && <p className="mdp-subtitle">{detail.subtitle}</p>}
              {detail.metadata.tagline && <p className="mdp-tagline">{detail.metadata.tagline}</p>}
              {renderChips(detail)}
              {detail.metadata.genres.length > 0 && (
                <div className="mdp-genres" aria-label={L('Türler', 'Genres')}>
                  {detail.metadata.genres.map((g) => (
                    <span key={g} className="mdp-genre">{g}</span>
                  ))}
                </div>
              )}
            </div>
          </header>

          <div className="mdp-body">
            <div className="mdp-main">
              <div className="mdp-card">
                {renderOverview(detail)}
                {detail.metadata.attribution && (
                  <p className="mdp-attribution">{detail.metadata.attribution}</p>
                )}
              </div>
              {renderReviewSection(detail)}
            </div>

            <aside className="mdp-aside">
              <section className="mdp-card" aria-label={L('Kişisel geçmiş', 'Personal history')}>
                <h3 className="mdp-card__title">
                  <History size={16} aria-hidden="true" />
                  <span>{L('Kişisel geçmiş', 'Personal history')}</span>
                </h3>
                <div className="mdp-stats">
                  <span className="mdp-stat-pill">
                    <strong>{historyCountLabel(detail.media_type, detail.history.count)}</strong>
                  </span>
                  {detail.history.total_seconds !== null && detail.history.total_seconds > 0 && (
                    <span className="mdp-stat-pill">
                      <Clock size={12} aria-hidden="true" />
                      <strong className="k-num">{formatDuration(detail.history.total_seconds)}</strong>
                    </span>
                  )}
                  {detail.history.first_at && formatReviewDate(detail.history.first_at) && (
                    <span className="mdp-stat-pill">
                      <span>{L('İlk', 'First')}:</span>
                      <strong>{formatReviewDate(detail.history.first_at)}</strong>
                    </span>
                  )}
                  {detail.history.last_at && formatReviewDate(detail.history.last_at) && (
                    <span className="mdp-stat-pill">
                      <span>{L('Son', 'Last')}:</span>
                      <strong>{formatReviewDate(detail.history.last_at)}</strong>
                    </span>
                  )}
                </div>

                {detail.history.recent.length > 0 && (
                  <ul className="mdp-history-list" aria-label={L('Son etkinlikler', 'Recent activity')}>
                    {detail.history.recent.slice(0, 15).map((item, idx) => {
                      const d = formatReviewDate(item.at);
                      return (
                        <li key={`${item.at}|${idx}`} className="mdp-history-row">
                          <span className="mdp-history-row__main">
                            {d && <time className="mdp-history-row__date" dateTime={item.at}>{d}</time>}
                            {item.label && <span className="mdp-history-row__label">{item.label}</span>}
                          </span>
                          {item.duration_s !== null && item.duration_s > 0 && (
                            <span className="mdp-history-row__dur">{formatDuration(item.duration_s)}</span>
                          )}
                        </li>
                      );
                    })}
                  </ul>
                )}
              </section>
            </aside>
          </div>
        </>
      ) : null}
    </div>
  );
}
