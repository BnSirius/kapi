import { afterEach, describe, expect, it } from 'vitest';
import { setLang } from './i18n';
import { computeDelta, EMPTY, formatCompact, formatDelta, formatDuration, formatHours, formatNumber, formatPercent, formatRelative } from './format';

describe('formatDuration', () => {
  it('saat ve dakika', () => {
    expect(formatDuration(137_520)).toBe('38 sa 12 dk');
    expect(formatDuration(3600)).toBe('1 sa');
    expect(formatDuration(3660)).toBe('1 sa 1 dk');
    expect(formatDuration(720)).toBe('12 dk');
  });
  it('kısa süreler', () => {
    expect(formatDuration(45)).toBe('45 sn');
    expect(formatDuration(0)).toBe('0 dk');
    expect(formatDuration(125, { seconds: true })).toBe('2 dk 5 sn');
    expect(formatDuration(125)).toBe('2 dk');
  });
  it('bilinmeyen süre uydurulmaz', () => {
    expect(formatDuration(null)).toBe(EMPTY);
    expect(formatDuration(undefined)).toBe(EMPTY);
    expect(formatDuration(Number.NaN)).toBe(EMPTY);
  });
  it('ondalıklı saniye yuvarlanır', () => {
    expect(formatDuration(5400.4)).toBe('1 sa 30 dk');
  });
});

describe('sayı biçimleri (tr-TR)', () => {
  it('binlik nokta, ondalık virgül', () => {
    expect(formatNumber(1234)).toBe('1.234');
    expect(formatNumber(null)).toBe(EMPTY);
    expect(formatHours(5400)).toBe('1,5 sa');
    expect(formatPercent(12)).toBe('%12');
  });
  it('kompakt', () => {
    expect(formatCompact(1200)).not.toBe('1200');
    expect(formatCompact(undefined)).toBe(EMPTY);
  });
});

describe('computeDelta', () => {
  it('yükseliş, düşüş, eşit', () => {
    expect(computeDelta(120, 100)).toMatchObject({ dir: 'up', pct: 20 });
    expect(computeDelta(80, 100)).toMatchObject({ dir: 'down', pct: -20 });
    expect(computeDelta(100, 100)).toMatchObject({ dir: 'flat' });
    expect(computeDelta(100.2, 100)).toMatchObject({ dir: 'flat' });
  });
  it('önceki sıfırsa', () => {
    expect(computeDelta(5, 0)).toEqual({ pct: null, dir: 'new' });
    expect(computeDelta(0, 0)).toEqual({ pct: 0, dir: 'flat' });
  });
  it('eksik veri null', () => {
    expect(computeDelta(null, 5)).toBeNull();
    expect(computeDelta(5, undefined)).toBeNull();
  });
  it('formatDelta', () => {
    expect(formatDelta(computeDelta(120, 100))).toBe('▲ %20');
    expect(formatDelta(computeDelta(80, 100))).toBe('▼ %20');
    expect(formatDelta(computeDelta(5, 0))).toBe('yeni');
    expect(formatDelta(null)).toBe(EMPTY);
  });
});

describe('formatRelative', () => {
  it('göreli zaman', () => {
    const now = new Date('2026-11-21T12:00:00Z');
    expect(formatRelative('2026-11-21T11:57:00Z', now)).toMatch(/3 dakika önce/);
    expect(formatRelative('2026-11-21T09:00:00Z', now)).toMatch(/3 saat önce/);
  });
});

describe('İngilizce biçim', () => {
  afterEach(() => setLang('tr'));
  it('süre, yüzde, fark ve sayı', () => {
    setLang('en');
    expect(formatDuration(137_520)).toBe('38 h 12 min');
    expect(formatDuration(45)).toBe('45 s');
    expect(formatDuration(0)).toBe('0 min');
    expect(formatPercent(12)).toBe('12%');
    expect(formatDelta(computeDelta(112, 100))).toBe('▲ 12%');
    expect(formatDelta(computeDelta(5, 0))).toBe('new');
    expect(formatNumber(12345)).toBe('12,345');
  });
});

