import { TriangleAlert } from 'lucide-react';
import { LOGIN_PATH } from '../api/client';
import { describeError, isPasswordRequired } from '../api/errors';
import { L } from '../lib/i18n';

export interface ErrorStateProps {
  error: unknown;
  onRetry?: () => void;
  title?: string;
  className?: string;
}

export function ErrorState({ error, onRetry, title = L('Veri alınamadı', 'Could not load data'), className }: ErrorStateProps) {
  return (
    <div className={['k-state', 'k-state--error', className].filter(Boolean).join(' ')} role="alert">
      <span className="k-state__icon" aria-hidden="true">
        <TriangleAlert size={22} />
      </span>
      <p className="k-state__title">{title}</p>
      <p className="k-state__text">{describeError(error)}</p>
      {isPasswordRequired(error) ? (
        <a className="k-btn" href={LOGIN_PATH}>{L('Parolayla giriş yap', 'Sign in with password')}</a>
      ) : onRetry && (
        <button type="button" className="k-btn" onClick={onRetry}>
          {L('Yeniden dene', 'Try again')}
        </button>
      )}
    </div>
  );
}
