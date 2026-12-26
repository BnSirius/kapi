import { BookOpen, Clapperboard, Gamepad2, Tv } from 'lucide-react';
import { describeError, isApiError, isPasswordRequired } from '../api/errors';
import type { ReviewKind } from '../api/types';
import { formatDateShort } from './format';
import { L } from './i18n';

export const MAX_REVIEW_TITLE_CHARS = 200;
export const MAX_REVIEW_BODY_CHARS = 8000;

export const reviewCharCount = (text: string) => [...text].length;

function hasControlChar(text: string, allowNewlineTab: boolean): boolean {
  for (const ch of text) {
    const code = ch.codePointAt(0) ?? 0;
    if (allowNewlineTab && (code === 0x0a || code === 0x09)) continue;
    if (code <= 0x1f || (code >= 0x7f && code <= 0x9f)) return true;
  }
  return false;
}

export function validateReviewTitle(raw: string): string | null {
  if (hasControlChar(raw, false)) return null;
  const normalized = raw.split(/\s+/).filter(Boolean).join(' ');
  const len = reviewCharCount(normalized);
  return len >= 1 && len <= MAX_REVIEW_TITLE_CHARS ? normalized : null;
}

export function validateReviewBody(raw: string): string | null {
  const normalized = raw.replace(/\r\n/g, '\n').replace(/\r/g, '\n').trim();
  if (hasControlChar(normalized, true) || reviewCharCount(normalized) > MAX_REVIEW_BODY_CHARS) return null;
  return normalized;
}

export function formatReviewWriteError(err: unknown): string {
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
        'Bilgiler geçersiz. Başlık ve en az bir puan ya da metin gerekli.',
        'Invalid input. Title and at least a rating or review text are required.',
      );
    }
  }
  return describeError(err);
}

export function formatReviewDate(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return '';
  return formatDateShort(d);
}

export const reviewKindSource = (kind: ReviewKind): 'watch' | 'games' | 'books' => (
  kind === 'game' ? 'games' : kind === 'book' ? 'books' : 'watch'
);

export const reviewKindLabel = (kind: ReviewKind): string => {
  switch (kind) {
    case 'show': return L('Dizi', 'Show');
    case 'movie': return L('Film', 'Movie');
    case 'game': return L('Oyun', 'Game');
    case 'book': return L('Kitap', 'Book');
  }
};

export const reviewKindIcon = (kind: ReviewKind) => {
  switch (kind) {
    case 'show': return Tv;
    case 'movie': return Clapperboard;
    case 'game': return Gamepad2;
    case 'book': return BookOpen;
  }
};
