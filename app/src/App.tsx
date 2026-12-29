import { lazy, Suspense } from 'react';
import { Navigate, Route, Routes } from 'react-router';
import { useInstanceRole, useSession } from './api/hooks';
import { Skeleton } from './components';
import { NotFound, Placeholder } from './pages/Placeholder';
import { NAV, SERVER_HIDDEN_PATHS } from './shell/nav';
import { Shell } from './shell/Shell';
import { L } from './lib/i18n';

/**
 * Rotalar. Yeni sayfa: `pages/` altında bileşeni yaz, aşağıdaki haritaya `path → bileşen` ekle
 * (menü satırı `shell/nav.ts`'te). Haritada olmayan menü yolları yer tutucuyu gösterir.
 */
const PAGES: Record<string, React.ComponentType> = {
  '/': lazy(() => import('./pages/Overview').then((m) => ({ default: m.Overview }))),
  '/kesif': lazy(() => import('./pages/Discover').then((m) => ({ default: m.Discover }))),
  '/incelemeler': lazy(() => import('./pages/ReviewsPage').then((m) => ({ default: m.ReviewsPage }))),
  '/ara': lazy(() => import('./pages/SearchPage').then((m) => ({ default: m.SearchPage }))),
  '/ozetler': lazy(() => import('./pages/Summaries').then((m) => ({ default: m.Summaries }))),
  '/muzik': lazy(() => import('./pages/MusicPage').then((m) => ({ default: m.MusicPage }))),
  '/izleme': lazy(() => import('./pages/WatchPage').then((m) => ({ default: m.WatchPage }))),
  '/oyunlar': lazy(() => import('./pages/GamesPage').then((m) => ({ default: m.GamesPage }))),
  '/kitaplar': lazy(() => import('./pages/BooksPage').then((m) => ({ default: m.BooksPage }))),
  '/kullanim': lazy(() => import('./pages/UsagePage').then((m) => ({ default: m.UsagePage }))),
  '/calisma': lazy(() => import('./pages/WorkPage').then((m) => ({ default: m.WorkPage }))),
  '/vds': lazy(() => import('./pages/vds/VdsPage').then((m) => ({ default: m.VdsPage }))),
};

/** Wrapped sunumu (8.3/7.2): kabuğun dışında tam ekran; kendi parçası ve stili tembel yüklenir. */
const WrappedPage = lazy(() => import('./pages/wrapped/WrappedPage').then((m) => ({ default: m.WrappedPage })));
const WrappedIndex = lazy(() => import('./pages/wrapped/WrappedPage').then((m) => ({ default: m.WrappedIndex })));

/** İlk açılış sihirbazı (7.4b, `/app/kurulum`) ve mevcut kasa için cihaz anahtarı onarımı (7.4d): kabuğun dışında, tembel parça + kendi CSS'i. */
const SetupPage = lazy(() => import('./pages/setup/SetupPage').then((m) => ({ default: m.SetupPage })));
const RepairPage = lazy(() => import('./pages/setup/Repair').then((m) => ({ default: m.Repair })));
const MediaDetailPage = lazy(() => import('./pages/MediaDetailPage').then((m) => ({ default: m.MediaDetailPage })));
const CatalogItemPage = lazy(() => import('./pages/CatalogItemPage').then((m) => ({ default: m.CatalogItemPage })));

/**
 * Kabuğun bekçisi: oturum türü `setup` ise (pencere kurulum oturumuyla açıldı) normal sayfalar çalışmaz (yönetim dışı uçlar
 * 403 verir); sihirbaza yönlendirir. Oturum bilgisi gelene kadar ya da alınamazsa kabuk olduğu gibi gösterilir.
 */
function ShellGuard() {
  const session = useSession();
  if (session.data?.kind === 'setup') return <Navigate to="/kurulum" replace />;
  return <Shell />;
}

/** Sunucu rolünde gizli sayfalar: rol gelene dek yedek, sunucuysa ana sayfaya yönlenir (Ö12-1). */
function RoleGate({ path, children }: { path: string; children: React.ReactNode }) {
  const { role, loading } = useInstanceRole();
  if (!SERVER_HIDDEN_PATHS.includes(path)) return <>{children}</>;
  if (role === 'server') return <Navigate to="/" replace />;
  if (loading && role === undefined) return <PageFallback />;
  return <>{children}</>;
}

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
      <Route path="kurulum" element={<Suspense fallback={<WrappedFallback />}><SetupPage /></Suspense>} />
      <Route path="kurulum/onarim" element={<Suspense fallback={<WrappedFallback />}><RepairPage /></Suspense>} />
      <Route element={<ShellGuard />}>
        {NAV.map((n) => {
          const Page = PAGES[n.path] ?? Placeholder;
          const el = <RoleGate path={n.path}><Suspense fallback={<PageFallback />}><Page /></Suspense></RoleGate>;
          return n.path === '/' ? <Route key="index" index element={el} /> : <Route key={n.path} path={n.path.slice(1)} element={el} />;
        })}
        <Route path="medya/:eventId" element={<Suspense fallback={<PageFallback />}><MediaDetailPage /></Suspense>} />
        <Route path="katalog/:id" element={<Suspense fallback={<PageFallback />}><CatalogItemPage /></Suspense>} />
        <Route path="*" element={<NotFound />} />
      </Route>
    </Routes>
  );
}
