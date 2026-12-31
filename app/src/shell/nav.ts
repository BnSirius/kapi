import { Compass, LayoutDashboard, MessageSquareQuote, ScrollText, Search, Server, type LucideIcon } from 'lucide-react';
import type { PeriodKind } from '../lib/period';
import { SOURCES, type SourceKey } from '../lib/sources';
import { L } from '../lib/i18n';
import { useInstanceRole } from '../api/hooks';

export interface NavItem {
  path: string;
  label: string;
  icon: LucideIcon;
  source?: SourceKey;
  group?: 'primary' | 'library' | 'telemetry';
  /** Üst çubukta dönem seçici gösterilsin mi? */
  period: boolean;
  /** Sayfa için kısa açıklama (yer tutucu ve üst çubuk için). */
  blurb: string;
  /**
   * Sayfanın gösterdiği dönem türleri (yoksa hepsi). Genel bakış ay özetidir (gün/hafta/ay), Yıl özeti yalnız yıl;
   * URL'deki dönem başka türdeyse sayfa onu kendi türüne çevirir.
   */
  kinds?: readonly PeriodKind[];
}

// `label`/`blurb` getter'dır: okunduğu anda geçerli dilde döner.
const src = (k: SourceKey, group: 'library' | 'telemetry', tr: string, en: string): NavItem => ({
  path: SOURCES[k].path, get label() { return SOURCES[k].label; }, icon: SOURCES[k].icon, source: k, group, period: true, get blurb() { return L(tr, en); },
});

/** Menü sırası. Yeni sayfa: buraya satır ekle ve `App.tsx`'te rota tanımla. */
export const NAV: readonly NavItem[] = [
  { path: '/', group: 'primary', get label() { return L('Genel bakış', 'Overview'); }, icon: LayoutDashboard, period: true, kinds: ['day', 'week', 'month'], get blurb() { return L('Ayın (ya da günün, haftanın) tüm kaynaklardan özeti.', 'Your month (or day, week) across all sources.'); } },
  { path: '/kesif', group: 'primary', get label() { return L('Keşif', 'Discover'); }, icon: Compass, period: false, get blurb() { return L('Devam et, takvim ve öneriler.', 'Continue watching, calendar and picks.'); } },
  { path: '/incelemeler', group: 'primary', get label() { return L('İncelemeler', 'Reviews'); }, icon: MessageSquareQuote, period: false, get blurb() { return L('Dizi, film, oyun ve kitap incelemelerin ve puanların.', 'Your show, movie, game and book reviews and ratings.'); } },
  { path: '/ara', group: 'primary', get label() { return L('Ara', 'Search'); }, icon: Search, period: false, get blurb() { return L('Katalogda ve incelemelerde ara.', 'Search across your catalog and reviews.'); } },
  src('music', 'library', 'Dinlediklerin: sanatçılar, parçalar, albümler.', 'What you listened to: artists, tracks, albums.'),
  src('watch', 'library', 'Film ve dizi izleme geçmişin.', 'Your movie and TV history.'),
  src('games', 'library', 'Oyun süreleri ve başarımlar.', 'Play time and achievements.'),
  src('books', 'library', 'Bitirdiğin kitaplar.', 'Books you finished.'),
  src('usage', 'telemetry', 'Uygulama ve site kullanımı.', 'App and website usage.'),
  src('work', 'telemetry', 'Görevler ve projelerde çalışma süresi.', 'Time spent on tasks and projects.'),
  { path: '/ozetler', group: 'telemetry', get label() { return L('Yıl özeti', 'Year in review'); }, icon: ScrollText, period: true, kinds: ['year'], get blurb() { return L('Yılın hikâyesi ve Wrapped sunumu.', 'Your year’s story and Wrapped.'); } },
  { path: '/vds', group: 'telemetry', get label() { return L('VDS', 'Server'); }, icon: Server, period: false, get blurb() { return L('Bu bilgisayarı VDS’ine bağla, veriyi nasıl göreceğini seç.', 'Connect this computer to your server and choose how you see your data.'); } },
];

/** Sunucu rolünde gizlenen yollar (saklanan veri ve bağlı bilgisayarlar yalnız panelde). */
export const SERVER_HIDDEN_PATHS: readonly string[] = ['/vds'];

/** Geçerli role göre menü: rol bilinmezken ya da masaüstünde tamamı; sunucuda VDS yok. */
export function useNavItems(): readonly NavItem[] {
  const { role } = useInstanceRole();
  return role === 'server' ? NAV.filter((n) => !SERVER_HIDDEN_PATHS.includes(n.path)) : NAV;
}

/** Mobil alt çubukta görünenler; kalanlar "Daha" menüsüne düşer. */
export const TAB_PATHS = ['/', '/muzik', '/izleme', '/oyunlar'] as const;

export function findNav(pathname: string): NavItem | undefined {
  const clean = pathname.length > 1 ? pathname.replace(/\/+$/, '') : pathname;
  return NAV.find((n) => n.path === clean);
}
