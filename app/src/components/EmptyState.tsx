import { Inbox, type LucideIcon } from 'lucide-react';
import type { ReactNode } from 'react';

export interface EmptyStateProps {
  title: string;
  description?: ReactNode;
  icon?: LucideIcon;
  action?: ReactNode;
  className?: string;
}

export function EmptyState({ title, description, icon: Icon = Inbox, action, className }: EmptyStateProps) {
  return (
    <div className={['k-state', className].filter(Boolean).join(' ')} role="status">
      <span className="k-state__icon" aria-hidden="true">
        <Icon size={22} />
      </span>
      <p className="k-state__title">{title}</p>
      {description && <p className="k-state__text">{description}</p>}
      {action}
    </div>
  );
}
