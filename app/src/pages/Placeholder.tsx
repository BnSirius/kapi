import { Hourglass } from 'lucide-react';
import { EmptyState } from '../components';
import { findNav } from '../shell/nav';
import { useLocation } from 'react-router';
import { L } from '../lib/i18n';

/** Sayfa içeriği yazılana kadar yer tutucu. Gerçek sayfa `App.tsx`'te bunun yerine bağlanır. */
export function Placeholder() {
  const { pathname } = useLocation();
  const item = findNav(pathname);
  return (
    <div className="k-page k-card" data-source={item?.source}>
      <EmptyState icon={item?.icon ?? Hourglass} title={L(`${item?.label ?? 'Sayfa'} yakında`, `${item?.label ?? 'Page'} coming soon`)} description={item?.blurb} />
    </div>
  );
}

export function NotFound() {
  return (
    <div className="k-page k-card">
      <EmptyState title={L('Sayfa bulunamadı', 'Page not found')} description={L('Soldaki menüden bir sayfa seç.', 'Pick a page from the menu.')} />
    </div>
  );
}
