import { act, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { CountUp } from './CountUp';

const fmt = (n: number | null | undefined) => (n == null ? '—' : `${Math.round(n)} adet`);

function stubMotion(reduce: boolean) {
  vi.stubGlobal('matchMedia', (q: string) => ({
    matches: reduce && q.includes('reduce'), media: q, addEventListener() {}, removeEventListener() {},
    addListener() {}, removeListener() {}, onchange: null, dispatchEvent: () => false,
  }));
}

afterEach(() => {
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe('CountUp', () => {
  it('0dan başlar, ekran okuyucuya hep son değeri verir, sonunda hedefte durur', async () => {
    stubMotion(false);
    vi.useFakeTimers({ toFake: ['requestAnimationFrame', 'cancelAnimationFrame', 'performance'] });
    const { container } = render(<CountUp value={120} format={fmt} duration={500} />);
    expect(screen.getByText('120 adet')).toHaveProperty('className', 'k-vh');
    expect(container.querySelector('.k-countup__frame')?.textContent).toBe('0 adet');
    await act(async () => { vi.advanceTimersByTime(250); });
    const mid = Number(container.querySelector('.k-countup__frame')?.textContent?.split(' ')[0]);
    expect(mid).toBeGreaterThan(0);
    expect(mid).toBeLessThan(120);
    await act(async () => { vi.advanceTimersByTime(600); });
    expect(container.textContent).toBe('120 adet');
    expect(container.querySelector('[aria-hidden="true"]')).toBeNull();
  });

  it('hareket azaltılmışsa doğrudan son değeri gösterir', () => {
    stubMotion(true);
    const { container } = render(<CountUp value={42} format={fmt} />);
    expect(container.textContent).toBe('42 adet');
  });

  it('değer yoksa biçimleyicinin boş halini gösterir', () => {
    stubMotion(false);
    const { container } = render(<CountUp value={null} format={fmt} />);
    expect(container.textContent).toBe('—');
  });
});

describe('CountUp kare gelmezse', () => {
  it('süre dolunca son değere oturur', async () => {
    vi.stubGlobal('matchMedia', (q: string) => ({ matches: false, media: q, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {}, onchange: null, dispatchEvent: () => false }));
    vi.stubGlobal('requestAnimationFrame', () => 1);
    vi.stubGlobal('cancelAnimationFrame', () => {});
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    const { container } = render(<CountUp value={7} format={fmt} duration={300} />);
    expect(container.querySelector('.k-countup__frame')?.textContent).toBe('0 adet');
    await act(async () => { vi.advanceTimersByTime(600); });
    expect(container.textContent).toBe('7 adet');
  });
});
