// Wrapped sunumunun saf modeli: `/v1/wrapped/{year}` belgesinden kart (slayt) listesi ve paylaşım görseli özeti.
// React'siz ve testli. Kurallar docs/WRAPPED.md "Ön yüz için özet": null bölüm gösterilmez, sıfır sayılı bölüm
// atlanır, süre bilinmiyorsa (null) yazılmaz, tahmini değerler işaretlenir, kısmi yıl "… kadar" der.
import type { RankingRow, Total, Wrapped, WrappedMusic } from '../../api/types';
import type { PosterRatio } from '../../components/Poster';
import { formatDecimal, formatDuration, formatNumber, formatPercent } from '../../lib/format';
import { isEn, L, plural } from '../../lib/i18n';
import { dayMonthLabel, monthName, parseDayKey } from '../../lib/period';
import type { SourceKey } from '../../lib/sources';

export interface WrappedRow {
  name: string;
  /** "1.204 dinleme · 38 sa" (süre yalnız biliniyorsa). */
  meta: string;
  eventId?: string;
  /** Satırın süresinde tahmini oturum var (Steam). */
  estimated: boolean;
}

export interface WrappedList {
  title: string;
  ratio: PosterRatio;
  rows: WrappedRow[];
  /** Görsel yoksa (kullanım) liste yalnız metindir. */
  images: boolean;
  /** Listede gösterilmeyen satır sayısı ya da "daha fazla" bilgisi. */
  more?: string;
}

export interface WrappedFact { label: string; value: string }

export interface WrappedSlide {
  id: string;
  source?: SourceKey;
  eyebrow: string;
  /** Büyük sayı: CountUp ile sayılır; `format(value)` ekrandaki metindir. */
  big?: { value: number; format: (n: number | null | undefined) => string; unit: string };
  /** Büyük sayı yoksa başlık. */
  title?: string;
  lead?: string;
  facts: WrappedFact[];
  feature?: {
    label: string; row: WrappedRow; ratio: PosterRatio;
    /** Tahmin seçenekleri (karışık sırada, doğru cevap dahil); `rank` 1 tabanlı yıl sırasıdır. En az 2 seçenek. */
    choices?: Array<{ name: string; rank: number }>;
  };
  /** Öne çıkan önce kapalı gelir ("tahmin et"); ilk ileri hareketi onu açar (WRAPPED-CIKARIMLAR §2.4). */
  reveal?: boolean;
  lists: WrappedList[];
  /** Dürüstlük notları: tahmini süre, süresi bilinmeyen kayıtlar … */
  notes: string[];
}

/** Paylaşım görseline girenler; hepsi kartlarda da görünür (cihaz adı, hostname vb. hiç yoktur). */
export interface ShareSummary {
  year: number;
  partialNote: string | null;
  stats: Array<{ source: SourceKey; value: string; unit: string }>;
  tops: Array<{ source: SourceKey; label: string; name: string; eventId?: string; ratio: PosterRatio }>;
  /** Dinleyici tipi kartının etiketi ve adı (kart varsa). */
  persona: { label: string; name: string } | null;
}

export interface WrappedModel {
  year: number;
  slides: WrappedSlide[];
  /** Gösterilecek hiçbir bölüm yok (görünüm hepsini kapatmış ya da yıl boş). */
  empty: boolean;
  partialNote: string | null;
  share: ShareSummary;
}

// ---- biçim yardımcıları ------------------------------------------------------------------------

/** Ayın Türkçe yönelme eki: "Kasım'a", "Eylül'e". */
const MONTH_DATIVE = ['a', 'a', 'a', 'a', 'a', 'a', 'a', 'a', 'e', 'e', 'a', 'a'];

/** `through` anının kasa saat dilimindeki günü ve ayı (ay 0 tabanlı). Saat dilimi tanınmazsa UTC. */
export function localDayMonth(ts: string, timeZone: string): { day: number; month: number } {
  const d = new Date(ts);
  const read = (tz: string) => {
    const parts = new Intl.DateTimeFormat('en-US', { timeZone: tz, day: 'numeric', month: 'numeric' }).formatToParts(d);
    const n = (t: string) => Number(parts.find((p) => p.type === t)?.value);
    return { day: n('day'), month: n('month') - 1 };
  };
  try {
    return read(timeZone);
  } catch {
    return read('UTC');
  }
}

/** Kısmi yıl notu: TR "Yıl sürüyor: 24 Kasım'a kadar", EN "Year in progress: through November 24". */
export function partialNote(w: Pick<Wrapped, 'partial' | 'through' | 'period'>): string | null {
  if (!w.partial) return null;
  if (!w.through) return L('Yıl sürüyor: şimdiye kadar', 'Year in progress: so far');
  const { day, month } = localDayMonth(w.through, w.period.timezone);
  return isEn()
    ? `Year in progress: through ${monthName(month)} ${day}`
    : `Yıl sürüyor: ${day} ${monthName(month)}'${MONTH_DATIVE[month]} kadar`;
}

const unitText = (n: number, tr: string, one: string, many: string) => L(tr, plural(n, one, many));

function rowOf(r: RankingRow, tr: string, one: string, many: string): WrappedRow {
  const parts = [`${formatNumber(r.count)} ${unitText(r.count, tr, one, many)}`];
  // Süre yalnız kaynak veriyorsa: null ya da 0 yazılmaz (uydurulmaz).
  if (typeof r.seconds === 'number' && r.seconds > 0) parts.push(`${r.estimated_count > 0 ? '≈ ' : ''}${formatDuration(r.seconds)}`);
  return { name: r.name, meta: parts.join(' · '), eventId: r.image_event, estimated: r.estimated_count > 0 && typeof r.seconds === 'number' && r.seconds > 0 };
}

/** Süre metni; bilinmiyorsa null. Tahmini oturum varsa başına "≈". */
function durationOf(t: Total): string | null {
  if (t.duration_s === null || t.duration_known_count === 0) return null;
  return `${t.estimated_count > 0 ? '≈ ' : ''}${formatDuration(t.duration_s)}`;
}

/** Süre bir kısmı için biliniyorsa not: "Süre 4 izlemeden 3'ü için biliniyor." */
function knownNote(t: Total, tr: string, enMany: string): string | null {
  if (t.duration_s === null || t.duration_known_count === 0 || t.duration_known_count >= t.count) return null;
  return L(`Süre ${formatNumber(t.count)} ${tr} içinden ${formatNumber(t.duration_known_count)} tanesi için biliniyor.`, `Duration is known for ${formatNumber(t.duration_known_count)} of ${formatNumber(t.count)} ${enMany}.`);
}

function estimatedNote(t: Total): string | null {
  if (t.estimated_count <= 0 || t.duration_s === null) return null;
  return L(`≈ ${formatNumber(t.estimated_count)} oturumun süresi tahminidir.`, `≈ ${formatNumber(t.estimated_count)} ${plural(t.estimated_count, 'session is', 'sessions are')} estimated.`);
}

/** Büyük sayı için kısa süre: 10 saatten uzunsa yalnız saat ("331 sa"), değilse "4 sa 20 dk". */
export function bigDuration(n: number | null | undefined): string {
  if (typeof n !== 'number' || !Number.isFinite(n)) return formatDuration(n);
  return n >= 36_000 ? `${formatNumber(Math.round(n / 3600))} ${L('sa', 'h')}` : formatDuration(n);
}

/** Bir günü aşan süre için insani ölçek: "≈ 13,8 gün" (WRAPPED-CIKARIMLAR §2.3). */
export function dayFact(seconds: number | null | undefined): WrappedFact | null {
  if (typeof seconds !== 'number' || seconds < 86_400) return null;
  return { label: L('Gün olarak', 'In days'), value: `≈ ${formatDecimal(seconds / 86_400)} ${L('gün', plural(seconds / 86_400, 'day', 'days'))}` };
}

export type PersonaKind = 'explorer' | 'loyal' | 'wanderer' | 'balanced';

/** Eşikler kartta da yazılır (kara kutu yok). */
export const PERSONA_RULE = { explore: 0.4, loyal: 0.25, wanderFocus: 0.12, wanderArtists: 15 };

/**
 * Dinleyici tipi: iki ölçülebilir eksenden. Keşif = bu yıl ilk kez dinlenen sanatçı oranı
 * (`new_artists / distinct_artists`); odak = dinlemelerin ilk sanatçıya düşen payı. En az 2 sanatçı gerekir.
 */
export function personaOf(m: WrappedMusic): { kind: PersonaKind; explore: number; focus: number } | null {
  const top = m.top_artists[0];
  if (!top || m.distinct_artists < 2 || m.total.count <= 0) return null;
  const explore = m.new_artists / m.distinct_artists;
  const focus = top.count / m.total.count;
  const kind: PersonaKind = explore >= PERSONA_RULE.explore ? 'explorer'
    : focus >= PERSONA_RULE.loyal ? 'loyal'
      : focus < PERSONA_RULE.wanderFocus && m.distinct_artists >= PERSONA_RULE.wanderArtists ? 'wanderer'
        : 'balanced';
  return { kind, explore, focus };
}

const PERSONA_TEXT: Record<PersonaKind, { name: [string, string]; lead: [string, string] }> = {
  explorer: { name: ['Kaşif', 'Explorer'], lead: ['Yılın büyük kısmında yeni seslerin peşindeydin.', 'You spent the year chasing new sounds.'] },
  loyal: { name: ['Sadık', 'Loyal'], lead: ['Sevdiğine bağlı kaldın; bir sanatçı yılına damgasını vurdu.', 'You stuck with what you love; one artist defined your year.'] },
  wanderer: { name: ['Gezgin', 'Wanderer'], lead: ['Tek bir isme takılmadan geniş bir yelpazede dolaştın.', 'You roamed widely without settling on one name.'] },
  balanced: { name: ['Dengeli', 'Balanced'], lead: ['Tanıdık olanla yeniyi dengeledin.', 'You balanced the familiar with the new.'] },
};

function personaSlide(m: WrappedMusic): WrappedSlide | null {
  const p = personaOf(m);
  if (!p) return null;
  const t = PERSONA_TEXT[p.kind];
  const r = PERSONA_RULE;
  return {
    id: 'music-persona', source: 'music', eyebrow: L('Dinleyici tipin', 'Your listener type'),
    title: L(...t.name), lead: L(...t.lead),
    facts: [
      { label: L('Yeni sanatçı oranı', 'New artists'), value: `${formatPercent(p.explore * 100)} · ${formatNumber(m.new_artists)} / ${formatNumber(m.distinct_artists)}` },
      { label: L('İlk sanatçının payı', 'Top artist share'), value: `${formatPercent(p.focus * 100)} · ${m.top_artists[0]!.name}` },
    ],
    lists: [],
    notes: [L(
      `Nasıl belirlendi: yeni sanatçı oranı ${formatPercent(r.explore * 100)} ve üstüyse Kaşif; değilse ilk sanatçının payı ${formatPercent(r.loyal * 100)} ve üstüyse Sadık; ${formatPercent(r.wanderFocus * 100)} altında ve en az ${r.wanderArtists} sanatçıysa Gezgin; kalanı Dengeli.`,
      `How: new-artist share of ${formatPercent(r.explore * 100)} or more is Explorer; otherwise a top-artist share of ${formatPercent(r.loyal * 100)} or more is Loyal; under ${formatPercent(r.wanderFocus * 100)} with at least ${r.wanderArtists} artists is Wanderer; the rest is Balanced.`,
    )],
  };
}

/** Sıralamanın ilk 4 adından karışık (yıla göre sabit) tahmin seçenekleri; 2'den az ad varsa yok. */
export function choicesOf(rows: RankingRow[], seed: number): Array<{ name: string; rank: number }> | undefined {
  const opts = rows.slice(0, 4).map((r, i) => ({ name: r.name, rank: i + 1 }));
  if (opts.length < 2) return undefined;
  let h = 2166136261 ^ seed;
  const rnd = () => {
    h = Math.imul(h ^ (h >>> 15), 2246822507);
    h = Math.imul(h ^ (h >>> 13), 3266489909);
    return ((h ^= h >>> 16) >>> 0) / 4294967296;
  };
  for (let i = opts.length - 1; i > 0; i--) {
    const j = Math.floor(rnd() * (i + 1));
    [opts[i], opts[j]] = [opts[j]!, opts[i]!];
  }
  // Doğru cevap hiçbir yıl en başta durmasın (ilk düğmeye basmak "bildin" olmasın).
  if (opts[0]!.rank === 1) [opts[0], opts[1]] = [opts[1]!, opts[0]!];
  return opts;
}

const compact = <T,>(xs: Array<T | null | undefined | false | ''>): T[] => xs.filter(Boolean) as T[];

// ---- bölümler -----------------------------------------------------------------------------------

function musicSlides(w: Wrapped): WrappedSlide[] {
  const m = w.music;
  if (!m || m.total.count === 0) return [];
  const out: WrappedSlide[] = [];
  const dur = durationOf(m.total);
  const topArtist = m.top_artists[0];
  const lead = m.distinct_artists > 0
    ? (m.new_artists > 0
      ? L(`${formatNumber(m.distinct_artists)} farklı sanatçı; ${formatNumber(m.new_artists)} tanesini ilk kez bu yıl dinledin.`,
        `${formatNumber(m.distinct_artists)} different ${plural(m.distinct_artists, 'artist', 'artists')}; ${formatNumber(m.new_artists)} of them new to you this year.`)
      : L(`${formatNumber(m.distinct_artists)} farklı sanatçı.`, `${formatNumber(m.distinct_artists)} different ${plural(m.distinct_artists, 'artist', 'artists')}.`))
    : undefined;
  out.push({
    id: 'music', source: 'music', eyebrow: L('Müzik', 'Music'),
    big: { value: m.total.count, format: formatNumber, unit: unitText(m.total.count, 'dinleme', 'play', 'plays') },
    lead,
    facts: compact<WrappedFact>([dur && { label: L('Süre', 'Time'), value: dur }]),
    feature: topArtist ? { label: L('Yılın sanatçısı', 'Artist of the year'), row: rowOf(topArtist, 'dinleme', 'play', 'plays'), ratio: '1:1', choices: choicesOf(m.top_artists, w.year) } : undefined,
    reveal: !!topArtist,
    lists: [],
    notes: compact([knownNote(m.total, 'dinleme', 'plays')]),
  });
  const lists = compact<WrappedList>([
    m.top_tracks.length > 0 && { title: L('En çok dinlediğin parçalar', 'Top tracks'), ratio: '1:1', images: true, rows: m.top_tracks.map((r) => rowOf(r, 'dinleme', 'play', 'plays')) },
    m.top_albums.length > 0 && { title: L('Albümler', 'Albums'), ratio: '1:1', images: true, rows: m.top_albums.slice(0, 3).map((r) => rowOf(r, 'dinleme', 'play', 'plays')) },
  ]);
  if (lists.length > 0) out.push({ id: 'music-top', source: 'music', eyebrow: L('Müzik', 'Music'), title: L('Yılın parçaları', 'Your songs of the year'), facts: [], lists, notes: [] });
  const persona = personaSlide(m);
  if (persona) out.push(persona);
  const facts = compact<WrappedFact>([
    m.busiest_month && { label: L('En yoğun ay', 'Busiest month'), value: `${monthName(Number(m.busiest_month.month.slice(5, 7)) - 1)} · ${formatNumber(m.busiest_month.count)} ${unitText(m.busiest_month.count, 'dinleme', 'play', 'plays')}` },
    m.busiest_day && parseDayKey(m.busiest_day.date) && { label: L('En yoğun gün', 'Busiest day'), value: `${dayMonthLabel(parseDayKey(m.busiest_day.date)!, true)} · ${formatNumber(m.busiest_day.count)} ${unitText(m.busiest_day.count, 'dinleme', 'play', 'plays')}` },
  ]);
  const s = m.longest_streak;
  const sStart = s && parseDayKey(s.start);
  const sEnd = s && parseDayKey(s.end);
  if (facts.length > 0 || s) {
    out.push({
      id: 'music-rhythm', source: 'music', eyebrow: L('Müzik ritmin', 'Your music rhythm'),
      big: s ? { value: s.days, format: formatNumber, unit: L('gün üst üste', plural(s.days, 'day in a row', 'days in a row')) } : undefined,
      title: s ? undefined : L('Yılın en yoğun anları', 'Your busiest moments'),
      lead: s && sStart && sEnd ? L(`En uzun serin: ${dayMonthLabel(sStart)} – ${dayMonthLabel(sEnd)}, her gün en az bir dinleme.`, `Longest streak: ${dayMonthLabel(sStart)} – ${dayMonthLabel(sEnd)}, at least one play every day.`) : undefined,
      facts, lists: [], notes: [],
    });
  }
  return out;
}

function watchSlides(w: Wrapped): WrappedSlide[] {
  const x = w.watch;
  if (!x || x.total.count === 0) return [];
  const t = x.total;
  const bits = compact([
    t.movies.count > 0 && L(`${formatNumber(t.movies.count)} film`, `${formatNumber(t.movies.count)} ${plural(t.movies.count, 'movie', 'movies')}`),
    t.episodes.count > 0 && L(`${formatNumber(t.episodes.count)} bölüm`, `${formatNumber(t.episodes.count)} ${plural(t.episodes.count, 'episode', 'episodes')}`),
    t.shows_count > 0 && L(`${formatNumber(t.shows_count)} dizi`, `${formatNumber(t.shows_count)} ${plural(t.shows_count, 'show', 'shows')}`),
  ]);
  const dur = durationOf(t);
  const first = x.top_shows[0] ?? x.top_movies[0];
  const firstIsShow = !!x.top_shows[0];
  const out: WrappedSlide[] = [{
    id: 'watch', source: 'watch', eyebrow: L('İzleme', 'Watching'),
    big: { value: t.count, format: formatNumber, unit: unitText(t.count, 'izleme', 'watch', 'watches') },
    lead: bits.length > 0 ? `${bits.join(', ')}.` : undefined,
    facts: compact<WrappedFact>([dur && { label: L('Ekran başında', 'Screen time'), value: dur }, dur && dayFact(t.duration_s)]),
    feature: first ? { label: firstIsShow ? L('Yılın dizisi', 'Show of the year') : L('Yılın filmi', 'Movie of the year'), row: rowOf(first, 'izleme', 'watch', 'watches'), ratio: '2:3', choices: choicesOf(firstIsShow ? x.top_shows : x.top_movies, w.year) } : undefined,
    lists: [],
    notes: compact([knownNote(t, 'izleme', 'watches')]),
  }];
  const lists = compact<WrappedList>([
    x.top_shows.length > 0 && { title: L('Diziler', 'Shows'), ratio: '2:3', images: true, rows: x.top_shows.map((r) => rowOf(r, 'izleme', 'watch', 'watches')) },
    x.top_movies.length > 0 && { title: L('Filmler', 'Movies'), ratio: '2:3', images: true, rows: x.top_movies.map((r) => rowOf(r, 'izleme', 'watch', 'watches')) },
  ]);
  if (lists.length > 0) out.push({ id: 'watch-top', source: 'watch', eyebrow: L('İzleme', 'Watching'), title: L('En çok izlediklerin', 'Most watched'), facts: [], lists, notes: [] });
  return out;
}

const BOOKS_SHOWN = 6;

function bookSlides(w: Wrapped): WrappedSlide[] {
  const b = w.books;
  if (!b || b.total.count === 0) return [];
  const rows = b.books.slice(0, BOOKS_SHOWN).map((r) => ({ name: r.name, meta: '', eventId: r.image_event, estimated: false }));
  const hidden = b.books.length - rows.length;
  const more = hidden > 0 || b.truncated
    ? b.truncated ? L(`ve ${formatNumber(hidden)}+ kitap daha`, `and ${formatNumber(hidden)}+ more`) : L(`ve ${formatNumber(hidden)} kitap daha`, `and ${formatNumber(hidden)} more`)
    : undefined;
  return [{
    id: 'books', source: 'books', eyebrow: L('Kitaplar', 'Books'),
    big: { value: b.total.count, format: formatNumber, unit: L('kitap bitirdin', plural(b.total.count, 'book finished', 'books finished')) },
    facts: [],
    lists: rows.length > 0 ? [{ title: L('Bitirdiklerin', 'Finished'), ratio: '2:3', images: true, rows, more }] : [],
    notes: [],
  }];
}

function gameSlides(w: Wrapped): WrappedSlide[] {
  const g = w.games;
  if (!g || (g.total.count === 0 && (g.achievements?.count ?? 0) === 0)) return [];
  const dur = durationOf(g.total);
  const sessions = `${formatNumber(g.total.count)} ${unitText(g.total.count, 'oturum', 'session', 'sessions')}`;
  const facts = compact<WrappedFact>([
    dur && { label: L('Oturum', 'Sessions'), value: sessions },
    g.achievements && g.achievements.count > 0 && { label: L('Başarım', 'Achievements'), value: formatNumber(g.achievements.count) },
    dur && dayFact(g.total.duration_s),
  ]);
  const top = g.top_games[0];
  return [{
    id: 'games', source: 'games', eyebrow: L('Oyunlar', 'Games'),
    // Süre biliniyorsa büyük sayı süredir; değilse oturum sayısı (süre uydurulmaz).
    big: dur && g.total.duration_s !== null
      ? { value: g.total.duration_s, format: (n) => `${g.total.estimated_count > 0 ? '≈ ' : ''}${bigDuration(n)}`, unit: L('oyun', 'played') }
      : { value: g.total.count, format: formatNumber, unit: unitText(g.total.count, 'oturum', 'session', 'sessions') },
    facts,
    feature: top ? { label: L('Yılın oyunu', 'Game of the year'), row: rowOf(top, 'oturum', 'session', 'sessions'), ratio: '16:9', choices: choicesOf(g.top_games, w.year) } : undefined,
    lists: g.top_games.length > 1 ? [{ title: L('En çok oynadıkların', 'Most played'), ratio: '16:9', images: true, rows: g.top_games.slice(1).map((r) => rowOf(r, 'oturum', 'session', 'sessions')) }] : [],
    notes: compact([estimatedNote(g.total), knownNote(g.total, 'oturum', 'sessions')]),
  }];
}

function usageSlides(w: Wrapped): WrappedSlide[] {
  const u = w.usage;
  if (!u || (u.app_seconds === 0 && u.top_apps.length === 0)) return [];
  return [{
    id: 'usage', source: 'usage', eyebrow: L('Bilgisayar kullanımı', 'Computer use'),
    big: { value: u.app_seconds, format: bigDuration, unit: L('uygulamalarda', 'in apps') },
    facts: compact<WrappedFact>([dayFact(u.app_seconds)]),
    lists: u.top_apps.length > 0 ? [{
      title: L('En çok kullandığın uygulamalar', 'Top apps'), ratio: '1:1', images: false,
      rows: u.top_apps.map((r) => ({ name: r.name, meta: typeof r.seconds === 'number' && r.seconds > 0 ? formatDuration(r.seconds) : '', estimated: false })),
    }] : [],
    notes: [L('Cihazlarının toplamıdır; aynı anda açık cihazlar ayrı sayılır.', 'Summed over your devices; time on devices used at once counts separately.')],
  }];
}

// ---- model ---------------------------------------------------------------------------------------

export function buildWrapped(w: Wrapped): WrappedModel {
  const note = partialNote(w);
  const sections = [...musicSlides(w), ...watchSlides(w), ...bookSlides(w), ...gameSlides(w), ...usageSlides(w)];
  const year = w.year;
  const main = sections.filter((s) => s.big && ['music', 'watch', 'books', 'games', 'usage'].includes(s.id));
  const stats = main.map((s) => ({ source: s.source!, value: s.big!.format(s.big!.value), unit: s.big!.unit }));
  const tops = sections.filter((s) => s.feature).map((s) => ({ source: s.source!, label: s.feature!.label, name: s.feature!.row.name, eventId: s.feature!.row.eventId, ratio: s.feature!.ratio }));
  // Kitapta "yılın kitabı" yoktur (sıra tarih değil, öne çıkan kapak yok); paylaşımda yalnız sayısı yer alır.
  const ps = sections.find((s) => s.id === 'music-persona');
  const share: ShareSummary = { year, partialNote: note, stats, tops, persona: ps ? { label: ps.eyebrow, name: ps.title! } : null };
  // Müzik yoksa ilk öne çıkan kapalı gelir (tek bir "tahmin et" anı yeter).
  if (!sections.some((s) => s.reveal)) {
    const first = sections.find((s) => s.feature);
    if (first) first.reveal = true;
  }
  if (sections.length === 0) return { year, slides: [], empty: true, partialNote: note, share };
  const intro: WrappedSlide = {
    id: 'intro', eyebrow: L('Yılın özeti', 'Your year'), title: String(year),
    lead: note ?? L('Yılın, kaynak kaynak.', 'Your year, source by source.'), facts: [], lists: [], notes: [],
  };
  const outro: WrappedSlide = {
    id: 'outro', eyebrow: L('Hepsi bir arada', 'All together'), title: L(`${year} böyleydi`, `That was ${year}`),
    lead: note ?? undefined,
    facts: stats.map((s) => ({ label: s.unit, value: s.value })), lists: [], notes: [],
  };
  return { year, slides: [intro, ...sections, outro], empty: false, partialNote: note, share };
}

/** Kartın ekranda okunan bütün metinleri (paylaşım görselinin yalnız bunlardan oluştuğunu testler bununla denetler). */
export function slideTexts(s: WrappedSlide): string[] {
  return compact([
    s.eyebrow, s.title, s.lead, s.big && s.big.format(s.big.value), s.big?.unit,
    ...s.facts.flatMap((f) => [f.label, f.value]),
    s.feature?.label, s.feature?.row.name, s.feature?.row.meta,
    ...s.lists.flatMap((l) => [l.title, l.more, ...l.rows.flatMap((r) => [r.name, r.meta])]),
    ...s.notes,
  ]);
}
