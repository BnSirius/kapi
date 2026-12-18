import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { Music } from 'lucide-react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '../api/errors';
import { buildRhythm } from '../lib/series';
import type { StatsSeriesRow } from '../api/types';
import {
  AreaSeries, BarSeries, Duration, EmptyState, ErrorState, Heatmap, Hero, initialOf, Poster, RhythmDots, SectionHeader,
  Shelf, ShelfItem, Skeleton, StatCard,
} from '.';

afterEach(cleanup);

describe('Poster', () => {
  it('olay kimliği yoksa baş harf yedeğini gösterir', () => {
    const { container } = render(<Poster title="ışık hızıyla ağır" source="music" ratio="1:1" />);
    expect(screen.getByText('I')).toBeTruthy();
    expect(container.querySelector('img')).toBeNull();
    expect(container.firstElementChild?.getAttribute('data-ratio')).toBe('1:1');
  });
  it('Türkçe büyük harf kuralı', () => {
    expect(initialOf('ışık')).toBe('I');
    expect(initialOf('iyi')).toBe('İ');
    expect(initialOf('  ')).toBe('?');
  });
  it('görseli /v1/image/events/{id} adresinden ister, yüklenemezse yedeğe düşer', () => {
    const { container } = render(<Poster title="Sis Adası" eventId="g01" source="games" />);
    const img = container.querySelector('img')!;
    expect(img.getAttribute('src')).toBe('/v1/image/events/g01');
    fireEvent.error(img);
    expect(container.querySelector('img')).toBeNull();
    expect(screen.getByText('S')).toBeTruthy();
  });
  it('keşif kaynağı: /v1/image/discover/{kind}/{id}; eventId önceliklidir; yüklenemezse yedek', () => {
    const { container, rerender } = render(<Poster title="Öneri" discover={{ kind: 'show', tmdbId: 9002 }} source="watch" />);
    const img = container.querySelector('img')!;
    expect(img.getAttribute('src')).toBe('/v1/image/discover/show/9002');
    fireEvent.error(img);
    expect(container.querySelector('img')).toBeNull();
    expect(screen.getByText('Ö')).toBeTruthy();
    rerender(<Poster title="Öneri" discover={{ kind: 'movie', tmdbId: 9001 }} source="watch" />);
    expect(container.querySelector('img')!.getAttribute('src')).toBe('/v1/image/discover/movie/9001');
    rerender(<Poster title="Öneri" eventId="s01" discover={{ kind: 'movie', tmdbId: 9001 }} source="watch" />);
    expect(container.querySelector('img')!.getAttribute('src')).toBe('/v1/image/events/s01');
    rerender(<Poster title="Öneri" discover={null} eventId={null} source="watch" />);
    expect(container.querySelector('img')).toBeNull();
  });
  it('olay kimliğini URL için kaçırır', () => {
    const { container } = render(<Poster title="x" eventId="a/b?c" />);
    expect(container.querySelector('img')!.getAttribute('src')).toBe('/v1/image/events/a%2Fb%3Fc');
  });
});

describe('StatCard', () => {
  it('önceki döneme göre ▲ yüzde gösterir', () => {
    render(<StatCard icon={Music} label="Dinleme" value="1.200" source="music" current={120} previous={100} compareLabel="önceki aya göre" />);
    expect(screen.getByText('Dinleme')).toBeTruthy();
    const delta = screen.getByText(/▲ %20/);
    expect(delta.getAttribute('data-tone')).toBe('pos');
    expect(delta.textContent).toContain('önceki aya göre');
  });
  it('invertDelta ile renk tonunu ters çevirir', () => {
    render(<StatCard label="X" value="1" current={120} previous={100} invertDelta />);
    expect(screen.getByText(/▲ %20/).getAttribute('data-tone')).toBe('neg');
  });
  it('karşılaştırma verisi yoksa yüzde göstermez; yüklenirken değer yerine iskelet', () => {
    const { container, rerender } = render(<StatCard label="X" value="1" />);
    expect(container.querySelector('.k-stat__delta')).toBeNull();
    rerender(<StatCard label="X" value="1" loading />);
    expect(container.querySelector('.k-skel')).not.toBeNull();
  });
});

describe('RhythmDots', () => {
  const row = (key: string, listen: number): StatsSeriesRow => ({ counts: { listen }, date: key.slice(0, 10), end: '', key, seconds: { listen }, start: '' });
  it('7×24 nokta çizer ve yoğunluğa göre boyutlandırır', () => {
    const grid = buildRhythm([row('2026-11-16T09', 10), row('2026-11-16T10', 2), row('2026-11-22T23', 5)], { kind: 'counts', key: 'listen' });
    expect(grid[0]![9]).toBe(10); // Pazartesi
    expect(grid[6]![23]).toBe(5); // Pazar
    const { container } = render(<RhythmDots grid={grid} source="music" />);
    const dots = container.querySelectorAll('circle');
    expect(dots).toHaveLength(168);
    const r = (i: number) => Number(dots[i]!.getAttribute('r'));
    expect(r(9)).toBeGreaterThan(r(10));
    expect(r(10)).toBeGreaterThan(r(11));
  });
});

describe('Heatmap', () => {
  it('her gün için bir hücre çizer ve 5 kademe kullanır', () => {
    const days = [
      { date: '2026-01-01', value: 0 }, { date: '2026-01-02', value: 1 }, { date: '2026-01-03', value: 40 }, { date: '2026-01-04', value: 100 },
    ];
    const { container } = render(<Heatmap days={days} source="games" from="2026-01-01" to="2026-01-31" />);
    const cells = container.querySelectorAll('svg[role="img"] rect.k-heat__cell');
    expect(cells).toHaveLength(31);
    const levels = Array.from(cells).slice(0, 4).map((c) => c.getAttribute('data-level'));
    expect(levels).toEqual(['0', '1', '2', '4']);
    expect(container.querySelector('title')?.textContent).toContain('1 Ocak 2026');
  });
  it('fare üstünde tooltip gösterir', () => {
    const { container } = render(<Heatmap days={[{ date: '2026-03-05', value: 7 }]} formatValue={(v) => `${v} dk`} />);
    fireEvent.mouseEnter(container.querySelector('rect.k-heat__cell')!);
    expect(screen.getByRole('tooltip').textContent).toContain('7 dk');
  });
  it('geçersiz aralıkta hiçbir şey çizmez', () => {
    const { container } = render(<Heatmap days={[]} />);
    expect(container.firstChild).toBeNull();
  });
});

describe('Shelf', () => {
  it('başlık, öğeler ve ok düğmeleri', () => {
    render(
      <Shelf title="Sıradakiler" subtitle="alt">
        <ShelfItem><Poster title="A" /></ShelfItem>
        <ShelfItem width={200}><Poster title="B" /></ShelfItem>
      </Shelf>,
    );
    expect(screen.getByRole('heading', { name: 'Sıradakiler' })).toBeTruthy();
    expect(screen.getByLabelText('Geri kaydır')).toBeTruthy();
    expect(screen.getByLabelText('İleri kaydır')).toBeTruthy();
    expect(screen.getByText('B')).toBeTruthy();
  });
});

describe('durum bileşenleri', () => {
  it('ErrorState Türkçe açıklama ve yeniden deneme', () => {
    const retry = vi.fn();
    render(<ErrorState error={new ApiError(429, { code: 'RATE_LIMITED', detail: 'x' })} onRetry={retry} />);
    expect(screen.getByRole('alert').textContent).toContain('Çok fazla istek');
    fireEvent.click(screen.getByRole('button', { name: 'Yeniden dene' }));
    expect(retry).toHaveBeenCalled();
  });
  it('EmptyState', () => {
    render(<EmptyState title="Veri yok" description="Bu dönemde kayıt yok." />);
    expect(screen.getByRole('status').textContent).toContain('Bu dönemde kayıt yok.');
  });
  it('Skeleton React style prop ile boyut alır', () => {
    const { container } = render(<Skeleton width={120} height={20} />);
    const el = container.firstElementChild as HTMLElement;
    expect(el.style.width).toBe('120px');
  });
  it('Duration', () => {
    render(<Duration seconds={137520} />);
    expect(screen.getByText('38 sa 12 dk')).toBeTruthy();
    cleanup();
    render(<Duration seconds={null} />);
    expect(screen.getByText('—')).toBeTruthy();
  });
  it('SectionHeader ve Hero', () => {
    const { container } = render(
      <>
        <SectionHeader title="Çok dinlenenler" action={<a href="#x">Tümü</a>} />
        <Hero source="watch" backdropEventId="w01"><h2>Başlık</h2></Hero>
      </>,
    );
    expect(screen.getByRole('heading', { name: 'Çok dinlenenler' })).toBeTruthy();
    expect(container.querySelector('.k-hero__img')?.getAttribute('src')).toBe('/v1/image/events/w01');
    expect(screen.getByText('Başlık')).toBeTruthy();
  });
});

describe('grafikler', () => {
  const data = [{ key: '2026-11-01', label: '1', value: 3 }, { key: '2026-11-02', label: '2', value: 5 }];
  it('AreaSeries ve BarSeries tembel yüklenir ve çökmeden çizilir (jsdom boyutsuz)', async () => {
    const { container } = render(
      <>
        <AreaSeries data={data} source="music" ariaLabel="alan" />
        <BarSeries data={data} source="work" ariaLabel="çubuk" />
      </>,
    );
    // recharts parçası inerken Skeleton yedeği görünür
    expect(container.querySelector('.k-skel')).toBeTruthy();
    expect(await screen.findByLabelText('alan', {}, { timeout: 5000 })).toBeTruthy();
    expect(await screen.findByLabelText('çubuk')).toBeTruthy();
    expect(container.querySelectorAll('.k-chart')).toHaveLength(2);
    expect(screen.getByLabelText('alan').getAttribute('data-source')).toBe('music');
  });
});
