import { afterEach, describe, expect, it } from 'vitest';
import { setLang } from './i18n';
import {
  compareLabelFor, convertPeriod, currentPeriodKey, eachDay, isCurrentPeriod, isFuturePeriod, isoWeekOf, isoWeeksInYear, parsePeriod,
  periodDays, periodKeyFor, periodLabel, shiftPeriod,
} from './period';

const NOW = new Date(2026, 10, 21, 15, 0); // 21 Kasım 2026 (yerel), Cumartesi

const iso = (d: Date) => d.toISOString().slice(0, 10);

describe('parsePeriod', () => {
  it('dört biçimi ayrıştırır', () => {
    expect(parsePeriod('2026')?.kind).toBe('year');
    expect(parsePeriod('2026-11')?.kind).toBe('month');
    expect(parsePeriod('2026-W47')?.kind).toBe('week');
    expect(parsePeriod('2026-11-19')?.kind).toBe('day');
  });
  it('sınırları (başlangıç dahil, bitiş hariç) verir', () => {
    const w = parsePeriod('2026-W47')!;
    expect([iso(w.start), iso(w.end)]).toEqual(['2026-11-16', '2026-11-23']);
    const m = parsePeriod('2026-02')!;
    expect([iso(m.start), iso(m.end)]).toEqual(['2026-02-01', '2026-03-01']);
    const y = parsePeriod('2026')!;
    expect([iso(y.start), iso(y.end)]).toEqual(['2026-01-01', '2027-01-01']);
    expect(periodDays('2024-02')).toBe(29);
  });
  it('geçersiz anahtarları reddeder', () => {
    for (const bad of ['', '2026-13', '2026-00', '2026-02-30', '2026-W00', '2025-W53', '2026-W54', '26-11', '2026-1', '1970-W01', '1969', '9999', 'abc', '2026-11-19T10']) {
      expect(parsePeriod(bad), bad).toBeNull();
    }
    expect(parsePeriod(null)).toBeNull();
  });
  it('ISO hafta 53 olan yılları tanır', () => {
    expect(isoWeeksInYear(2026)).toBe(53);
    expect(isoWeeksInYear(2020)).toBe(53);
    expect(isoWeeksInYear(2025)).toBe(52);
    expect(parsePeriod('2026-W53')).not.toBeNull();
  });
});

describe('ISO hafta', () => {
  it('yıl sınırındaki günleri doğru haftaya koyar', () => {
    expect(isoWeekOf(new Date(Date.UTC(2026, 0, 1)))).toEqual({ year: 2026, week: 1 });
    expect(isoWeekOf(new Date(Date.UTC(2027, 0, 1)))).toEqual({ year: 2026, week: 53 });
    expect(isoWeekOf(new Date(Date.UTC(2024, 11, 30)))).toEqual({ year: 2025, week: 1 });
    expect(isoWeekOf(new Date(Date.UTC(2021, 0, 3)))).toEqual({ year: 2020, week: 53 });
  });
  it('periodKeyFor hafta anahtarını sıfır dolgulu yazar', () => {
    expect(periodKeyFor('week', new Date(Date.UTC(2026, 0, 5)))).toBe('2026-W02');
  });
});

describe('shiftPeriod', () => {
  it('ileri ve geri gider', () => {
    expect(shiftPeriod('2026-11', 1)).toBe('2026-12');
    expect(shiftPeriod('2026-12', 1)).toBe('2027-01');
    expect(shiftPeriod('2026-01', -1)).toBe('2025-12');
    expect(shiftPeriod('2026', -1)).toBe('2025');
    expect(shiftPeriod('2026-W53', 1)).toBe('2027-W01');
    expect(shiftPeriod('2027-W01', -1)).toBe('2026-W53');
    expect(shiftPeriod('2026-03-01', -1)).toBe('2026-02-28');
    expect(shiftPeriod('2024-03-01', -1)).toBe('2024-02-29');
  });
  it('epoch öncesine gitmez', () => {
    expect(shiftPeriod('1970-01', -1)).toBeNull();
    expect(shiftPeriod('1970-W02', -1)).toBeNull();
    expect(shiftPeriod('1970', -1)).toBeNull();
    expect(shiftPeriod('bozuk', 1)).toBeNull();
  });
});

describe('bugüne göre', () => {
  it('currentPeriodKey', () => {
    expect(currentPeriodKey('day', NOW)).toBe('2026-11-21');
    expect(currentPeriodKey('week', NOW)).toBe('2026-W47');
    expect(currentPeriodKey('month', NOW)).toBe('2026-11');
    expect(currentPeriodKey('year', NOW)).toBe('2026');
  });
  it('isCurrentPeriod / isFuturePeriod', () => {
    expect(isCurrentPeriod('2026-W47', NOW)).toBe(true);
    expect(isCurrentPeriod('2026-W46', NOW)).toBe(false);
    expect(isFuturePeriod('2026-12', NOW)).toBe(true);
    expect(isFuturePeriod('2026-11', NOW)).toBe(false);
  });
  it('convertPeriod bugünü içeriyorsa bugüne, yoksa başlangıca tutunur', () => {
    expect(convertPeriod('2026-11', 'week', NOW)).toBe('2026-W47');
    expect(convertPeriod('2026-11', 'day', NOW)).toBe('2026-11-21');
    expect(convertPeriod('2026-10', 'day', NOW)).toBe('2026-10-01');
    expect(convertPeriod('2026-W40', 'month', NOW)).toBe('2026-10');
    expect(convertPeriod('2026-11', 'month', NOW)).toBe('2026-11');
    expect(convertPeriod('bozuk', 'year', NOW)).toBe('2026');
  });
});

describe('etiketler ve günler', () => {
  it('periodLabel Türkçe yazar', () => {
    expect(periodLabel('2026-11')).toBe('Kasım 2026');
    expect(periodLabel('2026')).toBe('2026');
    expect(periodLabel('2026-11-19')).toBe('19 Kasım 2026 Perşembe');
    expect(periodLabel('2026-W47')).toBe('47. hafta · 16 Kas – 22 Kas 2026');
  });
  it('eachDay', () => {
    const p = parsePeriod('2026-W47')!;
    expect(eachDay(p.start, p.end)).toHaveLength(7);
    expect(eachDay(p.start, p.end)[0]).toBe('2026-11-16');
  });
});

import { periodShortLabel } from './period';
describe('periodShortLabel', () => {
  it('kısaltır', () => {
    expect(periodShortLabel('2026-11')).toBe('Kas 2026');
    expect(periodShortLabel('2026-W47')).toBe('47. hf');
    expect(periodShortLabel('2026-11-21')).toBe('21 Kas');
    expect(periodShortLabel('2026')).toBe('2026');
  });
});

describe('İngilizce dönem etiketleri', () => {
  afterEach(() => setLang('tr'));
  it('ay, hafta, gün ve kısa etiket', () => {
    setLang('en');
    expect(periodLabel('2026-11')).toBe('November 2026');
    expect(periodLabel('2026-W47')).toBe('Week 47 · Nov 16 – Nov 22, 2026');
    expect(periodLabel('2026-11-19')).toBe('Thursday, November 19, 2026');
    expect(periodShortLabel('2026-11')).toBe('Nov 2026');
    expect(periodShortLabel('2026-W47')).toBe('W47');
    expect(periodShortLabel('2026-11-21')).toBe('Nov 21');
  });
});


describe('compareLabelFor', () => {
  afterEach(() => setLang('tr'));
  it('partial: aynı gün/saatlerine; değilse önceki döneme göre', () => {
    expect(compareLabelFor('month', true)).toBe('geçen ayın aynı günlerine göre');
    expect(compareLabelFor('week', true)).toBe('geçen haftanın aynı günlerine göre');
    expect(compareLabelFor('day', true)).toBe('dünün aynı saatlerine göre');
    expect(compareLabelFor('year', true)).toBe('geçen yılın aynı günlerine göre');
    expect(compareLabelFor('month', false)).toBe('önceki aya göre');
    expect(compareLabelFor('month')).toBe('önceki aya göre');
    expect(compareLabelFor('day', null)).toBe('önceki güne göre');
  });
  it('İngilizce', () => {
    setLang('en');
    expect(compareLabelFor('month', true)).toBe('vs the same days last month');
    expect(compareLabelFor('week', true)).toBe('vs the same days last week');
    expect(compareLabelFor('day', true)).toBe('vs the same hours yesterday');
    expect(compareLabelFor('year', true)).toBe('vs the same days last year');
    expect(compareLabelFor('year', false)).toBe('vs previous year');
  });
});
