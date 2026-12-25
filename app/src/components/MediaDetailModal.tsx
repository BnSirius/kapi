import {
  BookOpen, Calendar, Check, Clapperboard, Clock, Eye, EyeOff, Gamepad2, Globe,
  History, Lock, Star, Trash2, TriangleAlert, Tv, User, X,
} from 'lucide-react';
import { useCallback, useEffect, useId, useRef, useState, type FormEvent } from 'react';
import { createPortal } from 'react-dom';
import { deleteReview, getMediaEventDetail, upsertReview } from '../api/endpoints';
import { useSession } from '../api/hooks';
import type { MediaDetailType, MediaEventDetail, ReviewVisibility } from '../api/types';
import { formatDuration, formatNumber } from '../lib/format';
import { L, plural } from '../lib/i18n';
import {
  formatReviewDate, formatReviewWriteError, MAX_REVIEW_BODY_CHARS, reviewCharCount, validateReviewBody,
} from '../lib/reviews';
import type { SourceKey } from '../lib/sources';
import { ErrorState } from './ErrorState';
import { Poster } from './Poster';
import { RatingPicker } from './RatingPicker';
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
    case 'movie': return L(`${formatNumber(count)} izleme`, `${formatNumber(count)} ${plural(count, 'watch', 'watches')}`);
    case 'episode': return L(`${formatNumber(count)} izleme`, `${formatNumber(count)} ${plural(count, 'watch', 'watches')}`);
    case 'game': return L(`${formatNumber(count)} oturum`, `${formatNumber(count)} ${plural(count, 'session', 'sessions')}`);
    case 'book': return L(`${formatNumber(count)} bitirme`, `${formatNumber(count)} ${plural(count, 'finish', 'finishes')}`);
  }
}

export function MediaDetailModal({ target, onClose, onReviewChanged, returnFocusTo }: MediaDetailModalProps) {
  const session = useSession();
  const canWrite = Boolean(session.data?.authenticated && session.data?.kind === 'owner' && session.data?.read_only !== true);

  const [detail, setDetail] = useState<MediaEventDetail | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<unknown>(undefined);
  const [reloadTick, setReloadTick] = useState(0);

  // Review editor state
  const [rating, setRating] = useState<number | null>(null);
  const [body, setBody] = useState('');
  const [spoiler, setSpoiler] = useState(false);
  const [visibility, setVisibility] = useState<ReviewVisibility>('private');
  const [saving, setSaving] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [confirmingDelete, setConfirmingDelete] = useState(false);
  const [formError, setFormError] = useState<string | null>(null);
  const [statusMessage, setStatusMessage] = useState<string | null>(null);
  const [revealedSpoiler, setRevealedSpoiler] = useState(false);

  const titleId = useId();
  const bodyId = useId();
  const spoilerId = useId();
  const visName = useId();
  const spoilerBodyId = useId();

  const dialogRef = useRef<HTMLDivElement>(null);
  const closeBtnRef = useRef<HTMLButtonElement>(null);
  const deleteBtnRef = useRef<HTMLButtonElement>(null);
  const confirmDeleteRef = useRef<HTMLButtonElement>(null);
  const prevFocusRef = useRef<HTMLElement | null>(null);
  const writeAbortRef = useRef<AbortController | null>(null);
  const writeGenRef = useRef(0);
  const isOpen = target !== null;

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

  // Body scroll lock & focus management
  useEffect(() => {
    if (!isOpen) return;
    prevFocusRef.current = returnFocusTo ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null);
    document.body.classList.add('k-modal-open');
    closeBtnRef.current?.focus();

    return () => {
      document.body.classList.remove('k-modal-open');
      const back = prevFocusRef.current;
      prevFocusRef.current = null;
      if (back && back.isConnected) back.focus();
    };
  }, [isOpen, returnFocusTo]);

  const cancelConfirmDelete = useCallback(() => {
    setConfirmingDelete(false);
    requestAnimationFrame(() => {
      if (deleteBtnRef.current?.isConnected) deleteBtnRef.current.focus();
    });
  }, []);

  // Escape & Tab focus trap handler
  useEffect(() => {
    if (!isOpen) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Tab') {
        const container = dialogRef.current;
        if (!container) return;
        const focusable = Array.from(
          container.querySelectorAll<HTMLElement>(
            'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])',
          ),
        );
        if (focusable.length === 0) return;
        const first = focusable[0];
        const last = focusable[focusable.length - 1];
        if (e.shiftKey) {
          if (document.activeElement === first || !container.contains(document.activeElement)) {
            e.preventDefault();
            last.focus();
          }
        } else if (document.activeElement === last || !container.contains(document.activeElement)) {
          e.preventDefault();
          first.focus();
        }
        return;
      }
      if (e.key !== 'Escape') return;
      if (confirmingDelete) {
        if (deleting) return;
        e.preventDefault();
        cancelConfirmDelete();
        return;
      }
      if (!saving && !deleting) {
        e.preventDefault();
        onClose();
      }
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [isOpen, confirmingDelete, saving, deleting, onClose, cancelConfirmDelete]);

  // Abort any in-flight write when target changes or modal unmounts
  useEffect(() => {
    writeGenRef.current += 1;
    writeAbortRef.current?.abort();
    writeAbortRef.current = null;
    setSaving(false);
    setDeleting(false);
    return () => {
      writeGenRef.current += 1;
      writeAbortRef.current?.abort();
      writeAbortRef.current = null;
    };
  }, [target]);

  useEffect(() => {
    if (confirmingDelete) confirmDeleteRef.current?.focus();
  }, [confirmingDelete]);

  // Fetch media detail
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

    const gen = ++writeGenRef.current;
    writeAbortRef.current?.abort();
    const ctrl = new AbortController();
    writeAbortRef.current = ctrl;
    setSaving(true);
    setFormError(null);
    setStatusMessage(null);
    try {
      const saved = await upsertReview(reviewTarget.kind, reviewTarget.item_key, {
        title: reviewTarget.title,
        rating,
        body: normalizedBody,
        spoiler,
        visibility,
      }, { signal: ctrl.signal });
      if (ctrl.signal.aborted || writeGenRef.current !== gen) return;
      const updated: MediaEventDetail = { ...detail, review: saved };
      setDetail(updated);
      setBody(saved.body);
      setRating(saved.rating);
      setSpoiler(saved.spoiler);
      setVisibility(saved.visibility);
      setStatusMessage(L('İnceleme kaydedildi.', 'Review saved.'));
      onReviewChanged?.(updated);
    } catch (err) {
      if (ctrl.signal.aborted || writeGenRef.current !== gen) return;
      setFormError(formatReviewWriteError(err));
    } finally {
      if (writeGenRef.current === gen) {
        writeAbortRef.current = null;
        setSaving(false);
      }
    }
  };

  const handleDelete = async () => {
    if (!detail || !reviewTarget || deleting || saving) return;
    const gen = ++writeGenRef.current;
    writeAbortRef.current?.abort();
    const ctrl = new AbortController();
    writeAbortRef.current = ctrl;
    setDeleting(true);
    setFormError(null);
    setStatusMessage(null);
    try {
      await deleteReview(reviewTarget.kind, reviewTarget.item_key, { signal: ctrl.signal });
      if (ctrl.signal.aborted || writeGenRef.current !== gen) return;
      const updated: MediaEventDetail = { ...detail, review: null };
      setDetail(updated);
      syncReviewForm(updated);
      setStatusMessage(L('İnceleme silindi.', 'Review deleted.'));
      onReviewChanged?.(updated);
    } catch (err) {
      if (ctrl.signal.aborted || writeGenRef.current !== gen) return;
      setFormError(formatReviewWriteError(err));
    } finally {
      if (writeGenRef.current === gen) {
        writeAbortRef.current = null;
        setDeleting(false);
      }
    }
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
    if (m.developer) {
      chips.push({ key: 'dev', node: <span>{m.developer}</span> });
    }
    if (m.author) {
      chips.push({ key: 'author', node: <><User size={12} aria-hidden="true" /> <span>{m.author}</span></> });
    }
    if (m.platform) {
      chips.push({ key: 'platform', node: <span>{m.platform}</span> });
    }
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
    if (!d.review_target) return null;
    if (!canWrite && !d.review) return null;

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
              r.spoiler ? (
                <div>
                  <button
                    type="button"
                    className="mdm-spoiler-btn"
                    aria-expanded={revealedSpoiler}
                    aria-controls={spoilerBodyId}
                    onClick={() => setRevealedSpoiler((v) => !v)}
                  >
                    {revealedSpoiler ? <EyeOff size={14} aria-hidden="true" /> : <Eye size={14} aria-hidden="true" />}
                    <span>
                      {revealedSpoiler
                        ? L('Spoilerı gizle', 'Hide spoiler')
                        : L('Spoiler içerir — görmek için tıkla', 'Contains spoiler — click to reveal')}
                    </span>
                  </button>
                  {revealedSpoiler && <p id={spoilerBodyId} className="mdm-review-body">{r.body}</p>}
                </div>
              ) : (
                <p className="mdm-review-body">{r.body}</p>
              )
            )}
          </div>
        </section>
      );
    }

    const bodyLen = reviewCharCount(body);
    return (
      <section className="mdm-section" aria-label={heading}>
        <h3 className="mdm-section__title">
          <Star size={16} aria-hidden="true" />
          <span>{heading}</span>
        </h3>

        <form className="mdm-review-form" onSubmit={handleSave} noValidate>
          <div className="mdm-field">
            <span className="mdm-field__label">{L('Puan (1–10)', 'Rating (1–10)')}</span>
            <RatingPicker value={rating} disabled={saving || deleting} onChange={setRating} />
          </div>

          <div className="mdm-field">
            <label className="mdm-field__label" htmlFor={bodyId}>
              <span>{L('İnceleme notu', 'Review note')}</span>
              <span className="mdm-field__count k-num">{bodyLen}/{MAX_REVIEW_BODY_CHARS}</span>
            </label>
            <textarea
              id={bodyId}
              className="mdm-textarea"
              value={body}
              disabled={saving || deleting}
              maxLength={MAX_REVIEW_BODY_CHARS}
              placeholder={L('Kısa notlarını veya düşüncelerini yaz…', 'Write your notes or thoughts…')}
              onChange={(e) => setBody(e.target.value)}
            />
          </div>

          <div className="mdm-options">
            <label className="mdm-check" htmlFor={spoilerId}>
              <input
                id={spoilerId}
                type="checkbox"
                checked={spoiler}
                disabled={saving || deleting}
                onChange={(e) => setSpoiler(e.target.checked)}
              />
              <span>{L('Bu inceleme spoiler içeriyor', 'This review contains spoilers')}</span>
            </label>

            <fieldset className="mdm-vis" disabled={saving || deleting}>
              <legend>{L('Görünürlük', 'Visibility')}</legend>
              <div className="mdm-vis__opts">
                <label className="mdm-vis__opt" data-checked={visibility === 'private'}>
                  <input
                    type="radio"
                    name={visName}
                    value="private"
                    checked={visibility === 'private'}
                    onChange={() => setVisibility('private')}
                  />
                  <Lock size={13} aria-hidden="true" />
                  <span>{L('Özel', 'Private')}</span>
                </label>
                <label className="mdm-vis__opt" data-checked={visibility === 'public'}>
                  <input
                    type="radio"
                    name={visName}
                    value="public"
                    checked={visibility === 'public'}
                    onChange={() => setVisibility('public')}
                  />
                  <Globe size={13} aria-hidden="true" />
                  <span>{L('Herkese açık', 'Public')}</span>
                </label>
              </div>
            </fieldset>
          </div>

          {statusMessage && (
            <div className="mdm-feedback mdm-feedback--ok" role="status">
              <Check size={15} aria-hidden="true" />
              <span>{statusMessage}</span>
            </div>
          )}

          {formError && (
            <div className="mdm-feedback mdm-feedback--err" role="alert">
              <TriangleAlert size={15} aria-hidden="true" />
              <span>{formError}</span>
            </div>
          )}

          <div className="mdm-form-actions">
            {d.review && (
              confirmingDelete ? (
                <div className="mdm-confirm" role="group" aria-label={L('İnceleme silme onayı', 'Confirm review deletion')}>
                  <span>{L('Silinsin mi?', 'Delete?')}</span>
                  <button
                    ref={confirmDeleteRef}
                    type="button"
                    className="k-btn k-btn--sm mdm-danger-btn"
                    disabled={deleting}
                    aria-busy={deleting}
                    onClick={() => void handleDelete()}
                  >
                    {deleting ? L('Siliniyor…', 'Deleting…') : L('Evet, sil', 'Yes, delete')}
                  </button>
                  <button
                    type="button"
                    className="k-btn k-btn--sm"
                    disabled={deleting}
                    onClick={cancelConfirmDelete}
                  >
                    {L('Vazgeç', 'Cancel')}
                  </button>
                </div>
              ) : (
                <button
                  ref={deleteBtnRef}
                  type="button"
                  className="k-btn k-btn--sm mdm-danger-btn"
                  disabled={saving || deleting}
                  onClick={() => {
                    setFormError(null);
                    setStatusMessage(null);
                    setConfirmingDelete(true);
                  }}
                >
                  <Trash2 size={14} aria-hidden="true" />
                  <span>{L('Sil', 'Delete')}</span>
                </button>
              )
            )}

            <div className="mdm-form-actions__right">
              <button
                type="submit"
                className="k-btn mdm-save-btn"
                disabled={saving || deleting}
                aria-busy={saving}
              >
                {saving ? L('Kaydediliyor…', 'Saving…') : L('Kaydet', 'Save')}
              </button>
            </div>
          </div>
        </form>
      </section>
    );
  };

  const modal = (
    <div
      className="mdm-backdrop"
      onClick={(e) => {
        if (e.target === e.currentTarget && !saving && !deleting) onClose();
      }}
    >
      <div
        ref={dialogRef}
        className="mdm-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        data-source={activeSource}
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
      </div>
    </div>
  );

  return createPortal(modal, document.body);
}
