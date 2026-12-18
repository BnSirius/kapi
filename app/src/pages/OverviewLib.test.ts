import { afterEach, describe, expect, it } from 'vitest';
import { setLang } from '../lib/i18n';
import { episodeCode, isEmptySummary, locativeSuffix, periodPhrase, sentenceParts, watchHint, watchPhrase } from './OverviewLib';

const total = (count: number, duration_s: number | null = null) => ({ count, duration_s, duration_known_count: 0, estimated_count: 0 });
const watch = (movies: number, episodes: number, other = 0, duration_s: number | null = null, shows = 0, films = movies) => ({
  ...total(movies + episodes + other, duration_s), shows_count: shows,
  movies: { ...total(movies), distinct_count: films }, episodes: total(episodes), other: total(other),
});

describe('periodPhrase', () => {
  it('Türkçe bulunma eki', () => {
    expect(periodPhrase('2026-11')).toBe("Kasım 2026'da");
    expect(periodPhrase('2026')).toBe("2026'da");
    expect(periodPhrase('2027')).toBe("2027'de");
    expect(periodPhrase('2023')).toBe("2023'te");
    expect(periodPhrase('2030')).toBe("2030'da");
    expect(periodPhrase('2040')).toBe("2040'ta");
    expect(periodPhrase('2026-W47')).toBe('47. haftada');
    expect(periodPhrase('2026-11-19')).toBe('19 Kasım 2026 Perşembe günü');
  });
  it('locativeSuffix', () => {
    expect(locativeSuffix(2000)).toBe('de');
    expect(locativeSuffix(2025)).toBe('te');
  });
});

describe('sentenceParts', () => {
  it('yalnız verisi olan kaynakları ve kaynak anahtarlarını döndürür', () => {
    const parts = sentenceParts({ listen: total(300, 38 * 3600), watch: watch(4, 10), game: total(0), read: total(0) }, { app: 0, domain: 0 });
    expect(parts.map((p) => p.source)).toEqual(['music', 'watch']);
    expect(parts[0]).toMatchObject({ num: '38 sa', rest: 'müzik dinledin' });
    expect(parts[1]).toMatchObject({ num: '4 film ve 10 bölüm', rest: 'izledin' });
  });
  it('süre bilinmiyorsa sayıya düşer', () => {
    const parts = sentenceParts({ game: total(3) }, { app: 0, domain: 0 });
    expect(parts[0]).toMatchObject({ source: 'games', num: '3 oyun oturumu' });
  });
  it('boş özet', () => {
    expect(isEmptySummary({ totals: { listen: total(0) }, usage: { app: 0, domain: 0 } })).toBe(true);
    expect(isEmptySummary({ totals: { listen: total(2) }, usage: { app: 0, domain: 0 } })).toBe(false);
  });
});

describe('episodeCode', () => {
  it('S01E02', () => {
    expect(episodeCode(1, 2)).toBe('S01E02');
    expect(episodeCode(null, null)).toBe('');
  });
});

describe('izleme kırılımı', () => {
  it('sıfır olan parçayı yazmaz, başka içeriği sona ekler', () => {
    expect(watchPhrase(watch(0, 5))).toBe('5 bölüm');
    expect(watchPhrase(watch(1, 0))).toBe('1 film');
    expect(watchPhrase(watch(2, 5, 1))).toBe('2 film, 5 bölüm ve 1 başka içerik');
    expect(watchPhrase(watch(0, 0, 3))).toBe('3 içerik');
  });
  it('animasyon ara karesinde orantılı sayar, hedefte tam değeri verir', () => {
    const w = watch(2, 8);
    expect(watchPhrase(w, 5)).toBe('1 film ve 4 bölüm');
    expect(watchPhrase(w, 10)).toBe('2 film ve 8 bölüm');
    expect(watchPhrase(w, 0)).toBe('0 film ve 0 bölüm');
  });
  it('farklı dizi sayısını film ile bölüm arasına koyar, filmi tekil sayar', () => {
    expect(watchPhrase(watch(6, 18, 0, null, 3))).toBe('6 film, 3 dizi ve 18 bölüm');
    expect(watchPhrase(watch(3, 0, 0, null, 0, 2))).toBe('2 film');
    expect(watchPhrase(watch(0, 4, 0, null, 1))).toBe('1 dizi ve 4 bölüm');
    expect(watchHint(watch(6, 18, 0, 3600, 3))).toBe('6 film · 3 dizi · 18 bölüm · 1 sa');
  });
  it('KPI alt satırı kırılım ve süreyi birleştirir', () => {
    expect(watchHint(watch(2, 5, 0, 2 * 3600))).toBe('2 film · 5 bölüm · 2 sa');
    expect(watchHint(watch(0, 0))).toBe('izleme');
  });
});

describe('İngilizce', () => {
  afterEach(() => setLang('tr'));
  it('cümle parçaları fiili sayıdan önce, birimi çoğul yazar', () => {
    setLang('en');
    const parts = sentenceParts({ listen: total(300, 38 * 3600), watch: watch(1, 18, 0, null, 3), read: total(1) }, { app: 0, domain: 0 });
    expect(parts[0]).toMatchObject({ pre: 'listened to', num: '38 h', rest: 'of music' });
    expect(parts[1]).toMatchObject({ pre: 'watched', num: '1 movie, 3 shows and 18 episodes', rest: '' });
    expect(parts[2]).toMatchObject({ pre: 'finished', num: '1 book' });
    expect(watchHint(watch(6, 18, 0, 3600, 3))).toBe('6 movies · 3 shows · 18 episodes · 1 h');
  });
  it('dönem başı', () => {
    setLang('en');
    expect(periodPhrase('2026-11')).toBe('In November 2026');
    expect(periodPhrase('2026')).toBe('In 2026');
    expect(periodPhrase('2026-W47')).toBe('In week 47');
    expect(periodPhrase('2026-11-19')).toBe('On Thursday, November 19, 2026');
  });
});

