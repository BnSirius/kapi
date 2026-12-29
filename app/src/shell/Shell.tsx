import { motion, useReducedMotion } from 'motion/react';
import { useCallback, useEffect, useState } from 'react';
import { Outlet, useLocation, useNavigate } from 'react-router';
import { Sidebar } from './Sidebar';
import { TabBar } from './TabBar';
import { TopBar } from './TopBar';
import { UpdateNotice } from './UpdateNotice';
import { isEn, L } from '../lib/i18n';

const KEY = 'kapi-app.sidebar';

function readCollapsed(): boolean {
  try {
    return localStorage.getItem(KEY) === 'collapsed';
  } catch {
    return false;
  }
}

/** Altbilgi: dil değişince yeniden kurulsun diye bileşen (modül düzeyinde sabit değil). */
function Credit() {
  const author = (
    <a className="k-footer__link" href="https://bnsirius.com" target="_blank" rel="noopener noreferrer">BnSirius</a>
  );
  // Küçük sürpriz: kalbin üstüne gelince (ya da odaklanınca) üstünde "Claude" belirir. Ekran okuyucu yalnız "sevgi" okur.
  const heart = (
    <span className="k-heart" tabIndex={0}>
      <span aria-hidden="true">♥</span>
      <span className="k-vh">{L('sevgi', 'love')}</span>
      <span className="k-heart__secret" aria-hidden="true">Claude</span>
    </span>
  );
  return (
    <footer className="k-footer">
      {isEn() ? <>Made by {author} with {heart}</> : <>{author} tarafından {heart} ile yapıldı</>}
    </footer>
  );
}

/** Kabuk: sol menü (masaüstü), alt sekmeler (telefon), cam üst çubuk, sayfa alanı. */
export function Shell() {
  const [collapsed, setCollapsed] = useState(readCollapsed);
  const reduce = useReducedMotion();
  const { pathname } = useLocation();
  const navigate = useNavigate();
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (!(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey) return;
      if (e.key.toLowerCase() !== 'k') return;
      e.preventDefault();
      if (pathname === '/ara') {
        const input = document.getElementById('catalog-search-input');
        if (input instanceof HTMLInputElement) input.focus();
      } else {
        navigate('/ara');
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [navigate, pathname]);
  const toggle = useCallback(() => {
    setCollapsed((c) => {
      try {
        localStorage.setItem(KEY, c ? 'open' : 'collapsed');
      } catch {
        /* yok say */
      }
      return !c;
    });
  }, []);
  return (
    <div className="k-shell" data-collapsed={collapsed}>
      <a className="k-skip" href="#icerik">{L('İçeriğe geç', 'Skip to content')}</a>
      <Sidebar collapsed={collapsed} onToggle={toggle} />
      <div className="k-main">
        <TopBar />
        <UpdateNotice />
        <motion.main
          key={pathname}
          id="icerik"
          className="k-content"
          initial={reduce ? false : { opacity: 0, y: 8 }}
          animate={{ opacity: 1, y: 0 }}
          transition={{ duration: 0.28, ease: [0.22, 1, 0.36, 1] }}
        >
          <Outlet />
        </motion.main>
        <Credit />
      </div>
      <TabBar />
    </div>
  );
}
