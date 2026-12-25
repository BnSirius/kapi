import {
  Check, Clapperboard, Eye, EyeOff, Gamepad2, Globe, Lock, MessageSquareQuote,
  Pencil, Plus, Star, Trash2, TriangleAlert, Tv, X,
} from 'lucide-react';
import { useCallback, useEffect, useId, useRef, useState, type FormEvent } from 'react';
import { deleteReview, listReviews, upsertReview } from '../api/endpoints';
import { describeError, isApiError, isPasswordRequired } from '../api/errors';
import { useSession } from '../api/hooks';
import type { ReviewItem, ReviewKind, ReviewSort, ReviewVisibility } from '../api/types';
import { EmptyState, ErrorState, Skeleton } from '../components';
import { formatDateShort } from '../lib/format';
import { L } from '../lib/i18n';
import './ReviewsPage.css';

const PAGE_LIMIT = 50;
const MAX_ITEM_KEY_CHARS = 128;
const MAX_TITLE_CHARS = 200;
const MAX_BODY_CHARS = 8000;
const ITEM_KEY_RE = /^[A-Za-z0-9._~:-]{1,128}$/;

type KindFilter = 'all' | ReviewKind;
type VisibilityFilter = 'all' | ReviewVisibility;

const reviewKey = (kind: ReviewKind, itemKey: string) => `${kind}:${itemKey}`;
const kindSource = (kind: ReviewKind): 'watch' | 'games' => (kind === 'game' ? 'games' : 'watch');
const kindLabel = (kind: ReviewKind): string => (
  kind === 'show' ? L('Dizi', 'Show') : kind === 'movie' ? L('Film', 'Movie') : L('Oyun', 'Game')
);
const kindIcon = (kind: ReviewKind) => (kind === 'show' ? Tv : kind === 'movie' ? Clapperboard : Gamepad2);

const charCount = (text: string) => [...text].length;

function hasControlChar(text: string, allowNewlineTab: boolean): boolean {
  for (const ch of text) {
    const code = ch.codePointAt(0) ?? 0;
    if (allowNewlineTab && (code === 0x0a || code === 0x09)) continue;
    if (code <= 0x1f || (code >= 0x7f && code <= 0x9f)) return true;
  }
  return false;
}

function validateItemKey(raw: string): string | null {
  if (raw === '.' || raw === '..' || !ITEM_KEY_RE.test(raw)) return null;
  return raw;
}

function validateTitle(raw: string): string | null {
  if (hasControlChar(raw, false)) return null;
  const normalized = raw.split(/\s+/).filter(Boolean).join(' ');
  const len = charCount(normalized);
  return len >= 1 && len <= MAX_TITLE_CHARS ? normalized : null;
}

function validateBody(raw: string): string | null {
  const normalized = raw.replace(/\r\n/g, '\n').replace(/\r/g, '\n').trim();
  if (hasControlChar(normalized, true) || charCount(normalized) > MAX_BODY_CHARS) return null;
  return normalized;
}

function formatWriteError(err: unknown): string {
  if (isPasswordRequired(err)) return describeError(err);
  if (isApiError(err)) {
    if (err.status === 403) {
      return L('İncelemeleri yalnız sahip oturumu değiştirebilir.', 'Only the owner session can change reviews.');
    }
    if (err.status === 413) {
      return L('İnceleme metni izin verilen sınırı aşıyor.', 'The review exceeds the allowed size limit.');
    }
    if (err.status === 400) {
      return L(
        'Bilgiler geçersiz. Anahtar, başlık ve en az bir puan ya da metin gerekli.',
        'Invalid input. Item key, title, and at least a rating or review text are required.',
      );
    }
  }
  return describeError(err);
}

interface EditorState {
  mode: 'create' | 'edit';
  kind: ReviewKind;
  itemKey: string;
  title: string;
  rating: string;
  body: string;
  spoiler: boolean;
  visibility: ReviewVisibility;
}

const emptyEditor = (): EditorState => ({
  mode: 'create',
  kind: 'show',
  itemKey: '',
  title: '',
  rating: '',
  body: '',
  spoiler: false,
  visibility: 'private',
});

const editorFromItem = (item: ReviewItem): EditorState => ({
  mode: 'edit',
  kind: item.kind,
  itemKey: item.item_key,
  title: item.title,
  rating: item.rating === null ? '' : String(item.rating),
  body: item.body,
  spoiler: item.spoiler,
  visibility: item.visibility,
});

function formatDateSafe(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return '';
  return formatDateShort(d);
}

interface ReviewEditorProps {
  value: EditorState;
  saving: boolean;
  error: string | null;
  onChange: (next: EditorState) => void;
  onSubmit: (e: FormEvent) => void;
  onCancel: () => void;
}

function ReviewEditor({ value, saving, error, onChange, onSubmit, onCancel }: ReviewEditorProps) {
  const headingId = useId();
  const keyId = useId();
  const kindId = useId();
  const ratingId = useId();
  const titleId = useId();
  const bodyId = useId();
  const spoilerId = useId();
  const keyInputRef = useRef<HTMLInputElement>(null);
  const titleInputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (value.mode === 'edit') titleInputRef.current?.focus();
    else keyInputRef.current?.focus();
  }, [value.mode]);

  const bodyLen = charCount(value.body);
  const isEdit = value.mode === 'edit';

  return (
    <section className="rv-editor" aria-labelledby={headingId}>
      <div className="rv-editor__head">
        <h2 id={headingId} className="rv-editor__title">
          {isEdit ? L('İncelemeyi düzenle', 'Edit review') : L('Yeni inceleme', 'New review')}
        </h2>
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

      <form onSubmit={onSubmit} noValidate>
        <div className="rv-form-grid">
          <div className="rv-field">
            <label className="rv-field__label" htmlFor={kindId}>
              <span>{L('Tür', 'Kind')}</span>
            </label>
            <select
              id={kindId}
              className="rv-select"
              value={value.kind}
              disabled={isEdit || saving}
              onChange={(e) => onChange({ ...value, kind: e.target.value as ReviewKind })}
            >
              <option value="show">{L('Dizi', 'Show')}</option>
              <option value="movie">{L('Film', 'Movie')}</option>
              <option value="game">{L('Oyun', 'Game')}</option>
            </select>
          </div>

          <div className="rv-field">
            <label className="rv-field__label" htmlFor={keyId}>
              <span>{L('Öğe anahtarı', 'Item key')}</span>
              <span className="rv-field__count k-num">{charCount(value.itemKey)}/{MAX_ITEM_KEY_CHARS}</span>
            </label>
            <input
              ref={keyInputRef}
              id={keyId}
              className="rv-input"
              type="text"
              value={value.itemKey}
              disabled={isEdit || saving}
              maxLength={MAX_ITEM_KEY_CHARS}
              placeholder={L('ör. tmdb:550', 'e.g. tmdb:550')}
              autoComplete="off"
              onChange={(e) => onChange({ ...value, itemKey: e.target.value })}
            />
          </div>

          <div className="rv-field">
            <label className="rv-field__label" htmlFor={ratingId}>
              <span>{L('Puan (1–10)', 'Rating (1–10)')}</span>
            </label>
            <select
              id={ratingId}
              className="rv-select"
              value={value.rating}
              disabled={saving}
              onChange={(e) => onChange({ ...value, rating: e.target.value })}
            >
              <option value="">{L('Puan yok', 'No rating')}</option>
              {[10, 9, 8, 7, 6, 5, 4, 3, 2, 1].map((n) => (
                <option key={n} value={String(n)}>{n} / 10</option>
              ))}
            </select>
          </div>

          <div className="rv-field rv-field--wide">
            <label className="rv-field__label" htmlFor={titleId}>
              <span>{L('Başlık', 'Title')}</span>
              <span className="rv-field__count k-num">{charCount(value.title)}/{MAX_TITLE_CHARS}</span>
            </label>
            <input
              ref={titleInputRef}
              id={titleId}
              className="rv-input"
              type="text"
              value={value.title}
              disabled={saving}
              maxLength={MAX_TITLE_CHARS}
              placeholder={L('Yapımın adı', 'Title of the show, movie, or game')}
              onChange={(e) => onChange({ ...value, title: e.target.value })}
            />
          </div>
        </div>

        <div className="rv-field">
          <label className="rv-field__label" htmlFor={bodyId}>
            <span>{L('İnceleme metni', 'Review text')}</span>
            <span className="rv-field__count k-num">{bodyLen}/{MAX_BODY_CHARS}</span>
          </label>
          <textarea
            id={bodyId}
            className="rv-textarea"
            value={value.body}
            disabled={saving}
            maxLength={MAX_BODY_CHARS}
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
                  name="rv-visibility"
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
                  name="rv-visibility"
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
    </section>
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
  const KindIcon = kindIcon(item.kind);
  const dateText = formatDateSafe(item.updated_at);
  const confirmRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    if (confirmingDelete) confirmRef.current?.focus();
  }, [confirmingDelete]);

  return (
    <article className="rv-card" data-source={kindSource(item.kind)}>
      <header className="rv-card__head">
        <div className="rv-card__intro">
          <div className="rv-card__meta">
            <span className="rv-badge rv-badge--kind">
              <KindIcon size={12} aria-hidden="true" />
              {kindLabel(item.kind)}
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
          <span className="rv-card__key" title={item.item_key}>{item.item_key}</span>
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
  const canEdit = session.data?.kind === 'owner' && session.data?.read_only !== true;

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

  const newBtnRef = useRef<HTMLButtonElement>(null);
  const editBtnRefs = useRef<Map<string, HTMLButtonElement>>(new Map());
  const deleteBtnRefs = useRef<Map<string, HTMLButtonElement>>(new Map());
  const pendingFocusRef = useRef<{ type: 'new' } | { type: 'edit' | 'delete'; key: string } | null>(null);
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
      const page = await listReviews(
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
    if ((target.type === 'new' || target.type === 'edit') && editor !== null) return;
    pendingFocusRef.current = null;
    if (target.type === 'new') {
      newBtnRef.current?.focus();
    } else if (target.type === 'edit') {
      editBtnRefs.current.get(target.key)?.focus();
    } else {
      deleteBtnRefs.current.get(target.key)?.focus();
    }
  }, [deleteTarget, editor]);

  const openCreate = () => {
    setActionError(null);
    setStatusMessage(null);
    setEditorError(null);
    setDeleteTarget(null);
    setEditor(emptyEditor());
  };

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
    if (editor?.mode === 'create') {
      pendingFocusRef.current = { type: 'new' };
    } else if (editor?.mode === 'edit') {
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

    const itemKey = validateItemKey(editor.itemKey.trim());
    if (!itemKey) {
      setEditorError(L(
        'Geçerli bir öğe anahtarı gir (1–128 karakter; yalnız A–Z, a–z, 0–9, -, _, ., ~, : kullanılabilir).',
        'Enter a valid item key (1–128 characters; only A–Z, a–z, 0–9, -, _, ., ~, : are allowed).',
      ));
      return;
    }

    const title = validateTitle(editor.title);
    if (!title) {
      setEditorError(L('Başlık 1–200 karakter arasında olmalı.', 'Title must be between 1 and 200 characters.'));
      return;
    }

    const body = validateBody(editor.body);
    if (body === null) {
      setEditorError(L(
        'İnceleme metni en fazla 8000 karakter olabilir ve geçersiz kontrol karakteri içeremez.',
        'Review text must be at most 8000 characters and contain no invalid control characters.',
      ));
      return;
    }

    const rating = editor.rating === '' ? null : Number(editor.rating);
    if (rating !== null && (!Number.isInteger(rating) || rating < 1 || rating > 10)) {
      setEditorError(L('Puan 1 ile 10 arasında bir tam sayı olmalı.', 'Rating must be an integer between 1 and 10.'));
      return;
    }

    if (rating === null && body.length === 0) {
      setEditorError(L('En az bir puan veya inceleme metni girilmeli.', 'Enter at least a rating or review text.'));
      return;
    }

    setSaving(true);
    setEditorError(null);
    setActionError(null);
    setStatusMessage(null);
    try {
      await upsertReview(editor.kind, itemKey, {
        title,
        rating,
        body,
        spoiler: editor.spoiler,
        visibility: editor.visibility,
      });
      const wasEdit = editor.mode === 'edit';
      setEditor(null);
      setStatusMessage(wasEdit ? L('İnceleme güncellendi.', 'Review updated.') : L('İnceleme kaydedildi.', 'Review saved.'));
      await fetchPage();
      if (!wasEdit) newBtnRef.current?.focus();
    } catch (err) {
      setEditorError(formatWriteError(err));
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
      setActionError(formatWriteError(err));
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

  const hasFilters = kindFilter !== 'all' || effectiveVis !== 'all';

  return (
    <div className="k-page rv-page">
      <div className="rv-head">
        <div className="rv-head__text">
          <h2 className="rv-head__title">{L('İncelemeler', 'Reviews')}</h2>
          <p className="rv-head__sub">
            {canEdit
              ? L(
                'Dizi, film ve oyun notların uçtan uca şifreli eşitlenir. Yeni incelemeler varsayılan olarak özeldir.',
                'Your show, movie, and game notes sync end-to-end encrypted. New reviews default to private.',
              )
              : L(
                'Bu görünümde izin verilen herkese açık dizi, film ve oyun incelemeleri.',
                'Public show, movie, and game reviews allowed in this view.',
              )}
          </p>
        </div>
        {canEdit && (
          <button
            ref={newBtnRef}
            type="button"
            className="k-btn rv-new-btn"
            aria-expanded={editor?.mode === 'create'}
            onClick={openCreate}
          >
            <Plus size={16} aria-hidden="true" />
            <span>{L('Yeni inceleme', 'New review')}</span>
          </button>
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
        <ReviewEditor
          key={editor.mode === 'create' ? 'create' : `edit:${editor.kind}:${editor.itemKey}`}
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
              ? L('İlk dizi, film veya oyun notunu eklemek için "Yeni inceleme" düğmesini kullan.', 'Use "New review" to add your first show, movie, or game note.')
              : L('Herkese açık olarak paylaşılan incelemeler burada görünür.', 'Reviews shared publicly will appear here.')}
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
