import {
  BookOpen, Calendar, Clapperboard, Clock, Gamepad2, History, Star, Tv, User, X,
} from 'lucide-react';
import { useCallback, useEffect, useId, useRef, useState, type FormEvent } from 'react';
import { getMediaEventDetail } from '../api/endpoints';
import { useCanWriteSession, useReviewMutations } from '../api/hooks';
import type { MediaDetailType, MediaEventDetail, ReviewVisibility } from '../api/types';
import { formatDuration, formatNumber } from '../lib/format';
import { L, plural } from '../lib/i18n';
import { formatReviewDate, formatReviewWriteError, validateReviewBody } from '../lib/reviews';
import type { SourceKey } from '../lib/sources';
import { ErrorState } from './ErrorState';
import { Modal } from './Modal';
import { Poster } from './Poster';
import { InlineDeleteConfirm, ReviewForm, SpoilerText } from './ReviewForm';
import { Skeleton } from './Skeleton';
import './MediaDetailModal.css';

export interface MediaDetailTarget {
  eventId: string;
  scope?: 'event' | 'show';
  fallbackTitle?: string;
  source?: SourceKey;
}

export interface MediaDetailModalProps {
  target: MediaDetailTarget | null;
  onClose: () => void;
  onReviewChanged?: (detail: MediaEventDetail) => void;
  returnFocusTo?: HTMLElement | null;
}

function sourceOfType(type: MediaDetailType): SourceKey {
  if (type === 'game') return 'games';
  if (type === 'book') return 'books';
  return 'watch';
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

export function MediaDetailModal({ target, onClose, onReviewChanged, returnFocusTo }: MediaDetailModalProps) {
  const canWrite = useCanWriteSession();
  const { saving, deleting, save, remove } = useReviewMutations(target);

  const [detail, setDetail] = useState<MediaEventDetail | null>(null);
  const [loading, setLoading] = useState(false);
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

  const titleId = useId();
  const spoilerBodyId = useId();
  const closeBtnRef = useRef<HTMLButtonElement>(null);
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
    if (!target) {
      setDetail(null);
      setError(undefined);
      setLoading(false);
      setStatusMessage(null);
      setFormError(null);
      return;
    }
    const ctrl = new AbortController();
    setLoading(true);
    setError(undefined);
    setStatusMessage(null);
    setFormError(null);
    setConfirmingDelete(false);
    setRevealedSpoiler(false);

    getMediaEventDetail(target.eventId, { scope: target.scope, signal: ctrl.signal })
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
  }, [target, reloadTick, syncReviewForm]);

  const handleBeforeEscape = useCallback(() => {
    if (!confirmingDelete) return false;
    if (!deleting) cancelConfirmDelete();
    return true;
  }, [confirmingDelete, deleting, cancelConfirmDelete]);

  if (!target) return null;

  const activeSource: SourceKey = detail ? sourceOfType(detail.media_type) : (target.source ?? 'watch');
  const ratio = detail?.media_type === 'game' ? '16:9' : '2:3';
  const reviewTarget = detail?.review_target ?? null;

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
    onReviewChanged?.(updated);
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
    onReviewChanged?.(updated);
  };

  const renderOverview = (d: MediaEventDetail) => {
    const { overview, show_overview: showOverview } = d.metadata;
    if (d.media_type === 'episode') {
      if (overview) {
        const hasSeparateShowOverview = Boolean(showOverview && showOverview.trim() !== overview.trim());
        return (
          <div className="mdm-overview-block">
            <p className="mdm-overview">{overview}</p>
            {hasSeparateShowOverview && (
              <details className="mdm-show-overview">
                <summary>{L('Dizi özeti', 'Show overview')}</summary>
                <p>{showOverview}</p>
              </details>
            )}
          </div>
        );
      }
      if (showOverview) {
        return (
          <div className="mdm-overview-block">
            <span className="mdm-overview-label">{L('Dizi özeti', 'Show overview')}</span>
            <p className="mdm-overview">{showOverview}</p>
          </div>
        );
      }
    } else if (overview) {
      return <p className="mdm-overview">{overview}</p>;
    }
    return (
      <p className="mdm-overview--empty">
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
      <div className="mdm-chips">
        {chips.map((c) => <span key={c.key} className="mdm-chip">{c.node}</span>)}
      </div>
    );
  };

  const renderReviewSection = (d: MediaEventDetail) => {
    if (!d.review_target || (!canWrite && !d.review)) return null;
    const rt = d.review_target;
    const heading = d.media_type === 'episode'
      ? L(`Diziye puan ver: ${rt.title}`, `Rate show: ${rt.title}`)
      : L('Puan ve inceleme', 'Rating & review');

    if (!canWrite && d.review) {
      const r = d.review;
      const dateText = formatReviewDate(r.updated_at);
      return (
        <section className="mdm-section" aria-label={heading}>
          <h3 className="mdm-section__title">
            <Star size={16} aria-hidden="true" />
            <span>{heading}</span>
          </h3>
          <div className="mdm-readonly-review">
            <div className="mdm-readonly-review__head">
              {r.rating !== null && (
                <span className="mdm-rating-badge k-num" aria-label={L(`Puan: ${r.rating} / 10`, `Rating: ${r.rating} / 10`)}>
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
      <section className="mdm-section" aria-label={heading}>
        <h3 className="mdm-section__title">
          <Star size={16} aria-hidden="true" />
          <span>{heading}</span>
        </h3>
        <ReviewForm
          compact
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
    <Modal
      open
      onClose={onClose}
      busy={saving || deleting}
      ariaLabelledBy={titleId}
      className="mdm-dialog"
      backdropClassName="mdm-backdrop"
      dataSource={activeSource}
      initialFocusRef={closeBtnRef}
      returnFocusTo={returnFocusTo}
      onBeforeEscape={handleBeforeEscape}
    >
      <button
        ref={closeBtnRef}
        type="button"
        className="k-iconbtn mdm-close"
        onClick={onClose}
        disabled={saving || deleting}
        aria-label={L('Kapat', 'Close')}
      >
        <X size={18} aria-hidden="true" />
      </button>

      <div className="mdm-scroll">
        {loading ? (
          <div className="mdm-skel" aria-busy="true" aria-label={L('Ayrıntılar yükleniyor', 'Loading details')}>
            <h2 id={titleId} className="k-vh">{target.fallbackTitle ?? L('Medya ayrıntısı', 'Media detail')}</h2>
            <div className="mdm-skel__hero">
              <Skeleton variant="poster" />
              <div className="mdm-skel__lines">
                <Skeleton variant="text" height={18} width="30%" />
                <Skeleton variant="text" height={34} width="85%" />
                <Skeleton variant="text" height={16} width="55%" />
                <Skeleton variant="block" height={96} />
              </div>
            </div>
            <Skeleton variant="block" height={88} />
          </div>
        ) : error !== undefined ? (
          <div>
            <h2 id={titleId} className="k-vh">{target.fallbackTitle ?? L('Medya ayrıntısı', 'Media detail')}</h2>
            <ErrorState
              error={error}
              title={L('Ayrıntılar alınamadı', 'Could not load details')}
              onRetry={() => setReloadTick((t) => t + 1)}
            />
          </div>
        ) : detail ? (
          <>
            <div className="mdm-hero" data-ratio={ratio}>
              <div className="mdm-poster-wrap">
                <Poster
                  eventId={detail.image_event}
                  title={detail.title}
                  source={activeSource}
                  ratio={ratio}
                  hover={false}
                />
              </div>

              <div className="mdm-head">
                {(() => {
                  const { label, Icon } = typeMeta(detail.media_type);
                  return (
                    <span className="mdm-type">
                      <Icon size={12} aria-hidden="true" />
                      <span>{label}</span>
                    </span>
                  );
                })()}

                <h2 id={titleId} className="mdm-title">{detail.title}</h2>
                {detail.subtitle && <p className="mdm-subtitle">{detail.subtitle}</p>}
                {detail.metadata.tagline && <p className="mdm-tagline">{detail.metadata.tagline}</p>}
                {renderChips(detail)}
                {detail.metadata.genres.length > 0 && (
                  <div className="mdm-genres" aria-label={L('Türler', 'Genres')}>
                    {detail.metadata.genres.map((g) => (
                      <span key={g} className="mdm-genre">{g}</span>
                    ))}
                  </div>
                )}
                {renderOverview(detail)}
                {detail.metadata.attribution && (
                  <p className="mdm-attribution">{detail.metadata.attribution}</p>
                )}
              </div>
            </div>

            <section className="mdm-section" aria-label={L('Kişisel geçmiş', 'Personal history')}>
              <h3 className="mdm-section__title">
                <History size={16} aria-hidden="true" />
                <span>{L('Kişisel geçmiş', 'Personal history')}</span>
              </h3>
              <div className="mdm-stats">
                <span className="mdm-stat-pill">
                  <strong>{historyCountLabel(detail.media_type, detail.history.count)}</strong>
                </span>
                {detail.history.total_seconds !== null && detail.history.total_seconds > 0 && (
                  <span className="mdm-stat-pill">
                    <Clock size={12} aria-hidden="true" />
                    <strong className="k-num">{formatDuration(detail.history.total_seconds)}</strong>
                  </span>
                )}
                {detail.history.first_at && formatReviewDate(detail.history.first_at) && (
                  <span className="mdm-stat-pill">
                    <span>{L('İlk', 'First')}:</span>
                    <strong>{formatReviewDate(detail.history.first_at)}</strong>
                  </span>
                )}
                {detail.history.last_at && formatReviewDate(detail.history.last_at) && (
                  <span className="mdm-stat-pill">
                    <span>{L('Son', 'Last')}:</span>
                    <strong>{formatReviewDate(detail.history.last_at)}</strong>
                  </span>
                )}
              </div>

              {detail.history.recent.length > 0 && (
                <ul className="mdm-history-list" aria-label={L('Son etkinlikler', 'Recent activity')}>
                  {detail.history.recent.slice(0, 10).map((item, idx) => {
                    const d = formatReviewDate(item.at);
                    return (
                      <li key={`${item.at}|${idx}`} className="mdm-history-row">
                        <span className="mdm-history-row__main">
                          {d && <time className="mdm-history-row__date" dateTime={item.at}>{d}</time>}
                          {item.label && <span className="mdm-history-row__label">{item.label}</span>}
                        </span>
                        {item.duration_s !== null && item.duration_s > 0 && (
                          <span className="mdm-history-row__dur">{formatDuration(item.duration_s)}</span>
                        )}
                      </li>
                    );
                  })}
                </ul>
              )}
            </section>

            {renderReviewSection(detail)}
          </>
        ) : null}
      </div>
    </Modal>
  );
}
