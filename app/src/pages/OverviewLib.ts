// Genel bakış, Keşif ve Özetler sayfalarının ortak saf yardımcıları (React'siz; testli).
import type { StatsSummary, Totals, UsageSeconds, WatchTotal } from '../api/types';
import { formatDuration, formatNumber } from '../lib/format';
import { dayLabel, parsePeriod, periodLabel } from '../lib/period';
import type { Metric } from '../lib/series';
import type { SourceKey } from '../lib/sources';
import { isEn, L, plural } from '../lib/i18n';

/** Türkçe bulunma eki ("-da/-de/-ta/-te") için sayının okunuşuna bakar: 2026 → "da" (altı), 2027 → "de" (yedi). */
export function locativeSuffix(n: number): string {
  const last2 = Math.abs(n) % 100;
  const last = last2 % 10;
  if (last === 0) {
    // Onlar basamağı okunuşu: on, yirmi, otuz, kırk, elli, altmış, yetmiş, seksen, doksan; 00 → yüz/bin
    const tens = last2 / 10;
    return ({ 0: 'de', 1: 'da', 2: 'de', 3: 'da', 4: 'ta', 5: 'de', 6: 'ta', 7: 'te', 8: 'de', 9: 'da' } as Record<number, string>)[tens] ?? 'de';
  }
  return ({ 1: 'de', 2: 'de', 3: 'te', 4: 'te', 5: 'te', 6: 'da', 7: 'de', 8: 'de', 9: 'da' } as Record<number, string>)[last] ?? 'de';
}

/**
 * Cümle başı: "Kasım 2026'da", "2026'da", "47. haftada", "19 Kasım 2026 Perşembe günü".
 * EN: "In November 2026", "In 2026", "In week 47", "On Thursday, November 19, 2026".
 */
export function periodPhrase(key: string): string {
  const p = parsePeriod(key);
  if (!p) return key;
  if (isEn()) {
    if (p.kind === 'week') return `In week ${Number(key.slice(-2))}`;
    return p.kind === 'day' ? `On ${dayLabel(p.start, true)}` : `In ${periodLabel(key)}`;
  }
  switch (p.kind) {
    case 'year': {
      const y = p.start.getUTCFullYear();
      return `${y}'${locativeSuffix(y)}`;
    }
    case 'month': {
      const y = p.start.getUTCFullYear();
      return `${periodLabel(key)}'${locativeSuffix(y)}`;
    }
    case 'week':
      return `${Number(key.slice(-2))}. haftada`;
    case 'day':
      return `${dayLabel(p.start, true)} günü`;
  }
}

export interface SentencePart {
  source: SourceKey;
  /** Kaynak renginde vurgulanan sayı/süre. */
  num: string;
  /** Sayının ham değeri ve biçimleyicisi (yükleniş animasyonu için; `fmt(value) === num`). */
  value: number;
  fmt: (n: number | null | undefined) => string;
  /** Sayıdan önce gelen parça (EN fiili: "watched"); Türkçede boş. */
  pre: string;
  /** Sayıdan sonra gelen yüklem parçası (başında boşluk yok; EN'de boş olabilir). */
  rest: string;
  /** Özet kapağında sayının altındaki kısa etiket. */
  fact: string;
}

const pos = (n: number | null | undefined): n is number => typeof n === 'number' && n > 0;

/** `tr`: Türkçe yüklem (sayıdan sonra). `en`: [fiil, sayıdan sonraki ek, kapak etiketi]. */
const part = (source: SourceKey, value: number, fmt: SentencePart['fmt'], tr: string, en: [string, string, string]): SentencePart =>
  isEn()
    ? { source, num: fmt(value), value, fmt, pre: en[0], rest: en[1], fact: en[2] }
    : { source, num: fmt(value), value, fmt, pre: '', rest: tr, fact: tr };

/** "a", "a ve b", "a, b ve c" (EN "a, b and c"). */
export function joinList(items: string[]): string {
  return items.length <= 1 ? (items[0] ?? '') : `${items.slice(0, -1).join(', ')} ${L('ve', 'and')} ${items.at(-1)}`;
}

/** Sayı + birim (EN'de tekil/çoğul). */
const unit = (v: number, tr: string, one: string, many: string) => `${formatNumber(v)} ${L(tr, plural(v, one, many))}`;

/** İzlemenin film / bölüm / diğer parçaları (sıfır olanlar düşer); `scale` ara karede orantılı sayar. */
export function watchBreakdown(w: WatchTotal | undefined, scale = 1): string[] {
  if (!w) return [];
  const n = (v: number | undefined) => Math.round((v ?? 0) * scale);
  const films = w.movies?.distinct_count ?? w.movies?.count ?? 0;
  const out: string[] = [];
  if ((w.movies?.count ?? 0) > 0) out.push(unit(n(films), 'film', 'movie', 'movies'));
  if ((w.shows_count ?? 0) > 0) out.push(unit(n(w.shows_count), 'dizi', 'show', 'shows'));
  if ((w.episodes?.count ?? 0) > 0) out.push(unit(n(w.episodes?.count), 'bölüm', 'episode', 'episodes'));
  if ((w.other?.count ?? 0) > 0) {
    out.push(out.length ? unit(n(w.other?.count), 'başka içerik', 'other', 'other') : unit(n(w.other?.count), 'içerik', 'title', 'titles'));
  }
  return out;
}

/** Cümledeki izleme ifadesi: "2 film, 1 dizi ve 5 bölüm"; kırılım yoksa "7 içerik". */
export function watchPhrase(w: WatchTotal | undefined, value?: number | null): string {
  const total = w?.count ?? 0;
  const v = value ?? total;
  const parts = watchBreakdown(w, total > 0 ? v / total : 0);
  return parts.length ? joinList(parts) : unit(Math.round(v), 'içerik', 'title', 'titles');
}

/** İzleme KPI kartının alt satırı: "2 film · 1 dizi · 5 bölüm · 12 sa". */
export function watchHint(w: WatchTotal | undefined): string {
  const parts = watchBreakdown(w);
  if (w?.duration_s) parts.push(formatDuration(w.duration_s));
  return parts.length ? parts.join(' · ') : L('izleme', 'watching');
}

/** Yalnız verisi olan kaynaklar için dönem cümlesinin parçaları. */
export function sentenceParts(totals: Totals, usage: UsageSeconds): SentencePart[] {
  const out: SentencePart[] = [];
  const listen = totals.listen;
  if (pos(listen?.duration_s)) out.push(part('music', listen.duration_s, formatDuration, 'müzik dinledin', ['listened to', 'of music', 'of music']));
  else if (pos(listen?.count)) out.push(part('music', listen.count, (n) => unit(n ?? 0, 'parça', 'track', 'tracks'), 'dinledin', ['listened to', '', 'listened']));
  if (pos(totals.watch?.count)) { const w = totals.watch; out.push(part('watch', w.count, (n) => watchPhrase(w, n), 'izledin', ['watched', '', 'watched'])); }
  const game = totals.game;
  if (pos(game?.duration_s)) out.push(part('games', game.duration_s, formatDuration, 'oyun oynadın', ['played', 'of games', 'of gaming']));
  else if (pos(game?.count)) out.push(part('games', game.count, (n) => unit(n ?? 0, 'oyun oturumu', 'gaming session', 'gaming sessions'), 'yaptın', ['had', '', 'played']));
  if (pos(totals.read?.count)) out.push(part('books', totals.read.count, (n) => unit(n ?? 0, 'kitap', 'book', 'books'), 'bitirdin', ['finished', '', 'finished']));
  if (pos(totals.work?.duration_s)) out.push(part('work', totals.work.duration_s, formatDuration, 'çalıştın', ['worked', '', 'of work']));
  if (pos(usage.app)) out.push(part('usage', usage.app, formatDuration, 'ekran başında geçirdin', ['spent', 'at the screen', 'of screen time']));
  return out;
}

/** Hiçbir kaynakta veri yok mu? */
export function isEmptySummary(s: Pick<StatsSummary, 'totals' | 'usage'>): boolean {
  return sentenceParts(s.totals, s.usage).length === 0 && !pos(s.totals.listen?.count) && !pos(s.totals.work?.count);
}

/** Etkinlik seçici: ısı haritası, ritim ve seri grafikleri için ölçüt. */
export type ActivityKey = 'all' | SourceKey;

const act = (tr: string, en: string, metric: Metric[]) => ({ get label() { return L(tr, en); }, metric });

/** `label` getter'dır: okunduğu anda geçerli dilde döner. */
export const ACTIVITY: Record<ActivityKey, { label: string; metric: Metric[] }> = {
  all: act('Hepsi', 'All', [
      { kind: 'seconds', key: 'listen' }, { kind: 'seconds', key: 'watch' }, { kind: 'seconds', key: 'game' },
      { kind: 'seconds', key: 'read' }, { kind: 'seconds', key: 'work' },
  ]),
  music: act('Müzik', 'Music', [{ kind: 'seconds', key: 'listen' }]),
  watch: act('İzleme', 'Watching', [{ kind: 'seconds', key: 'watch' }]),
  games: act('Oyun', 'Games', [{ kind: 'seconds', key: 'game' }]),
  books: act('Kitap', 'Books', [{ kind: 'seconds', key: 'read' }]),
  usage: act('Ekran', 'Screen', [{ kind: 'seconds', key: 'app' }]),
  work: act('Çalışma', 'Work', [{ kind: 'seconds', key: 'work' }]),
};

export const ACTIVITY_KEYS = Object.keys(ACTIVITY) as ActivityKey[];

/** "Hepsi" seçiliyse kaynak rengi yok (vurgu rengi), aksi halde kaynağın rengi. */
export const activitySource = (k: ActivityKey): SourceKey | undefined => (k === 'all' ? undefined : k);

/** Sıradaki rütbe etiketi: 1 → "01". */
export const rankLabel = (i: number) => String(i + 1).padStart(2, '0');

/** "S01E02" */
export function episodeCode(season: number | null | undefined, episode: number | null | undefined): string {
  const p = (n: number) => String(n).padStart(2, '0');
  if (season == null && episode == null) return '';
  return `S${p(season ?? 0)}E${p(episode ?? 0)}`;
}
