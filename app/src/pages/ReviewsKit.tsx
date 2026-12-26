import { Globe, Lock, Pencil, Star, TriangleAlert, X } from 'lucide-react';
import { useId, useRef, type FormEvent } from 'react';
import type { ReviewItem, ReviewKind, ReviewVisibility } from '../api/types';
import { InlineDeleteConfirm, Modal, ReviewForm, SpoilerText } from '../components';
import { L } from '../lib/i18n';
import { formatReviewDate, reviewKindIcon, reviewKindLabel, reviewKindSource } from '../lib/reviews';

export interface EditorState {
  kind: ReviewKind;
  itemKey: string;
  title: string;
  rating: number | null;
  body: string;
  spoiler: boolean;
  visibility: ReviewVisibility;
}

export const editorFromItem = (item: ReviewItem): EditorState => ({
  kind: item.kind,
  itemKey: item.item_key,
  title: item.title,
  rating: item.rating,
  body: item.body,
  spoiler: item.spoiler,
  visibility: item.visibility,
});

export interface ReviewEditModalProps {
  value: EditorState;
  saving: boolean;
  error: string | null;
  returnFocusTo?: HTMLElement | null;
  onChange: (next: EditorState) => void;
  onSubmit: (e: FormEvent) => void;
  onCancel: () => void;
}

export function ReviewEditModal({ value, saving, error, returnFocusTo, onChange, onSubmit, onCancel }: ReviewEditModalProps) {
  const headingId = useId();
  const titleInputRef = useRef<HTMLInputElement>(null);
  const KindIcon = reviewKindIcon(value.kind);

  return (
    <Modal
      open
      onClose={onCancel}
      busy={saving}
      ariaLabelledBy={headingId}
      className="rv-modal"
      dataSource={reviewKindSource(value.kind)}
      initialFocusRef={titleInputRef}
      returnFocusTo={returnFocusTo}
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

      <ReviewForm
        showTitle
        title={value.title}
        onTitleChange={(title) => onChange({ ...value, title })}
        titleInputRef={titleInputRef}
        rating={value.rating}
        onRatingChange={(rating) => onChange({ ...value, rating })}
        body={value.body}
        onBodyChange={(body) => onChange({ ...value, body })}
        bodyLabel={L('İnceleme metni', 'Review text')}
        bodyHint={L('En az bir puan veya inceleme metni girilmeli.', 'Enter at least a rating or review text.')}
        spoiler={value.spoiler}
        onSpoilerChange={(spoiler) => onChange({ ...value, spoiler })}
        visibility={value.visibility}
        onVisibilityChange={(visibility) => onChange({ ...value, visibility })}
        privateLabel={L('Özel (yalnız ben)', 'Private (only me)')}
        publicHint={L(
          'Herkese açık vitrinde ve izinli görünümlerde gösterilir (gizleme kuralları uygulanır).',
          'Shown on the public showcase and allowed views (hide rules still apply).',
        )}
        saving={saving}
        errorMessage={error}
        onSubmit={onSubmit}
        onCancel={onCancel}
        borderedActions
      />
    </Modal>
  );
}

export interface ReviewCardProps {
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

export function ReviewCard({
  item, canEdit, revealed, confirmingDelete, deleting,
  editBtnRef, deleteBtnRef,
  onToggleSpoiler, onEdit, onAskDelete, onCancelDelete, onConfirmDelete,
}: ReviewCardProps) {
  const bodyId = useId();
  const KindIcon = reviewKindIcon(item.kind);
  const dateText = formatReviewDate(item.updated_at);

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
          <div className="rv-rating k-num" aria-label={L(`Puan: ${item.rating} / 10`, `Rating: ${item.rating} / 10`)}>
            <Star size={14} aria-hidden="true" />
            <span>{item.rating}</span>
            <span className="rv-rating__max">/10</span>
          </div>
        )}
      </header>

      {item.body && (
        <SpoilerText
          body={item.body}
          spoiler={item.spoiler}
          revealed={revealed}
          bodyId={bodyId}
          toggleAriaLabel={revealed
            ? L(`Spoilerı gizle: ${item.title}`, `Hide spoiler: ${item.title}`)
            : L(`Spoiler içerir — görmek için tıkla: ${item.title}`, `Contains spoiler — click to reveal: ${item.title}`)}
          onToggle={onToggleSpoiler}
        />
      )}

      {canEdit && (
        <footer className="rv-card__foot">
          {confirmingDelete ? (
            <InlineDeleteConfirm
              confirming
              deleting={deleting}
              groupAriaLabel={L(`Silme onayı: ${item.title}`, `Confirm deletion: ${item.title}`)}
              confirmAriaLabel={L(`Silmeyi onayla: ${item.title}`, `Confirm delete: ${item.title}`)}
              onStart={onAskDelete}
              onConfirm={onConfirmDelete}
              onCancel={onCancelDelete}
            />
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
              <InlineDeleteConfirm
                confirming={false}
                deleting={deleting}
                triggerAriaLabel={L(`Sil: ${item.title}`, `Delete: ${item.title}`)}
                triggerCallbackRef={deleteBtnRef}
                onStart={onAskDelete}
                onConfirm={onConfirmDelete}
                onCancel={onCancelDelete}
              />
            </div>
          )}
        </footer>
      )}
    </article>
  );
}
