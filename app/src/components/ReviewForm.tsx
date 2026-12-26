import {
  Check, Eye, EyeOff, Globe, Lock, Trash2, TriangleAlert,
} from 'lucide-react';
import { useEffect, useId, useRef, type FormEvent, type ReactNode, type RefObject } from 'react';
import type { ReviewVisibility } from '../api/types';
import { L } from '../lib/i18n';
import {
  MAX_REVIEW_BODY_CHARS, MAX_REVIEW_TITLE_CHARS, reviewCharCount,
} from '../lib/reviews';
import { RatingPicker } from './RatingPicker';

export interface SpoilerTextProps {
  body: string;
  spoiler: boolean;
  revealed: boolean;
  onToggle: () => void;
  bodyId?: string;
  toggleAriaLabel?: string;
  className?: string;
}

export function SpoilerText({
  body,
  spoiler,
  revealed,
  onToggle,
  bodyId: bodyIdProp,
  toggleAriaLabel,
  className,
}: SpoilerTextProps) {
  const autoId = useId();
  const bodyId = bodyIdProp ?? autoId;

  if (!spoiler) {
    return <p className="k-rv-body">{body}</p>;
  }

  const label = revealed
    ? L('Spoilerı gizle', 'Hide spoiler')
    : L('Spoiler içerir — görmek için tıkla', 'Contains spoiler — click to reveal');

  return (
    <div className={['k-spoiler', className].filter(Boolean).join(' ')}>
      <button
        type="button"
        className="k-spoiler__btn"
        aria-expanded={revealed}
        aria-controls={bodyId}
        aria-label={toggleAriaLabel}
        onClick={onToggle}
      >
        {revealed ? <EyeOff size={15} aria-hidden="true" /> : <Eye size={15} aria-hidden="true" />}
        <span>{label}</span>
      </button>
      {revealed && (
        <p id={bodyId} className="k-rv-body">{body}</p>
      )}
    </div>
  );
}

export interface InlineDeleteConfirmProps {
  confirming: boolean;
  deleting: boolean;
  disabled?: boolean;
  label?: string;
  groupAriaLabel?: string;
  confirmAriaLabel?: string;
  triggerAriaLabel?: string;
  onStart: () => void;
  onConfirm: () => void;
  onCancel: () => void;
  confirmRef?: RefObject<HTMLButtonElement | null>;
  triggerRef?: RefObject<HTMLButtonElement | null>;
  triggerCallbackRef?: (el: HTMLButtonElement | null) => void;
}

export function InlineDeleteConfirm({
  confirming,
  deleting,
  disabled = false,
  label,
  groupAriaLabel,
  confirmAriaLabel,
  triggerAriaLabel,
  onStart,
  onConfirm,
  onCancel,
  confirmRef: externalConfirmRef,
  triggerRef: externalTriggerRef,
  triggerCallbackRef,
}: InlineDeleteConfirmProps) {
  const localConfirmRef = useRef<HTMLButtonElement | null>(null);
  const localTriggerRef = useRef<HTMLButtonElement | null>(null);
  const confirmRef = externalConfirmRef ?? localConfirmRef;
  const triggerRef = externalTriggerRef ?? localTriggerRef;

  useEffect(() => {
    if (confirming) confirmRef.current?.focus();
  }, [confirming, confirmRef]);

  const setTriggerRef = (el: HTMLButtonElement | null) => {
    localTriggerRef.current = el;
    if (externalTriggerRef && 'current' in externalTriggerRef) {
      (externalTriggerRef as { current: HTMLButtonElement | null }).current = el;
    }
    triggerCallbackRef?.(el);
  };

  if (confirming) {
    return (
      <div
        className="k-confirm"
        role="group"
        aria-label={groupAriaLabel ?? L('İnceleme silme onayı', 'Confirm review deletion')}
      >
        <span>{L('Silinsin mi?', 'Delete?')}</span>
        <button
          ref={confirmRef}
          type="button"
          className="k-btn k-btn--sm k-danger-btn"
          disabled={deleting}
          aria-busy={deleting}
          aria-label={confirmAriaLabel}
          onClick={onConfirm}
        >
          {deleting ? L('Siliniyor…', 'Deleting…') : L('Evet, sil', 'Yes, delete')}
        </button>
        <button
          type="button"
          className="k-btn k-btn--sm"
          disabled={deleting}
          onClick={() => {
            onCancel();
            if (!triggerCallbackRef) {
              requestAnimationFrame(() => {
                if (triggerRef.current?.isConnected) triggerRef.current.focus();
              });
            }
          }}
        >
          {L('Vazgeç', 'Cancel')}
        </button>
      </div>
    );
  }

  return (
    <button
      ref={setTriggerRef}
      type="button"
      className="k-btn k-btn--sm k-danger-btn"
      disabled={disabled || deleting}
      aria-label={triggerAriaLabel}
      onClick={onStart}
    >
      <Trash2 size={14} aria-hidden="true" />
      <span>{label ?? L('Sil', 'Delete')}</span>
    </button>
  );
}

export interface ReviewFormProps {
  showTitle?: boolean;
  title?: string;
  onTitleChange?: (next: string) => void;
  titleInputRef?: RefObject<HTMLInputElement | null>;
  rating: number | null;
  onRatingChange: (next: number | null) => void;
  body: string;
  onBodyChange: (next: string) => void;
  bodyLabel?: string;
  bodyHint?: string;
  spoiler: boolean;
  onSpoilerChange: (next: boolean) => void;
  visibility: ReviewVisibility;
  onVisibilityChange: (next: ReviewVisibility) => void;
  privateLabel?: string;
  publicHint?: string;
  saving: boolean;
  deleting?: boolean;
  statusMessage?: string | null;
  errorMessage?: string | null;
  onSubmit: (e: FormEvent) => void;
  onCancel?: () => void;
  cancelLabel?: string;
  deleteSlot?: ReactNode;
  borderedActions?: boolean;
  compact?: boolean;
}

export function ReviewForm({
  showTitle = false,
  title = '',
  onTitleChange,
  titleInputRef,
  rating,
  onRatingChange,
  body,
  onBodyChange,
  bodyLabel,
  bodyHint,
  spoiler,
  onSpoilerChange,
  visibility,
  onVisibilityChange,
  privateLabel,
  publicHint,
  saving,
  deleting = false,
  statusMessage,
  errorMessage,
  onSubmit,
  onCancel,
  cancelLabel,
  deleteSlot,
  borderedActions = false,
  compact = false,
}: ReviewFormProps) {
  const titleId = useId();
  const bodyId = useId();
  const spoilerId = useId();
  const visName = useId();
  const busy = saving || deleting;
  const bodyLen = reviewCharCount(body);

  return (
    <form className="k-rvform" onSubmit={onSubmit} noValidate>
      {showTitle && (
        <div className="k-rvform__field">
          <label className="k-rvform__label" htmlFor={titleId}>
            <span>{L('Başlık', 'Title')}</span>
            <span className="k-rvform__count k-num">{reviewCharCount(title)}/{MAX_REVIEW_TITLE_CHARS}</span>
          </label>
          <input
            ref={titleInputRef}
            id={titleId}
            className="k-rvform__input"
            type="text"
            value={title}
            disabled={busy}
            maxLength={MAX_REVIEW_TITLE_CHARS}
            placeholder={L('Yapımın veya kitabın adı', 'Title of the show, movie, game, or book')}
            onChange={(e) => onTitleChange?.(e.target.value)}
          />
        </div>
      )}

      <div className="k-rvform__field">
        <span className="k-rvform__label">{L('Puan (1–10)', 'Rating (1–10)')}</span>
        <RatingPicker value={rating} disabled={busy} onChange={onRatingChange} />
      </div>

      <div className="k-rvform__field">
        <label className="k-rvform__label" htmlFor={bodyId}>
          <span>{bodyLabel ?? L('İnceleme notu', 'Review note')}</span>
          <span className="k-rvform__count k-num">{bodyLen}/{MAX_REVIEW_BODY_CHARS}</span>
        </label>
        <textarea
          id={bodyId}
          className={compact ? 'k-rvform__textarea k-rvform__textarea--compact' : 'k-rvform__textarea'}
          value={body}
          disabled={busy}
          maxLength={MAX_REVIEW_BODY_CHARS}
          placeholder={L('Kısa notlarını veya düşüncelerini yaz…', 'Write your notes or thoughts…')}
          onChange={(e) => onBodyChange(e.target.value)}
        />
        {bodyHint && <span className="k-rvform__hint">{bodyHint}</span>}
      </div>

      <div className="k-rvform__options">
        <label className="k-rvform__check" htmlFor={spoilerId}>
          <input
            id={spoilerId}
            type="checkbox"
            checked={spoiler}
            disabled={busy}
            onChange={(e) => onSpoilerChange(e.target.checked)}
          />
          <span>{L('Bu inceleme spoiler içeriyor', 'This review contains spoilers')}</span>
        </label>

        <fieldset className="k-rvform__vis" disabled={busy}>
          <legend>{L('Görünürlük', 'Visibility')}</legend>
          <div className="k-rvform__vis-opts">
            <label className="k-rvform__vis-opt" data-checked={visibility === 'private'}>
              <input
                type="radio"
                name={visName}
                value="private"
                checked={visibility === 'private'}
                onChange={() => onVisibilityChange('private')}
              />
              <Lock size={13} aria-hidden="true" />
              <span>{privateLabel ?? L('Özel', 'Private')}</span>
            </label>
            <label className="k-rvform__vis-opt" data-checked={visibility === 'public'}>
              <input
                type="radio"
                name={visName}
                value="public"
                checked={visibility === 'public'}
                onChange={() => onVisibilityChange('public')}
              />
              <Globe size={13} aria-hidden="true" />
              <span>{L('Herkese açık', 'Public')}</span>
            </label>
          </div>
          {visibility === 'public' && publicHint && (
            <span className="k-rvform__hint">{publicHint}</span>
          )}
        </fieldset>
      </div>

      {statusMessage && (
        <div className="k-rvform__feedback k-rvform__feedback--ok" role="status">
          <Check size={15} aria-hidden="true" />
          <span>{statusMessage}</span>
        </div>
      )}

      {errorMessage && (
        <div className="k-rvform__feedback k-rvform__feedback--err" role="alert">
          <TriangleAlert size={15} aria-hidden="true" />
          <span>{errorMessage}</span>
        </div>
      )}

      <div className={borderedActions ? 'k-rvform__actions k-rvform__actions--bordered' : 'k-rvform__actions'}>
        {deleteSlot}
        <div className="k-rvform__actions-right">
          {onCancel && (
            <button type="button" className="k-btn" onClick={onCancel} disabled={busy}>
              {cancelLabel ?? L('İptal', 'Cancel')}
            </button>
          )}
          <button
            type="submit"
            className="k-btn k-rvform__save"
            disabled={busy}
            aria-busy={saving}
          >
            {saving ? L('Kaydediliyor…', 'Saving…') : L('Kaydet', 'Save')}
          </button>
        </div>
      </div>
    </form>
  );
}
