// Wrapped modeli: harness mock'unun (TAMAMEN YAPAY veri) /v1/wrapped yanıtlarıyla ve elle kurulmuş belgelerle.
import { afterEach, describe, expect, it } from 'vitest';
import catalogJson from '../../../../scripts/app-harness/catalog.json';
import mockSource from '../../../../scripts/app-harness/mock.js?raw';
import type { Total, Wrapped, WrappedBusiestDays, WrappedDayParts, WrappedGenres, WrappedMusic } from '../../api/types';
import { setLang } from '../../lib/i18n';
import { buildWrapped, choicesOf, coverageNote, dayFact, localDayMonth, partialNote, personaOf, slideTexts, trPercentLocative, type WrappedExtras } from './model';

interface Mock { request(url: string): Promise<{ status: number; body: unknown }> }
function mock(options: Record<string, string> = {}): Mock {
  const scope: Record<string, unknown> = { __KAPI_MOCK_CATALOG: catalogJson };
  new Function('window', mockSource)(scope);
  return (scope.__kapiAppMock as { createMock(o: object, s: object): Mock }).createMock({ gecikme: '0', ...options }, scope);
}
const doc = async (year: number, options: Record<string, string> = {}) => (await mock(options).request(`/v1/wrapped/${year}`)).body as Wrapped;

async function extrasOf(year: number, options: Record<string, string> = {}): Promise<WrappedExtras> {
  const m = mock(options);
  const get = async <T,>(part: string) => (await m.request(`/v1/wrapped/${year}/${part}`)).body as T;
  return { dayParts: await get<WrappedDayParts>('day-parts'), busiestDays: await get<WrappedBusiestDays>('busiest-days'), genres: await get<WrappedGenres>('genres') };
}

const zero = (over: Partial<Total> = {}): Total => ({ count: 0, duration_s: null, duration_known_count: 0, estimated_count: 0, ...over });
function blank(year = 2025): Wrapped {
  return {
    year, partial: false, through: null,
    period: { kind: 'year', key: String(year), timezone: 'Europe/Istanbul', start: `${year - 1}-12-31T21:00:00Z`, end: `${year}-12-31T21:00:00Z`, bucket: 'day' },
    music: { total: zero(), distinct_artists: 0, new_artists: 0, top_tracks: [], top_artists: [], top_albums: [], busiest_month: null, busiest_day: null, longest_streak: null },
    watch: { total: { ...zero(), shows_count: 0, movies: { ...zero(), distinct_count: 0 }, episodes: zero(), other: zero() }, top_shows: [], top_movies: [] },
    books: { total: zero(), truncated: false, books: [] },
    games: { total: zero(), achievements: zero(), top_games: [] },
    usage: { app_seconds: 0, top_apps: [] },
  };
}

afterEach(() => setLang('tr'));

describe('Wrapped modeli', () => {
  it('dolu geçmiş yıl: giriş, bölümler, kapanış; kısmi notu yok', async () => {
    const m = buildWrapped(await doc(2025));
    expect(m.empty).toBe(false);
    expect(m.partialNote).toBeNull();
    const ids = m.slides.map((s) => s.id);
    expect(ids[0]).toBe('intro');
    expect(ids.at(-1)).toBe('outro');
    expect(ids).toEqual(expect.arrayContaining(['music', 'music-top', 'music-persona', 'music-rhythm', 'watch', 'watch-top', 'books', 'games', 'usage']));
    expect(ids.indexOf('music-persona')).toBe(ids.indexOf('music-top') + 1);
    // Tahmin et anı yalnız yılın sanatçısında.
    expect(m.slides.filter((s) => s.reveal).map((s) => s.id)).toEqual(['music']);
    expect(m.share.persona).toEqual({ label: 'Dinleyici tipin', name: m.slides.find((s) => s.id === 'music-persona')!.title });
    const music = m.slides.find((s) => s.id === 'music')!;
    expect(music.big?.unit).toBe('dinleme');
    expect(music.feature?.label).toBe('Yılın sanatçısı');
    // Scrobble süresi null: hiçbir müzik satırında süre yazılmaz, "Süre" bilgisi yok.
    expect(music.facts.find((f) => f.label === 'Süre')).toBeUndefined();
    const top = m.slides.find((s) => s.id === 'music-top')!;
    expect(top.lists[0]!.rows.every((r) => /^\S+ dinleme$/.test(r.meta))).toBe(true);
  });

  it('içinde bulunulan yıl kısmi: "… kadar" notu giriş, kapanış ve paylaşımda', async () => {
    const w = await doc(new Date().getFullYear());
    expect(w.partial).toBe(true);
    const m = buildWrapped(w);
    expect(m.partialNote).toMatch(/^Yıl sürüyor: \d{1,2} \S+'[ae] kadar$/);
    expect(m.slides[0]!.lead).toBe(m.partialNote);
    expect(m.share.partialNote).toBe(m.partialNote);
  });

  it('kısmi notu kasa saat diliminde gün ve doğru ek', () => {
    const base = blank(2026);
    expect(partialNote({ ...base, partial: true, through: '2026-11-24T22:30:00Z', period: { ...base.period, timezone: 'Europe/Istanbul' } })).toBe("Yıl sürüyor: 25 Kasım'a kadar");
    expect(partialNote({ ...base, partial: true, through: '2026-09-03T10:00:00Z', period: { ...base.period, timezone: 'UTC' } })).toBe("Yıl sürüyor: 3 Eylül'e kadar");
    expect(localDayMonth('2026-01-01T02:00:00Z', 'Geçersiz/Dilim')).toEqual({ day: 1, month: 0 });
    setLang('en');
    expect(partialNote({ ...base, partial: true, through: '2026-11-24T12:30:00Z' })).toBe('Year in progress: through November 24');
    expect(partialNote(base)).toBeNull();
  });

  it('boş yıl ve görünümün kapattığı bölümler gösterilmez', async () => {
    expect(buildWrapped(await doc(2023)).empty).toBe(true);
    expect(buildWrapped(await doc(2025, { senaryo: 'bos' })).empty).toBe(true);
    const all = blank();
    all.music = null; all.watch = null; all.books = null; all.games = null; all.usage = null;
    expect(buildWrapped(all).empty).toBe(true);
    const m = buildWrapped(await doc(2025, { wrapped: 'kisitli' }));
    const ids = m.slides.map((s) => s.id);
    expect(ids).not.toContain('music');
    expect(ids).not.toContain('usage');
    expect(ids).toContain('games');
    // Başarım null: oyun kartında başarım satırı yok.
    expect(m.slides.find((s) => s.id === 'games')!.facts.some((f) => f.label === 'Başarım')).toBe(false);
  });

  it('sıfır sayılı bölüm atlanır, dolu olan kalır', () => {
    const w = blank();
    w.books = { total: zero({ count: 2 }), truncated: false, books: [{ name: 'Kitap A', count: 1, seconds: null, estimated_count: 0, image_event: 'b1' }, { name: 'Kitap B', count: 1, seconds: null, estimated_count: 0 }] };
    const m = buildWrapped(w);
    expect(m.slides.map((s) => s.id)).toEqual(['intro', 'books', 'outro']);
    const books = m.slides[1]!;
    expect(books.big?.value).toBe(2);
    expect(books.lists[0]!.rows.map((r) => r.name)).toEqual(['Kitap A', 'Kitap B']);
    expect(books.lists[0]!.more).toBeUndefined();
  });

  it('süre: null uydurulmaz, kısmen bilinen işaretlenir, tahmini ≈ ile', () => {
    const w = blank();
    w.games = {
      total: zero({ count: 10, duration_s: 36000, duration_known_count: 10, estimated_count: 3 }),
      achievements: zero({ count: 4 }),
      top_games: [{ name: 'Oyun Bir', count: 6, seconds: 25200, estimated_count: 2, image_event: 'g1' }, { name: 'Oyun İki', count: 4, seconds: null, estimated_count: 0 }],
    };
    w.watch = { ...w.watch!, total: { ...w.watch!.total, count: 4, duration_s: 7200, duration_known_count: 3, episodes: zero({ count: 4 }), shows_count: 1 }, top_shows: [{ name: 'Dizi', count: 4, seconds: 7200, estimated_count: 0 }] };
    const m = buildWrapped(w);
    const games = m.slides.find((s) => s.id === 'games')!;
    expect(games.big!.format(games.big!.value)).toBe('≈ 10 sa');
    expect(games.big!.format(1_191_000)).toBe('≈ 331 sa');
    expect(games.big!.format(15_600)).toBe('≈ 4 sa 20 dk');
    expect(games.feature!.row.meta).toBe('6 oturum · ≈ 7 sa');
    expect(games.feature!.row.estimated).toBe(true);
    expect(games.lists[0]!.rows[0]!.meta).toBe('4 oturum');
    expect(games.facts).toEqual([{ label: 'Oturum', value: '10 oturum' }, { label: 'Başarım', value: '4' }]);
    expect(games.notes.join(' ')).toMatch(/≈ 3 oturumun süresi tahminidir/);
    const watch = m.slides.find((s) => s.id === 'watch')!;
    expect(watch.notes).toEqual(['Süre 4 izleme içinden 3 tanesi için biliniyor.']);
    // Süresi hiç bilinmeyen oyunlar: büyük sayı oturum sayısıdır.
    w.games.total = zero({ count: 5 });
    const g2 = buildWrapped(w).slides.find((s) => s.id === 'games')!;
    expect(g2.big!.unit).toBe('oturum');
    expect(g2.big!.value).toBe(5);
  });

  it('dinleyici tipi iki ölçülebilir eksenden; kural kartta yazılı', () => {
    const music = (over: Partial<WrappedMusic>): WrappedMusic => ({
      total: zero({ count: 100 }), distinct_artists: 20, new_artists: 2, top_tracks: [], top_albums: [],
      top_artists: [{ name: 'A', count: 10, seconds: null, estimated_count: 0 }],
      busiest_month: null, busiest_day: null, longest_streak: null, ...over,
    });
    expect(personaOf(music({ new_artists: 8 }))?.kind).toBe('explorer');
    expect(personaOf(music({ top_artists: [{ name: 'A', count: 30, seconds: null, estimated_count: 0 }] }))?.kind).toBe('loyal');
    expect(personaOf(music({ top_artists: [{ name: 'A', count: 8, seconds: null, estimated_count: 0 }] }))?.kind).toBe('wanderer');
    expect(personaOf(music({ distinct_artists: 10, top_artists: [{ name: 'A', count: 8, seconds: null, estimated_count: 0 }] }))?.kind).toBe('balanced');
    expect(personaOf(music({}))?.kind).toBe('wanderer');
    expect(personaOf(music({ top_artists: [{ name: 'A', count: 15, seconds: null, estimated_count: 0 }] }))?.kind).toBe('balanced');
    expect(personaOf(music({ distinct_artists: 1 }))).toBeNull();
    expect(personaOf(music({ top_artists: [] }))).toBeNull();
    const w = blank();
    w.music = music({ top_artists: [{ name: 'Sanatçı A', count: 30, seconds: null, estimated_count: 0 }] });
    const p = buildWrapped(w).slides.find((s) => s.id === 'music-persona')!;
    expect(p.title).toBe('Sadık');
    expect(p.facts).toEqual([{ label: 'Yeni sanatçı oranı', value: '%10 · 2 / 20' }, { label: 'İlk sanatçının payı', value: '%30 · Sanatçı A' }]);
    expect(p.notes[0]).toMatch(/^Nasıl belirlendi: yeni sanatçı oranı %40 ve üstüyse Kaşif/);
  });

  it('bir günü aşan süre "≈ N gün" olarak da yazılır; müzik yoksa ilk öne çıkan tahmin ettirilir', () => {
    expect(dayFact(86_399)).toBeNull();
    expect(dayFact(null)).toBeNull();
    expect(dayFact(1_191_000)).toEqual({ label: 'Gün olarak', value: '≈ 13,8 gün' });
    const w = blank();
    w.music = null;
    w.usage = { app_seconds: 200_000, top_apps: [] };
    w.games = { total: zero({ count: 2, duration_s: 7200, duration_known_count: 2 }), achievements: null, top_games: [{ name: 'Oyun', count: 2, seconds: 7200, estimated_count: 0 }] };
    const m = buildWrapped(w);
    expect(m.slides.find((s) => s.id === 'usage')!.facts).toEqual([{ label: 'Gün olarak', value: '≈ 2,3 gün' }]);
    expect(m.slides.filter((s) => s.reveal).map((s) => s.id)).toEqual(['games']);
    expect(m.share.persona).toBeNull();
  });

  it('tahmin seçenekleri: ilk 4 ad, karışık ama yıla göre sabit, doğru cevap başta değil', () => {
    const rows = ['A', 'B', 'C', 'D', 'E'].map((name, i) => ({ name, count: 10 - i, seconds: null, estimated_count: 0 }));
    for (const year of [2023, 2024, 2025, 2026]) {
      const c = choicesOf(rows, year)!;
      expect(c.map((x) => x.name).sort()).toEqual(['A', 'B', 'C', 'D']);
      expect(c.find((x) => x.name === 'A')!.rank).toBe(1);
      expect(c[0]!.rank).not.toBe(1);
      expect(choicesOf(rows, year)).toEqual(c);
    }
    expect(choicesOf(rows.slice(0, 1), 2025)).toBeUndefined();
    expect(choicesOf(rows.slice(0, 2), 2025)!.map((x) => x.name)).toEqual(['B', 'A']);
  });

  it('kitap listesi 6 kapakla sınırlı; truncated "+" der', () => {
    const w = blank();
    const rows = Array.from({ length: 50 }, (_, i) => ({ name: `K${i}`, count: 1, seconds: null, estimated_count: 0 }));
    w.books = { total: zero({ count: 72 }), truncated: true, books: rows };
    const b = buildWrapped(w).slides.find((s) => s.id === 'books')!;
    expect(b.lists[0]!.rows).toHaveLength(6);
    expect(b.lists[0]!.more).toBe('ve 44+ kitap daha');
  });

  it('paylaşım özeti yalnız kartlarda görünen metinlerden oluşur; cihaz adı yok', async () => {
    for (const options of [{}, { wrapped: 'kisitli' }] as Array<Record<string, string>>) {
      const m = buildWrapped(await doc(2025, options));
      const shown = new Set(m.slides.flatMap(slideTexts));
      for (const st of m.share.stats) {
        expect(shown.has(st.value), st.value).toBe(true);
        expect(shown.has(st.unit), st.unit).toBe(true);
      }
      if (m.share.persona) {
        expect(shown.has(m.share.persona.label)).toBe(true);
        expect(shown.has(m.share.persona.name)).toBe(true);
      }
      for (const t of m.share.tops) {
        expect(shown.has(t.label), t.label).toBe(true);
        expect(shown.has(t.name), t.name).toBe(true);
      }
      const text = JSON.stringify(m);
      for (const d of (catalogJson as { devices: Array<{ name: string }> }).devices) expect(text).not.toContain(d.name);
    }
  });

  it('İngilizce metinler', async () => {
    setLang('en');
    const m = buildWrapped(await doc(2025));
    expect(m.slides.find((s) => s.id === 'music')!.big!.unit).toBe('plays');
    expect(m.slides.at(-1)!.title).toBe('That was 2025');
  });

  it('üç ek kart: kaynak kartlarından sonra, kapanıştan önce; aylık ilk 5 yok', async () => {
    const m = buildWrapped(await doc(2025), await extrasOf(2025));
    const ids = m.slides.map((x) => x.id);
    expect(ids.slice(-4)).toEqual(['day-parts', 'busiest-days', 'genres', 'outro']);
    expect(ids.some((i) => /monthly/.test(i))).toBe(false);
    const dp = m.slides.find((x) => x.id === 'day-parts')!;
    expect(dp.charts!.map((c) => c.source)).toEqual(['music', 'watch', 'games', 'usage']);
    for (const c of dp.charts!) {
      expect(c.bars).toHaveLength(4);
      expect(c.bars[0]!.label).toBe('Gece (00–06)');
      expect(Math.max(...c.bars.map((b) => b.ratio))).toBe(1);
      expect(c.bars.every((b) => b.ratio >= 0 && b.ratio <= 1)).toBe(true);
    }
    expect(dp.facts[0]!.label).toBe('En yoğun zaman dilimi');
    const bd = m.slides.find((x) => x.id === 'busiest-days')!;
    expect(bd.charts!.every((c) => c.bars.length >= 1 && c.bars.length <= 5)).toBe(true);
    expect(bd.charts![0]!.bars[0]!.value).toMatch(/dinleme$/);
    expect(bd.charts![0]!.bars[0]!.ratio).toBe(1);
    const ge = m.slides.find((x) => x.id === 'genres')!;
    expect(ge.charts!.map((c) => c.title)).toEqual(['Müzik', 'İzleme']);
    expect(ge.charts![0]!.bars[0]).toEqual({ label: 'Rock', value: expect.stringMatching(/^%41 · [\d.]+$/), ratio: 0.41 });
    expect(ge.notes).toEqual(["Dinlemelerin %62'sinde tür biliniyor.", "İzlemelerin %48'inde tür biliniyor."]);
    // Paylaşım özeti kartlardaki metinlerle aynı, en çok 3 satır.
    const shown = new Set(m.slides.flatMap(slideTexts));
    expect(m.share.insights).toHaveLength(3);
    for (const i of m.share.insights) { expect(shown.has(i.label), i.label).toBe(true); expect(shown.has(i.value), i.value).toBe(true); }
  });

  it('türler: üst düzey available:false kartı tamamen gizler; bölüm available:false o grafiği düşürür', async () => {
    const none = buildWrapped(await doc(2025), await extrasOf(2025, { turler: 'yok' }));
    expect(none.slides.map((x) => x.id)).toEqual(expect.arrayContaining(['day-parts', 'busiest-days']));
    expect(none.slides.some((x) => x.id === 'genres')).toBe(false);
    expect(none.share.insights).toHaveLength(2);
    const ex = await extrasOf(2025);
    ex.genres!.music = { ...ex.genres!.music!, available: false, top_genres: [] };
    const one = buildWrapped(await doc(2025), ex).slides.find((x) => x.id === 'genres')!;
    expect(one.charts!.map((c) => c.title)).toEqual(['İzleme']);
    expect(one.notes).toHaveLength(1);
    ex.genres!.available = false;
    expect(buildWrapped(await doc(2025), ex).slides.some((x) => x.id === 'genres')).toBe(false);
  });

  it('boş yıl ve hatalı/boş uçlar: kartlar eklenmez, kalan bozulmaz', async () => {
    expect(buildWrapped(await doc(2023), await extrasOf(2023)).empty).toBe(true);
    const base = buildWrapped(await doc(2025)).slides.map((x) => x.id);
    expect(buildWrapped(await doc(2025), {}).slides.map((x) => x.id)).toEqual(base);
    expect(buildWrapped(await doc(2025), { dayParts: null, busiestDays: null, genres: null }).slides.map((x) => x.id)).toEqual(base);
    // Boş yılın uç yanıtları (veri yok) kart üretmez.
    const emptyEx = await extrasOf(2023);
    const w = await doc(2025);
    const m = buildWrapped(w, emptyEx);
    expect(m.slides.map((x) => x.id)).toEqual(base);
    // Tek uç var: yalnız o kart.
    const ex = await extrasOf(2025);
    expect(buildWrapped(w, { busiestDays: ex.busiestDays }).slides.map((x) => x.id)).toEqual([...base.slice(0, -1), 'busiest-days', 'outro']);
  });

  it('kapsama oranı biçimi: TR ek uyumu ve EN', () => {
    expect(coverageNote(0.182, 'Dinlemelerin', 'plays')).toBe("Dinlemelerin %18'inde tür biliniyor.");
    expect(coverageNote(0.5, 'Dinlemelerin', 'plays')).toBe("Dinlemelerin %50'sinde tür biliniyor.");
    expect(coverageNote(1, 'İzlemelerin', 'watches')).toBe("İzlemelerin %100'ünde tür biliniyor.");
    expect([10, 12, 13, 16, 19, 20, 30, 40, 60, 70, 90].map(trPercentLocative)).toEqual(['unda', 'sinde', 'ünde', 'sında', 'unda', 'sinde', 'unda', 'ında', 'ında', 'inde', 'ında']);
    setLang('en');
    expect(coverageNote(0.182, 'Dinlemelerin', 'plays')).toBe('Genre is known for 18% of plays.');
  });

  it('İngilizce ek kart metinleri', async () => {
    setLang('en');
    const m = buildWrapped(await doc(2025), await extrasOf(2025));
    const dp = m.slides.find((x) => x.id === 'day-parts')!;
    expect(dp.eyebrow).toBe('Times of day');
    expect(dp.charts![0]!.bars.map((b) => b.label.split(' (')[0])).toEqual(['Night', 'Morning', 'Afternoon', 'Evening']);
    expect(m.slides.find((x) => x.id === 'genres')!.notes[0]).toBe('Genre is known for 62% of plays.');
  });
});
