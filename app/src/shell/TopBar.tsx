import { Search } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { Link, useLocation } from 'react-router';
import { L } from '../lib/i18n';
import { findNav } from './nav';
import { PeriodPicker } from './PeriodPicker';
import { AccentPicker, LangSwitch, ThemeSwitch } from './Toggles';

const HIDE_AFTER = 72; // px: bu kadar kaydırmadan önce çubuk hiç gizlenmez
const DELTA = 6; // px: titreşimi önlemek için en az bu kadar hareket

/**
 * Aşağı kaydırınca gizlenen, yukarı kaydırınca ya da odak içine girince dönen üst çubuk.
 * Gizleme yalnız telefonda uygulanır (CSS `data-hidden` kuralı medya sorgusu içindedir).
 */
function useScrollHide(locked: boolean): [boolean, () => void] {
  const [hidden, setHidden] = useState(false);
  const last = useRef(0);
  const frame = useRef(0);
  useEffect(() => {
    last.current = window.scrollY;
    const onScroll = () => {
      if (frame.current) return;
      frame.current = requestAnimationFrame(() => {
        frame.current = 0;
        const y = Math.max(0, window.scrollY);
        const diff = y - last.current;
        if (y <= HIDE_AFTER) setHidden(false);
        else if (diff > DELTA) setHidden(true);
        else if (diff < -DELTA) setHidden(false);
        if (Math.abs(diff) > DELTA || y <= HIDE_AFTER) last.current = y;
      });
    };
    window.addEventListener('scroll', onScroll, { passive: true });
    return () => {
      window.removeEventListener('scroll', onScroll);
      if (frame.current) cancelAnimationFrame(frame.current);
      frame.current = 0;
    };
  }, []);
  return [hidden && !locked, () => setHidden(false)];
}

export function TopBar() {
  const { pathname } = useLocation();
  const item = findNav(pathname);
  const [menuOpen, setMenuOpen] = useState(false);
  const [hidden, show] = useScrollHide(menuOpen);
  return (
    <header className="k-topbar" data-hidden={hidden} data-period={item?.period ? 'true' : 'false'} onFocusCapture={show}>
      <h1 className="k-topbar__title" data-source={item?.source}>
        {item?.source && <span className="k-topbar__dot" aria-hidden="true" />}
        {item?.label ?? (pathname.startsWith('/medya/') ? L('Medya', 'Media') : pathname.startsWith('/katalog/') ? L('Katalog', 'Catalog') : 'kapi')}
      </h1>
      {item?.period && <PeriodPicker onMenuOpenChange={setMenuOpen} />}
      <div className="k-topbar__tools">
        <Link
          to="/ara"
          className="k-iconbtn"
          aria-label={L('Ara (Ctrl+K)', 'Search (Ctrl+K)')}
          title={L('Ara (Ctrl+K)', 'Search (Ctrl+K)')}
          aria-current={pathname === '/ara' ? 'page' : undefined}
        >
          <Search size={18} aria-hidden="true" />
        </Link>
        <LangSwitch />
        <AccentPicker />
        <ThemeSwitch />
      </div>
    </header>
  );
}
