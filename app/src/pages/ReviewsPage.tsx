import {
  BookOpen, Check, Eye, EyeOff, Gamepad2, Globe, Lock, MessageSquareQuote,
  Pencil, Star, Trash2, TriangleAlert, Tv, X,
} from 'lucide-react';
import { useCallback, useEffect, useId, useMemo, useRef, useState, type FormEvent } from 'react';
import { createPortal } from 'react-dom';
import { Link } from 'react-router';
import { deleteReview, listReviews, upsertReview } from '../api/endpoints';
import { describeError } from '../api/errors';
import { useSession } from '../api/hooks';
import type { ReviewItem, ReviewKind, ReviewList, ReviewSort, ReviewVisibility } from '../api/types';
import { EmptyState, ErrorState, RatingPicker, Skeleton } from '../components';
import { formatDecimal, formatNumber } from '../lib/format';
import { L } from '../lib/i18n';
import {
  formatReviewDate, formatReviewWriteError, MAX_REVIEW_BODY_CHARS, MAX_REVIEW_TITLE_CHARS,
  reviewCharCount, reviewKindIcon, reviewKindLabel, reviewKindSource,
  validateReviewBody, validateReviewTitle,
} from '../lib/reviews';
import './ReviewsPage.css';

const PAGE_LIMIT = 50;

type KindFilter = 'all' | ReviewKind;
type VisibilityFilter = 'all' | ReviewVisibility;

const reviewKey = (kind: ReviewKind, itemKey: string) => `${kind}:${itemKey}`;

interface EditorState {
  kind: ReviewKind;
  itemKey: string;
  title: string;
  rating: number | null;
  body: string;
  spoiler: boolean;
  visibility: ReviewVisibility;
}

const editorFromItem = (item: ReviewItem): EditorState => ({
  kind: item.kind,
  itemKey: item.item_key,
  title: item.title,
  rating: item.rating,
  body: item.body,
  spoiler: item.spoiler,
  visibility: item.visibility,
});

interface EditModalProps {
  value: EditorState;
  saving: boolean;
  error: string | null;
  onChange: (next: EditorState) => void;
  onSubmit: (e: FormEvent) => void;
  onCancel: () => void;
}

function ReviewEditModal({ value, saving, error, onChange, onSubmit, onCancel }: EditModalProps) {
  const headingId = useId();
  const titleId = useId();
  const bodyId = useId();
  const spoilerId = useId();
  const visName = useId();
  const dialogRef = useRef<HTMLDivElement>(null);
  const titleInputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    document.body.classList.add('k-modal-open');
    titleInputRef.current?.focus();
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Tab') return;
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
    };
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('keydown', onKey);
      document.body.classList.remove('k-modal-open');
    };
  }, []);

  const KindIcon = reviewKindIcon(value.kind);
  const bodyLen = reviewCharCount(value.body);

  return createPortal(
    <div
      className="rv-modal-backdrop"
      onClick={(e) => {
        if (e.target === e.currentTarget && !saving) onCancel();
      }}
    >
      <div
        ref={dialogRef}
        className="rv-modal"
        role="dialog"
        aria-modal="true"
        aria-labelledby={headingId}
        data-source={reviewKindSource(value.kind)}
      >
        <div className="rv-editor__head">
          <div className="rv-editor__heading-group">
            <span className="rv-badge rv-badge--kind">
              <KindIcon size={12} aria-hidden="true" />
              {reviewKindLabel(value.kind)}
            </span>
            <h2 id={headingId} className="rv-editor__title">
              {L('İncelemeyi düzenle', 'Edit review')}
            </h2>
          </div>
          <button
            type="button"
            className="k-iconbtn"
            onClick={onCancel}
            disabled={saving}
            aria-label={L('Düzenleyiciyi kapat', 'Close editor')}
          >
            <X size={18} aria-hidden="true" />
          </button>
        </div>

        <form className="rv-editor__form" onSubmit={onSubmit} noValidate>
          <div className="rv-field">
            <label className="rv-field__label" htmlFor={titleId}>
              <span>{L('Başlık', 'Title')}</span>
              <span className="rv-field__count k-num">{reviewCharCount(value.title)}/{MAX_REVIEW_TITLE_CHARS}</span>
            </label>
            <input
              ref={titleInputRef}
              id={titleId}
              className="rv-input"
              type="text"
              value={value.title}
              disabled={saving}
              maxLength={MAX_REVIEW_TITLE_CHARS}
              placeholder={L('Yapımın veya kitabın adı', 'Title of the show, movie, game, or book')}
              onChange={(e) => onChange({ ...value, title: e.target.value })}
            />
          </div>

          <div className="rv-field">
            <span className="rv-field__label">{L('Puan (1–10)', 'Rating (1–10)')}</span>
            <RatingPicker
              value={value.rating}
              disabled={saving}
              onChange={(rating) => onChange({ ...value, rating })}
            />
          </div>

          <div className="rv-field">
            <label className="rv-field__label" htmlFor={bodyId}>
              <span>{L('İnceleme metni', 'Review text')}</span>
              <span className="rv-field__count k-num">{bodyLen}/{MAX_REVIEW_BODY_CHARS}</span>
            </label>
            <textarea
              id={bodyId}
              className="rv-textarea"
              value={value.body}
              disabled={saving}
              maxLength={MAX_REVIEW_BODY_CHARS}
              placeholder={L('Kısa notlarını veya düşüncelerini yaz…', 'Write your notes or thoughts…')}
              onChange={(e) => onChange({ ...value, body: e.target.value })}
            />
            <span className="rv-field__hint">
              {L('En az bir puan veya inceleme metni girilmeli.', 'Enter at least a rating or review text.')}
            </span>
          </div>

          <div className="rv-checks">
            <label className="rv-check" htmlFor={spoilerId}>
              <input
                id={spoilerId}
                type="checkbox"
                checked={value.spoiler}
                disabled={saving}
                onChange={(e) => onChange({ ...value, spoiler: e.target.checked })}
              />
              <span>{L('Bu inceleme spoiler içeriyor', 'This review contains spoilers')}</span>
            </label>

            <fieldset className="rv-vis" disabled={saving}>
              <legend>{L('Görünürlük', 'Visibility')}</legend>
              <div className="rv-vis__opts">
                <label className="rv-vis__opt" data-checked={value.visibility === 'private'}>
                  <input
                    type="radio"
                    name={visName}
                    value="private"
                    checked={value.visibility === 'private'}
                    onChange={() => onChange({ ...value, visibility: 'private' })}
                  />
                  <Lock size={14} aria-hidden="true" />
                  <span>{L('Özel (yalnız ben)', 'Private (only me)')}</span>
                </label>
                <label className="rv-vis__opt" data-checked={value.visibility === 'public'}>
                  <input
                    type="radio"
                    name={visName}
                    value="public"
                    checked={value.visibility === 'public'}
                    onChange={() => onChange({ ...value, visibility: 'public' })}
                  />
                  <Globe size={14} aria-hidden="true" />
                  <span>{L('Herkese açık', 'Public')}</span>
                </label>
              </div>
              {value.visibility === 'public' && (
                <span className="rv-field__hint">
                  {L(
                    'Herkese açık vitrinde ve izinli görünümlerde gösterilir (gizleme kuralları uygulanır).',
                    'Shown on the public showcase and allowed views (hide rules still apply).',
                  )}
                </span>
              )}
            </fieldset>
          </div>

          {error && (
            <div className="rv-form-err" role="alert">
              <TriangleAlert size={16} aria-hidden="true" />
              <span>{error}</span>
            </div>
          )}

          <div className="rv-editor__actions">
            <button type="button" className="k-btn" onClick={onCancel} disabled={saving}>
              {L('İptal', 'Cancel')}
            </button>
            <button type="submit" className="k-btn rv-save-btn" disabled={saving} aria-busy={saving}>
              {saving ? L('Kaydediliyor…', 'Saving…') : L('Kaydet', 'Save')}
            </button>
          </div>
        </form>
      </div>
    </div>,
    document.body,
  );
}

interface ReviewCardProps {
  item: ReviewItem;
  canEdit: boolean;
  revealed: boolean;
  confirmingDelete: boolean;
  deleting: boolean;
  editBtnRef: (el: HTMLButtonElement | null) => void;
  deleteBtnRef: (el: HTMLButtonElement | null) => void;
  onToggleSpoiler: () => void;
  onEdit: () => void;
  onAskDelete: () => void;
  onCancelDelete: () => void;
  onConfirmDelete: () => void;
}

function ReviewCard({
  item, canEdit, revealed, confirmingDelete, deleting,
  editBtnRef, deleteBtnRef,
  onToggleSpoiler, onEdit, onAskDelete, onCancelDelete, onConfirmDelete,
}: ReviewCardProps) {
  const bodyId = useId();
  const KindIcon = reviewKindIcon(item.kind);
  const dateText = formatReviewDate(item.updated_at);
  const confirmRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    if (confirmingDelete) confirmRef.current?.focus();
  }, [confirmingDelete]);

  return (
    <article className="rv-card" data-source={reviewKindSource(item.kind)}>
      <header className="rv-card__head">
        <div className="rv-card__intro">
          <div className="rv-card__meta">
            <span className="rv-badge rv-badge--kind">
              <KindIcon size={12} aria-hidden="true" />
              {reviewKindLabel(item.kind)}
            </span>
            {canEdit && (
              <span className={`rv-badge ${item.visibility === 'public' ? 'rv-badge--public' : 'rv-badge--private'}`}>
                {item.visibility === 'public' ? <Globe size={12} aria-hidden="true" /> : <Lock size={12} aria-hidden="true" />}
                {item.visibility === 'public' ? L('Herkese açık', 'Public') : L('Özel', 'Private')}
              </span>
            )}
            {item.spoiler && (
              <span className="rv-badge rv-badge--spoiler">
                <TriangleAlert size={12} aria-hidden="true" />
                {L('Spoiler', 'Spoiler')}
              </span>
            )}
            {dateText && <time dateTime={item.updated_at}>{dateText}</time>}
          </div>
          <h3 className="rv-card__title">{item.title}</h3>
        </div>

        {item.rating !== null && (
          <div
            className="rv-rating k-num"
            aria-label={L(`Puan: ${item.rating} / 10`, `Rating: ${item.rating} / 10`)}
          >
            <Star size={14} aria-hidden="true" />
            <span>{item.rating}</span>
            <span className="rv-rating__max">/10</span>
          </div>
        )}
      </header>

      {item.body && (
        item.spoiler ? (
          <div className="rv-spoiler">
            <button
              type="button"
              className="rv-spoiler__btn"
              aria-expanded={revealed}
              aria-controls={bodyId}
              aria-label={revealed
                ? L(`Spoilerı gizle: ${item.title}`, `Hide spoiler: ${item.title}`)
                : L(`Spoiler içerir — görmek için tıkla: ${item.title}`, `Contains spoiler — click to reveal: ${item.title}`)}
              onClick={onToggleSpoiler}
            >
              {revealed ? <EyeOff size={15} aria-hidden="true" /> : <Eye size={15} aria-hidden="true" />}
              <span>
                {revealed
                  ? L('Spoilerı gizle', 'Hide spoiler')
                  : L('Spoiler içerir — görmek için tıkla', 'Contains spoiler — click to reveal')}
              </span>
            </button>
            {revealed && (
              <p id={bodyId} className="rv-card__body">{item.body}</p>
            )}
          </div>
        ) : (
          <p className="rv-card__body">{item.body}</p>
        )
      )}

      {canEdit && (
        <footer className="rv-card__foot">
          {confirmingDelete ? (
            <div className="rv-confirm" role="group" aria-label={L(`Silme onayı: ${item.title}`, `Confirm deletion: ${item.title}`)}>
              <span>{L('Silinsin mi?', 'Delete?')}</span>
              <button
                ref={confirmRef}
                type="button"
                className="k-btn k-btn--sm rv-danger-btn"
                disabled={deleting}
                aria-busy={deleting}
                aria-label={L(`Silmeyi onayla: ${item.title}`, `Confirm delete: ${item.title}`)}
                onClick={onConfirmDelete}
              >
                {deleting ? L('Siliniyor…', 'Deleting…') : L('Evet, sil', 'Yes, delete')}
              </button>
              <button
                type="button"
                className="k-btn k-btn--sm"
                disabled={deleting}
                onClick={onCancelDelete}
              >
                {L('Vazgeç', 'Cancel')}
              </button>
            </div>
          ) : (
            <div className="rv-card__actions">
              <button
                ref={editBtnRef}
                type="button"
                className="k-btn k-btn--sm"
                aria-label={L(`Düzenle: ${item.title}`, `Edit: ${item.title}`)}
                onClick={onEdit}
              >
                <Pencil size={13} aria-hidden="true" />
                <span>{L('Düzenle', 'Edit')}</span>
              </button>
              <button
                ref={deleteBtnRef}
                type="button"
                className="k-btn k-btn--sm rv-danger-btn"
                aria-label={L(`Sil: ${item.title}`, `Delete: ${item.title}`)}
                onClick={onAskDelete}
              >
                <Trash2 size={13} aria-hidden="true" />
                <span>{L('Sil', 'Delete')}</span>
              </button>
            </div>
          )}
        </footer>
      )}
    </article>
  );
}

export function ReviewsPage() {
  const session = useSession();
  const canEdit = Boolean(session.data?.authenticated && session.data?.kind === 'owner' && session.data?.read_only !== true);

  const [kindFilter, setKindFilter] = useState<KindFilter>('all');
  const [visFilter, setVisFilter] = useState<VisibilityFilter>('all');
  const [sort, setSort] = useState<ReviewSort>('updated');

  const [items, setItems] = useState<ReviewItem[]>([]);
  const [nextCursor, setNextCursor] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadingMore, setLoadingMore] = useState(false);
  const [error, setError] = useState<unknown>(undefined);

  const [editor, setEditor] = useState<EditorState | null>(null);
  const [editorError, setEditorError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  const [revealedKeys, setRevealedKeys] = useState<ReadonlySet<string>>(() => new Set());
  const [deleteTarget, setDeleteTarget] = useState<string | null>(null);
  const [deletingKey, setDeletingKey] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [statusMessage, setStatusMessage] = useState<string | null>(null);

  const editBtnRefs = useRef<Map<string, HTMLButtonElement>>(new Map());
  const deleteBtnRefs = useRef<Map<string, HTMLButtonElement>>(new Map());
  const pendingFocusRef = useRef<{ type: 'edit' | 'delete'; key: string } | null>(null);
  const reqSeqRef = useRef(0);
  const abortRef = useRef<AbortController | null>(null);
  const appendAbortRef = useRef<AbortController | null>(null);

  const effectiveVis: VisibilityFilter = canEdit ? visFilter : 'all';

  useEffect(() => {
    if (!canEdit) {
      setVisFilter('all');
      setEditor(null);
      setDeleteTarget(null);
    }
  }, [canEdit]);

  const fetchPage = useCallback(async (cursor?: string) => {
    const append = cursor !== undefined;
    if (append) {
      appendAbortRef.current?.abort();
    } else {
      abortRef.current?.abort();
      appendAbortRef.current?.abort();
      appendAbortRef.current = null;
    }
    const ctrl = new AbortController();
    if (append) appendAbortRef.current = ctrl;
    else abortRef.current = ctrl;
    const seq = ++reqSeqRef.current;

    if (append) setLoadingMore(true);
    else {
      setLoading(true);
      setError(undefined);
    }

    try {
      const page: ReviewList = await listReviews(
        {
          kind: kindFilter === 'all' ? undefined : kindFilter,
          visibility: effectiveVis === 'all' ? undefined : effectiveVis,
          sort,
          limit: PAGE_LIMIT,
          cursor,
        },
        { signal: ctrl.signal },
      );
      if (seq !== reqSeqRef.current || ctrl.signal.aborted) return;
      setItems((prev) => {
        if (!append) return page.items;
        const seen = new Set(prev.map((it) => reviewKey(it.kind, it.item_key)));
        const merged = [...prev];
        for (const it of page.items) {
          const k = reviewKey(it.kind, it.item_key);
          if (!seen.has(k)) {
            seen.add(k);
            merged.push(it);
          }
        }
        return merged;
      });
      setNextCursor(page.next_cursor);
      setError(undefined);
    } catch (e) {
      if (ctrl.signal.aborted || seq !== reqSeqRef.current) return;
      if (append) setActionError(describeError(e));
      else setError(e);
    } finally {
      if (append && appendAbortRef.current === ctrl) appendAbortRef.current = null;
      if (seq === reqSeqRef.current) {
        setLoading(false);
        setLoadingMore(false);
      }
    }
  }, [kindFilter, effectiveVis, sort]);

  useEffect(() => {
    void fetchPage();
    return () => {
      abortRef.current?.abort();
      appendAbortRef.current?.abort();
    };
  }, [fetchPage]);

  useEffect(() => {
    const target = pendingFocusRef.current;
    if (!target) return;
    if (target.type === 'delete' && deleteTarget !== null) return;
    if (target.type === 'edit' && editor !== null) return;
    pendingFocusRef.current = null;
    if (target.type === 'edit') {
      editBtnRefs.current.get(target.key)?.focus();
    } else {
      deleteBtnRefs.current.get(target.key)?.focus();
    }
  }, [deleteTarget, editor]);

  const openEdit = (item: ReviewItem) => {
    setActionError(null);
    setStatusMessage(null);
    setEditorError(null);
    setDeleteTarget(null);
    setEditor(editorFromItem(item));
  };

  const cancelDelete = useCallback(() => {
    if (deleteTarget !== null) {
      pendingFocusRef.current = { type: 'delete', key: deleteTarget };
    }
    setDeleteTarget(null);
  }, [deleteTarget]);

  const closeEditor = useCallback(() => {
    if (editor) {
      pendingFocusRef.current = { type: 'edit', key: reviewKey(editor.kind, editor.itemKey) };
    }
    setEditor(null);
    setEditorError(null);
  }, [editor]);

  useEffect(() => {
    if (deleteTarget === null && editor === null) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return;
      if (deleteTarget !== null) {
        if (deletingKey !== null) return;
        e.preventDefault();
        cancelDelete();
        return;
      }
      if (editor !== null && !saving) {
        e.preventDefault();
        closeEditor();
      }
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [deleteTarget, deletingKey, editor, saving, cancelDelete, closeEditor]);

  const handleSubmit = async (e: FormEvent) => {
    e.preventDefault();
    if (!editor || saving) return;

    const title = validateReviewTitle(editor.title);
    if (!title) {
      setEditorError(L('Başlık 1–200 karakter arasında olmalı.', 'Title must be between 1 and 200 characters.'));
      return;
    }

    const body = validateReviewBody(editor.body);
    if (body === null) {
      setEditorError(L(
        'İnceleme metni en fazla 8000 karakter olabilir ve geçersiz kontrol karakteri içeremez.',
        'Review text must be at most 8000 characters and contain no invalid control characters.',
      ));
      return;
    }

    if (editor.rating === null && body.length === 0) {
      setEditorError(L('En az bir puan veya inceleme metni girilmeli.', 'Enter at least a rating or review text.'));
      return;
    }

    setSaving(true);
    setEditorError(null);
    setActionError(null);
    setStatusMessage(null);
    try {
      await upsertReview(editor.kind, editor.itemKey, {
        title,
        rating: editor.rating,
        body,
        spoiler: editor.spoiler,
        visibility: editor.visibility,
      });
      pendingFocusRef.current = { type: 'edit', key: reviewKey(editor.kind, editor.itemKey) };
      setEditor(null);
      setStatusMessage(L('İnceleme güncellendi.', 'Review updated.'));
      await fetchPage();
    } catch (err) {
      setEditorError(formatReviewWriteError(err));
    } finally {
      setSaving(false);
    }
  };

  const handleConfirmDelete = async (item: ReviewItem) => {
    if (deletingKey !== null) return;
    const key = reviewKey(item.kind, item.item_key);
    setDeletingKey(key);
    setActionError(null);
    setStatusMessage(null);
    try {
      await deleteReview(item.kind, item.item_key);
      setDeleteTarget(null);
      if (editor && reviewKey(editor.kind, editor.itemKey) === key) setEditor(null);
      setRevealedKeys((prev) => {
        if (!prev.has(key)) return prev;
        const next = new Set(prev);
        next.delete(key);
        return next;
      });
      setStatusMessage(L(`"${item.title}" silindi.`, `Deleted "${item.title}".`));
      await fetchPage();
    } catch (err) {
      setActionError(formatReviewWriteError(err));
    } finally {
      setDeletingKey(null);
    }
  };

  const toggleSpoiler = (key: string) => {
    setRevealedKeys((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  };

  const summary = useMemo(() => {
    const rated = items.filter((it) => it.rating !== null);
    const avg = rated.length > 0 ? rated.reduce((acc, it) => acc + (it.rating ?? 0), 0) / rated.length : null;
    const publicCount = items.filter((it) => it.visibility === 'public').length;
    const privateCount = items.length - publicCount;
    return { total: items.length, avg, publicCount, privateCount };
  }, [items]);

  const hasFilters = kindFilter !== 'all' || effectiveVis !== 'all';

  return (
    <div className="k-page rv-page">
      <div className="rv-head">
        <div className="rv-head__text">
          <h2 className="rv-head__title">{L('İncelemeler', 'Reviews')}</h2>
          <p className="rv-head__sub">
            {canEdit
              ? L(
                'İzleme, Oyunlar ve Kitaplar sayfalarından verdiğin tüm puan ve incelemelerin arşivi. Yeni inceleme eklemek için ilgili yapıma veya kitaba tıkla.',
                'Archive of all ratings and reviews you wrote from Watching, Games, and Books. Click any title there to add a new review.',
              )
              : L(
                'Bu görünümde izin verilen herkese açık dizi, film, oyun ve kitap incelemelerinin arşivi.',
                'Archive of public show, movie, game, and book reviews allowed in this view.',
              )}
          </p>
        </div>
        {!loading && error === undefined && items.length > 0 && (
          <div className="rv-summary" aria-label={L('Arşiv özeti', 'Archive summary')}>
            <span className="rv-summary__pill">
              <strong className="k-num">{formatNumber(summary.total)}{nextCursor ? '+' : ''}</strong>
              <span>{L('kayıt', 'items')}</span>
            </span>
            {summary.avg !== null && (
              <span className="rv-summary__pill">
                <Star size={12} aria-hidden="true" />
                <strong className="k-num">{formatDecimal(summary.avg)}</strong>
                <span>{L('ort.', 'avg')}</span>
              </span>
            )}
            {canEdit && (
              <>
                <span className="rv-summary__pill">
                  <Lock size={12} aria-hidden="true" />
                  <strong className="k-num">{formatNumber(summary.privateCount)}</strong>
                  <span>{L('özel', 'private')}</span>
                </span>
                <span className="rv-summary__pill">
                  <Globe size={12} aria-hidden="true" />
                  <strong className="k-num">{formatNumber(summary.publicCount)}</strong>
                  <span>{L('açık', 'public')}</span>
                </span>
              </>
            )}
          </div>
        )}
      </div>

      {statusMessage && (
        <div className="rv-status" role="status">
          <Check size={16} aria-hidden="true" />
          <span>{statusMessage}</span>
        </div>
      )}

      {actionError && (
        <div className="rv-form-err" role="alert">
          <TriangleAlert size={16} aria-hidden="true" />
          <span>{actionError}</span>
        </div>
      )}

      {canEdit && editor && (
        <ReviewEditModal
          key={`edit:${editor.kind}:${editor.itemKey}`}
          value={editor}
          saving={saving}
          error={editorError}
          onChange={setEditor}
          onSubmit={handleSubmit}
          onCancel={closeEditor}
        />
      )}

      <div className="rv-toolbar">
        <div className="rv-filters">
          <div className="rv-tabs" role="group" aria-label={L('Tür filtresi', 'Kind filter')}>
            {([
              ['all', L('Tümü', 'All')],
              ['show', L('Dizi', 'Shows')],
              ['movie', L('Film', 'Movies')],
              ['game', L('Oyun', 'Games')],
              ['book', L('Kitaplar', 'Books')],
            ] as const).map(([value, label]) => (
              <button
                key={value}
                type="button"
                className="rv-tab"
                aria-pressed={kindFilter === value}
                onClick={() => setKindFilter(value)}
              >
                {label}
              </button>
            ))}
          </div>

          {canEdit && (
            <div className="rv-tabs" role="group" aria-label={L('Görünürlük filtresi', 'Visibility filter')}>
              {([
                ['all', L('Tümü', 'All')],
                ['private', L('Özel', 'Private')],
                ['public', L('Herkese açık', 'Public')],
              ] as const).map(([value, label]) => (
                <button
                  key={value}
                  type="button"
                  className="rv-tab"
                  aria-pressed={visFilter === value}
                  onClick={() => setVisFilter(value)}
                >
                  {label}
                </button>
              ))}
            </div>
          )}
        </div>

        <label className="rv-sort">
          <span>{L('Sıralama', 'Sort')}</span>
          <select
            value={sort}
            aria-label={L('İnceleme sıralaması', 'Sort reviews')}
            onChange={(e) => setSort(e.target.value === 'rating' ? 'rating' : 'updated')}
          >
            <option value="updated">{L('En yeni', 'Newest')}</option>
            <option value="rating">{L('En yüksek puan', 'Highest rated')}</option>
          </select>
        </label>
      </div>

      {loading ? (
        <div className="rv-skel-list" aria-busy="true" aria-label={L('Yükleniyor', 'Loading')}>
          {[0, 1, 2].map((i) => <Skeleton key={i} variant="block" height={150} />)}
        </div>
      ) : error !== undefined ? (
        <ErrorState error={error} onRetry={() => void fetchPage()} />
      ) : items.length === 0 ? (
        <EmptyState
          icon={MessageSquareQuote}
          title={hasFilters
            ? L('Bu filtreye uyan inceleme yok', 'No reviews match this filter')
            : L('Henüz inceleme yok', 'No reviews yet')}
          description={hasFilters
            ? L('Farklı bir tür veya görünürlük seçmeyi dene.', 'Try selecting a different kind or visibility.')
            : canEdit
              ? L(
                'Puan vermek ve not eklemek için İzleme, Oyunlar veya Kitaplar sayfasında herhangi bir dizi, film, oyun ya da kitaba tıkla.',
                'Click any show, movie, game, or book on the Watching, Games, or Books page to rate and review it.',
              )
              : L('Herkese açık olarak paylaşılan incelemeler burada görünür.', 'Reviews shared publicly will appear here.')}
          action={!hasFilters && canEdit ? (
            <div className="rv-empty-links">
              <Link className="k-btn" to="/izleme">
                <Tv size={15} aria-hidden="true" />
                <span>{L('İzleme', 'Watching')}</span>
              </Link>
              <Link className="k-btn" to="/oyunlar">
                <Gamepad2 size={15} aria-hidden="true" />
                <span>{L('Oyunlar', 'Games')}</span>
              </Link>
              <Link className="k-btn" to="/kitaplar">
                <BookOpen size={15} aria-hidden="true" />
                <span>{L('Kitaplar', 'Books')}</span>
              </Link>
            </div>
          ) : undefined}
        />
      ) : (
        <>
          <div className="rv-list" aria-label={L('İnceleme listesi', 'Review list')}>
            {items.map((item) => {
              const key = reviewKey(item.kind, item.item_key);
              return (
                <ReviewCard
                  key={key}
                  item={item}
                  canEdit={canEdit}
                  revealed={revealedKeys.has(key)}
                  confirmingDelete={deleteTarget === key}
                  deleting={deletingKey === key}
                  editBtnRef={(el) => {
                    if (el) editBtnRefs.current.set(key, el);
                    else editBtnRefs.current.delete(key);
                  }}
                  deleteBtnRef={(el) => {
                    if (el) deleteBtnRefs.current.set(key, el);
                    else deleteBtnRefs.current.delete(key);
                  }}
                  onToggleSpoiler={() => toggleSpoiler(key)}
                  onEdit={() => openEdit(item)}
                  onAskDelete={() => {
                    setActionError(null);
                    setDeleteTarget(key);
                  }}
                  onCancelDelete={cancelDelete}
                  onConfirmDelete={() => void handleConfirmDelete(item)}
                />
              );
            })}
          </div>
          {nextCursor && (
            <div className="rv-more">
              <button
                type="button"
                className="k-btn"
                disabled={loadingMore}
                aria-busy={loadingMore}
                onClick={() => void fetchPage(nextCursor)}
              >
                {loadingMore ? L('Yükleniyor…', 'Loading…') : L('Daha fazla yükle', 'Load more')}
              </button>
            </div>
          )}
        </>
      )}
    </div>
  );
}
