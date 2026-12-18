import { Ellipsis, X } from 'lucide-react';
import { useEffect, useState } from 'react';
import { NavLink, useLocation } from 'react-router';
import { AdminLinks } from './AdminLinks';
import { TAB_PATHS, useNavItems } from './nav';
import { L } from '../lib/i18n';

/** Telefon: alt sekme çubuğu + "Daha" menüsü (kalan sayfalar, yönetim paneli). Tema ve dil üst çubukta. */
export function TabBar() {
  const { pathname, search } = useLocation();
  const [open, setOpen] = useState(false);
  const navItems = useNavItems();
  const tabs = navItems.filter((n) => (TAB_PATHS as readonly string[]).includes(n.path));
  const more = navItems.filter((n) => !(TAB_PATHS as readonly string[]).includes(n.path));
  const moreActive = more.some((n) => n.path === pathname);

  useEffect(() => setOpen(false), [pathname]);
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && setOpen(false);
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [open]);

  return (
    <>
      <nav className="k-tabbar" aria-label={L('Sekmeler', 'Tabs')}>
        {tabs.map((n) => (
          <NavLink key={n.path} to={{ pathname: n.path, search }} end className="k-tab" data-source={n.source}>
            <n.icon size={22} />
            <span>{n.label}</span>
          </NavLink>
        ))}
        <button type="button" className="k-tab" data-active={moreActive} aria-haspopup="dialog" aria-expanded={open} onClick={() => setOpen(true)}>
          <Ellipsis size={22} />
          <span>{L('Daha', 'More')}</span>
        </button>
      </nav>
      {open && (
        <div className="k-sheet" role="dialog" aria-modal="true" aria-label={L('Daha fazla', 'More')}>
          <button type="button" className="k-sheet__scrim" aria-label={L('Kapat', 'Close')} onClick={() => setOpen(false)} />
          <div className="k-sheet__panel">
            <div className="k-sheet__head">
              <strong>{L('Daha', 'More')}</strong>
              <button type="button" className="k-iconbtn" aria-label={L('Kapat', 'Close')} onClick={() => setOpen(false)}>
                <X size={18} />
              </button>
            </div>
            {more.map((n) => (
              <NavLink key={n.path} to={{ pathname: n.path, search }} end className="k-navlink" data-source={n.source}>
                <n.icon size={20} />
                <span className="k-navlink__text">{n.label}</span>
              </NavLink>
            ))}
            <hr className="k-sheet__rule" />
            <AdminLinks />
          </div>
        </div>
      )}
    </>
  );
}
