import { BookOpen, Check, Gamepad2, Globe, Lock, MessageSquareQuote, Star, TriangleAlert, Tv } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState, type FormEvent } from 'react';
import { Link } from 'react-router';
import { listReviews } from '../api/endpoints';
import { describeError } from '../api/errors';
import { useCanWriteSession, useReviewMutations } from '../api/hooks';
import type { ReviewItem, ReviewKind, ReviewList, ReviewSort, ReviewVisibility } from '../api/types';
import { EmptyState, ErrorState, Skeleton } from '../components';
import { formatDecimal, formatNumber } from '../lib/format';
import { L } from '../lib/i18n';
import { reviewKindSource, formatReviewWriteError, validateReviewBody, validateReviewTitle } from '../lib/reviews';
import { editorFromItem, ReviewCard, ReviewEditModal, type EditorState } from './ReviewsKit';
import './ReviewsPage.css';

const PAGE_LIMIT = 50;

type KindFilter = 'all' | ReviewKind;
type VisibilityFilter = 'all' | ReviewVisibility;

const reviewKey = (kind: ReviewKind, itemKey: string) => `${kind}:${itemKey}`;

export function ReviewsPage() {
  const canEdit = useCanWriteSession();
  const { saving, save, remove } = useReviewMutations();

  const [kindFilter, setKindFilter] = useState<KindFilter>('all');
  const [visFilter, setVisFilter] = useState<VisibilityFilter>('all');
  const [sort, setSort] = useState<ReviewSort>('updated');

  const [items, setItems] = useState<ReviewItem[]>([]);
  const [nextCursor, setNextCursor] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadingMore, setLoadingMore] = useState(false);
  const [error, setError] = useState<unknown>(undefined);

  const [editor, setEditor] = useState<{ state: EditorState; returnFocusTo: HTMLElement | null } | null>(null);
  const [editorError, setEditorError] = useState<string | null>(null);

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
    if (target.type === 'edit') editBtnRefs.current.get(target.key)?.focus();
    else deleteBtnRefs.current.get(target.key)?.focus();
  }, [deleteTarget, editor]);

  const openEdit = (item: ReviewItem) => {
    setActionError(null);
    setStatusMessage(null);
    setEditorError(null);
    setDeleteTarget(null);
    const key = reviewKey(item.kind, item.item_key);
    setEditor({ state: editorFromItem(item), returnFocusTo: editBtnRefs.current.get(key) ?? null });
  };

  const cancelDelete = useCallback(() => {
    if (deleteTarget !== null) pendingFocusRef.current = { type: 'delete', key: deleteTarget };
    setDeleteTarget(null);
  }, [deleteTarget]);

  const closeEditor = useCallback(() => {
    setEditor(null);
    setEditorError(null);
  }, []);

  useEffect(() => {
    if (deleteTarget === null || editor !== null) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || deletingKey !== null) return;
      e.preventDefault();
      cancelDelete();
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [deleteTarget, deletingKey, editor, cancelDelete]);

  const handleSubmit = async (e: FormEvent) => {
    e.preventDefault();
    if (!editor || saving) return;
    const ed = editor.state;

    const title = validateReviewTitle(ed.title);
    if (!title) {
      setEditorError(L('Başlık 1–200 karakter arasında olmalı.', 'Title must be between 1 and 200 characters.'));
      return;
    }

    const body = validateReviewBody(ed.body);
    if (body === null) {
      setEditorError(L(
        'İnceleme metni en fazla 8000 karakter olabilir ve geçersiz kontrol karakteri içeremez.',
        'Review text must be at most 8000 characters and contain no invalid control characters.',
      ));
      return;
    }

    if (ed.rating === null && body.length === 0) {
      setEditorError(L('En az bir puan veya inceleme metni girilmeli.', 'Enter at least a rating or review text.'));
      return;
    }

    setEditorError(null);
    setActionError(null);
    setStatusMessage(null);
    const result = await save(ed.kind, ed.itemKey, {
      title,
      rating: ed.rating,
      body,
      spoiler: ed.spoiler,
      visibility: ed.visibility,
    });
    if (result.status === 'aborted') return;
    if (result.status === 'error') {
      setEditorError(formatReviewWriteError(result.error));
      return;
    }
    setEditor(null);
    setStatusMessage(L('İnceleme güncellendi.', 'Review updated.'));
    await fetchPage();
  };

  const handleConfirmDelete = async (item: ReviewItem) => {
    if (deletingKey !== null) return;
    const key = reviewKey(item.kind, item.item_key);
    setDeletingKey(key);
    setActionError(null);
    setStatusMessage(null);
    const result = await remove(item.kind, item.item_key);
    if (result.status === 'aborted') return;
    setDeletingKey(null);
    if (result.status === 'error') {
      setActionError(formatReviewWriteError(result.error));
      return;
    }
    setDeleteTarget(null);
    if (editor && reviewKey(editor.state.kind, editor.state.itemKey) === key) setEditor(null);
    setRevealedKeys((prev) => {
      if (!prev.has(key)) return prev;
      const next = new Set(prev);
      next.delete(key);
      return next;
    });
    setStatusMessage(L(`"${item.title}" silindi.`, `Deleted "${item.title}".`));
    await fetchPage();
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
    return { total: items.length, avg, publicCount, privateCount: items.length - publicCount };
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
        <div className="k-rvform__feedback k-rvform__feedback--err" role="alert">
          <TriangleAlert size={16} aria-hidden="true" />
          <span>{actionError}</span>
        </div>
      )}

      {canEdit && editor && (
        <ReviewEditModal
          key={`edit:${editor.state.kind}:${editor.state.itemKey}`}
          value={editor.state}
          saving={saving}
          error={editorError}
          returnFocusTo={editor.returnFocusTo}
          onChange={(state) => setEditor((prev) => (prev ? { ...prev, state } : null))}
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
                data-source={value === 'all' ? undefined : reviewKindSource(value)}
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
              <Link className="k-btn" to="/izleme"><Tv size={15} aria-hidden="true" /><span>{L('İzleme', 'Watching')}</span></Link>
              <Link className="k-btn" to="/oyunlar"><Gamepad2 size={15} aria-hidden="true" /><span>{L('Oyunlar', 'Games')}</span></Link>
              <Link className="k-btn" to="/kitaplar"><BookOpen size={15} aria-hidden="true" /><span>{L('Kitaplar', 'Books')}</span></Link>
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
