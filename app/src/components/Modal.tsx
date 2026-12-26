import { useEffect, useRef, type ReactNode, type RefObject } from 'react';
import { createPortal } from 'react-dom';
import type { SourceKey } from '../lib/sources';

export interface ModalProps {
  open: boolean;
  onClose: () => void;
  busy?: boolean;
  ariaLabelledBy: string;
  className?: string;
  backdropClassName?: string;
  dataSource?: SourceKey;
  initialFocusRef?: RefObject<HTMLElement | null>;
  returnFocusTo?: HTMLElement | null;
  /** `Escape` tuşuna basıldığında çağrılır; `true` dönerse olay tüketilir ve modal kapanmaz. */
  onBeforeEscape?: () => boolean;
  children: ReactNode;
}

const FOCUSABLE_SELECTOR =
  'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

let openModalCount = 0;

function lockBodyScroll() {
  openModalCount += 1;
  if (openModalCount === 1) {
    document.body.classList.add('k-modal-open');
  }
}

function unlockBodyScroll() {
  openModalCount = Math.max(0, openModalCount - 1);
  if (openModalCount === 0) {
    document.body.classList.remove('k-modal-open');
  }
}

export function Modal({
  open,
  onClose,
  busy = false,
  ariaLabelledBy,
  className,
  backdropClassName,
  dataSource,
  initialFocusRef,
  returnFocusTo,
  onBeforeEscape,
  children,
}: ModalProps) {
  const dialogRef = useRef<HTMLDivElement>(null);
  const prevFocusRef = useRef<HTMLElement | null>(null);
  const returnFocusRef = useRef<HTMLElement | null | undefined>(returnFocusTo);
  returnFocusRef.current = returnFocusTo;
  const busyRef = useRef(busy);
  busyRef.current = busy;
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  const onBeforeEscapeRef = useRef(onBeforeEscape);
  onBeforeEscapeRef.current = onBeforeEscape;

  // Ref-sayımlı gövde kaydırma kilidi + açılış/kapanış odak yönetimi
  useEffect(() => {
    if (!open) return;
    prevFocusRef.current = returnFocusRef.current
      ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null);
    lockBodyScroll();
    initialFocusRef?.current?.focus();

    return () => {
      unlockBodyScroll();
      const back = returnFocusRef.current ?? prevFocusRef.current;
      prevFocusRef.current = null;
      if (back && back.isConnected) back.focus();
    };
  }, [open, initialFocusRef]);

  // Escape & Tab odak tuzağı
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Tab') {
        const container = dialogRef.current;
        if (!container) return;
        const focusable = Array.from(container.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR));
        if (focusable.length === 0) return;
        const first = focusable[0]!;
        const last = focusable[focusable.length - 1]!;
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
      if (onBeforeEscapeRef.current?.()) {
        e.preventDefault();
        return;
      }
      if (!busyRef.current) {
        e.preventDefault();
        onCloseRef.current();
      }
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [open]);

  if (!open) return null;

  const backdropCls = ['k-modal-backdrop', backdropClassName].filter(Boolean).join(' ');
  const dialogCls = ['k-modal', className].filter(Boolean).join(' ');

  return createPortal(
    <div
      className={backdropCls}
      onClick={(e) => {
        if (e.target === e.currentTarget && !busy) onClose();
      }}
    >
      <div
        ref={dialogRef}
        className={dialogCls}
        role="dialog"
        aria-modal="true"
        aria-labelledby={ariaLabelledBy}
        data-source={dataSource}
      >
        {children}
      </div>
    </div>,
    document.body,
  );
}
