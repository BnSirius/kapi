import { lazy, Suspense } from 'react';
import { Route, Routes } from 'react-router';
import { Skeleton } from './components';
import { NotFound, Placeholder } from './pages/Placeholder';
import { NAV } from './shell/nav';
import { Shell } from './shell/Shell';
import { L } from './lib/i18n';

/**
 * Rotalar. Yeni sayfa: `pages/` altında bileşeni yaz, aşağıdaki haritaya `path → bileşen` ekle
 * (menü satırı `shell/nav.ts`'te). Haritada olmayan menü yolları yer tutucuyu gösterir.
 */
const PAGES: Record<string, React.ComponentType> = {
  '/': lazy(() => import('./pages/Overview').then((m) => ({ default: m.Overview }))),
  '/kesif': lazy(() => import('./pages/Discover').then((m) => ({ default: m.Discover }))),
  '/ozetler': lazy(() => import('./pages/Summaries').then((m) => ({ default: m.Summaries }))),
  '/muzik': lazy(() => import('./pages/MusicPage').then((m) => ({ default: m.MusicPage }))),
  '/izleme': lazy(() => import('./pages/WatchPage').then((m) => ({ default: m.WatchPage }))),
  '/oyunlar': lazy(() => import('./pages/GamesPage').then((m) => ({ default: m.GamesPage }))),
  '/kitaplar': lazy(() => import('./pages/BooksPage').then((m) => ({ default: m.BooksPage }))),
  '/kullanim': lazy(() => import('./pages/UsagePage').then((m) => ({ default: m.UsagePage }))),
  '/calisma': lazy(() => import('./pages/WorkPage').then((m) => ({ default: m.WorkPage }))),
};

/** Wrapped sunumu (8.3/7.2): kabuğun dışında tam ekran; kendi parçası ve stili tembel yüklenir. */
const WrappedPage = lazy(() => import('./pages/wrapped/WrappedPage').then((m) => ({ default: m.WrappedPage })));
const WrappedIndex = lazy(() => import('./pages/wrapped/WrappedPage').then((m) => ({ default: m.WrappedIndex })));

function WrappedFallback() {
  return <div className="k-wrapped-fallback" aria-busy="true" aria-label={L('Yükleniyor', 'Loading')} />;
}

/** Sayfa parçası inerken gösterilen yedek (mevcut Skeleton stili). */
function PageFallback() {
  return (
    <div className="k-page" aria-busy="true" aria-label={L('Yükleniyor', 'Loading')}>
      <Skeleton variant="block" height={220} />
      <div className="k-grid-stats">
        {[0, 1, 2].map((i) => <Skeleton key={i} variant="block" height={128} />)}
      </div>
    </div>
  );
}

export function App() {
  return (
    <Routes>
      <Route path="wrapped" element={<Suspense fallback={<WrappedFallback />}><WrappedIndex /></Suspense>} />
      <Route path="wrapped/:year" element={<Suspense fallback={<WrappedFallback />}><WrappedPage /></Suspense>} />
      <Route element={<Shell />}>
        {NAV.map((n) => {
          const Page = PAGES[n.path] ?? Placeholder;
          const el = <Suspense fallback={<PageFallback />}><Page /></Suspense>;
          return n.path === '/' ? <Route key="index" index element={el} /> : <Route key={n.path} path={n.path.slice(1)} element={el} />;
        })}
        <Route path="*" element={<NotFound />} />
      </Route>
    </Routes>
  );
}
