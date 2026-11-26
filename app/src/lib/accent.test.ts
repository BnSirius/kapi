import { describe, expect, it } from 'vitest';
import { ACCENTS, DEFAULT_ACCENT } from './accent';

// WCAG göreli parlaklık ve kontrast.
const lin = (c: number) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
const lum = (hex: string) => {
  const [r, g, b] = [1, 3, 5].map((i) => lin(parseInt(hex.slice(i, i + 2), 16) / 255));
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};
const contrast = (a: string, b: string) => {
  const [x, y] = [lum(a), lum(b)].sort((m, n) => n - m);
  return (x + 0.05) / (y + 0.05);
};
// tokens.css zeminleri: koyu --bg-elev, açık --surface.
const DARK_BG = '#0b0d12';
const LIGHT_BG = '#ffffff';

describe('aksan paleti', () => {
  it('turkuaz varsayılandır ve ilk sıradadır; kimlikler benzersizdir', () => {
    expect(DEFAULT_ACCENT).toBe('turkuaz');
    expect(ACCENTS[0].id).toBe('turkuaz');
    expect(ACCENTS[0].dark).toBe('#2dd4bf');
    expect(new Set(ACCENTS.map((a) => a.id)).size).toBe(ACCENTS.length);
  });

  it.each(ACCENTS.map((a) => [a.id, a] as const))('%s iki temada da en az 4,5:1 kontrastlıdır', (_, a) => {
    expect(contrast(a.dark, DARK_BG)).toBeGreaterThanOrEqual(4.5);
    expect(contrast(a.darkInk, a.dark)).toBeGreaterThanOrEqual(4.5);
    expect(contrast(a.light, LIGHT_BG)).toBeGreaterThanOrEqual(4.5);
    expect(contrast(a.lightInk, a.light)).toBeGreaterThanOrEqual(4.5);
  });
});
