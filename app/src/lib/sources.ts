import { BookOpen, Clapperboard, Gamepad2, ListChecks, Monitor, Music, type LucideIcon } from 'lucide-react';
import { L } from '../lib/i18n';

export type SourceKey = 'music' | 'watch' | 'games' | 'books' | 'usage' | 'work';

export interface SourceMeta {
  key: SourceKey;
  label: string;
  path: string;
  icon: LucideIcon;
  /** `/v1/stats/detail/{section}` bölümü (anahtarla aynı). */
  section: SourceKey;
  /** `totals` içindeki anahtar (usage için yok). */
  totalKey: 'listen' | 'watch' | 'read' | 'game' | 'work' | null;
  /** Birincil birim etiketi ("dinleme", "izleme" …). */
  countLabel: string;
  /** Kaynağın servis adı. */
  provider: string;
}

type Base = Omit<SourceMeta, 'label' | 'countLabel'>;
/** `label`/`countLabel` getter'dır: okunduğu anda geçerli dilde döner. */
const meta = (b: Base, label: [string, string], count: [string, string]): SourceMeta => ({
  ...b,
  get label() { return L(...label); },
  get countLabel() { return L(...count); },
});

export const SOURCES: Record<SourceKey, SourceMeta> = {
  music: meta({ key: 'music', path: '/muzik', icon: Music, section: 'music', totalKey: 'listen', provider: 'Last.fm / ListenBrainz' }, ['Müzik', 'Music'], ['dinleme', 'plays']),
  watch: meta({ key: 'watch', path: '/izleme', icon: Clapperboard, section: 'watch', totalKey: 'watch', provider: 'Trakt' }, ['İzleme', 'Watching'], ['izleme', 'watches']),
  games: meta({ key: 'games', path: '/oyunlar', icon: Gamepad2, section: 'games', totalKey: 'game', provider: 'Steam' }, ['Oyunlar', 'Games'], ['oturum', 'sessions']),
  books: meta({ key: 'books', path: '/kitaplar', icon: BookOpen, section: 'books', totalKey: 'read', provider: 'Hardcover' }, ['Kitaplar', 'Books'], ['kitap', 'books']),
  usage: meta({ key: 'usage', path: '/kullanim', icon: Monitor, section: 'usage', totalKey: null, provider: 'ActivityWatch' }, ['Kullanım', 'Usage'], ['saat', 'hours']),
  work: meta({ key: 'work', path: '/calisma', icon: ListChecks, section: 'work', totalKey: 'work', provider: 'Super Productivity' }, ['Çalışma', 'Work'], ['görev', 'tasks']),
};

export const SOURCE_KEYS = Object.keys(SOURCES) as SourceKey[];
