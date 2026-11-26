import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { MemoryRouter, useLocation } from 'react-router';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { StatsSeriesRow } from '../api/types';
import { parsePeriod } from '../lib/period';
import { installMock } from './_overviewMock';
import { Discover, isTmdbMissing } from './Discover';
import { heatRange, nowViews, Overview, rhythmRange } from './Overview';
import { computePeaks, Summaries } from './Summaries';
import { ApiError } from '../api/errors';

function Where() {
  const l = useLocation();
  return <output data-testid="where">{l.pathname + l.search}</output>;
}
function mount(ui: React.ReactElement, url: string) {
  return render(<MemoryRouter initialEntries={[url]}>{ui}<Where /></MemoryRouter>);
}
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});
const T = { timeout: 5000 };

describe('Genel bakış', () => {
  it('dolu: şimdi hero, dönem cümlesi, KPI, raflar, ritim', async () => {
    installMock({ gorsel: '0' });
    const { container } = mount(<Overview />, '/?period=2026-11');
    expect(await screen.findByText('Şimdi çalıyor', {}, T)).toBeTruthy();
    // Genel bakış ayın özeti: ay cümlesi ve aynı yılın Yıl özeti'ne bağlantı.
    expect(await screen.findByText(/müzik dinledin/, {}, T)).toBeTruthy();
    expect(container.querySelector('.ov-sentence')?.textContent).toMatch(/^Kasım 2026'da /);
    expect(screen.getByRole('link', { name: /2026 yıl özeti/ }).getAttribute('href')).toBe('/ozetler?period=2026');
    expect(screen.getAllByRole('link', { name: /sayfasına git/ })).toHaveLength(6);
    expect(screen.getAllByText(/▲|▼|= %0|yeni/).length).toBeGreaterThan(0);
    expect(screen.getByRole('heading', { name: 'En çok dinlediklerin' })).toBeTruthy();
    expect(screen.getByRole('heading', { name: 'En çok oynadığın oyunlar' })).toBeTruthy();
    expect(await screen.findByRole('img', { name: 'Haftanın günü ve saate göre yoğunluk' }, T)).toBeTruthy();
    expect(screen.getByRole('heading', { name: 'Son 12 ay gün gün' })).toBeTruthy();
    // Görselsiz veri: poster yedeği (baş harf), img yok
    expect(container.querySelector('.ov-rank img')).toBeNull();
    expect(container.querySelector('.ov-rank .k-poster__initial')).not.toBeNull();
  });

  it('görsel kimliği varsa poster /v1/image/events/{id} ister', async () => {
    installMock();
    const { container } = mount(<Overview />, '/?period=2026-11');
    await screen.findByRole('heading', { name: 'En çok dinlediklerin' }, T);
    expect(container.querySelector('.ov-rank img')?.getAttribute('src')).toMatch(/^\/v1\/image\/events\//);
  });

  it('tür değiştirici albüm/sanatçı rafını değiştirir; yıl dönemi aya çevrilir (yıl Yıl özeti sayfasındadır)', async () => {
    installMock();
    mount(<Overview />, '/?period=2025');
    await screen.findByRole('heading', { name: 'En çok dinlediklerin' }, T);
    fireEvent.click(screen.getByRole('button', { name: 'Sanatçılar' }));
    expect(screen.getByRole('button', { name: 'Sanatçılar' }).getAttribute('aria-pressed')).toBe('true');
    // Geçmiş yıl → o yılın ilk ayı; URL de güncellenir.
    await waitFor(() => expect(screen.getByTestId('where').textContent).toBe('/?period=2025-01'));
    expect(screen.getByText('Ocak 2025', { selector: '.ov-sentence__eyebrow' })).toBeTruthy();
  });

  it('boş: dönem için zarif boş durum, canlı hero yok', async () => {
    installMock({ senaryo: 'bos' });
    mount(<Overview />, '/?period=2026-11');
    expect(await screen.findByText('Bu dönemde kayıt yok', {}, T)).toBeTruthy();
    expect(screen.queryByText('Şimdi çalıyor')).toBeNull();
  });

  it('hata: ErrorState ve tekrar dene', async () => {
    installMock({ senaryo: 'hata' });
    mount(<Overview />, '/?period=2026-11');
    const alerts = await screen.findAllByRole('alert', {}, T);
    expect(within(alerts[0]!).getByRole('button', { name: 'Yeniden dene' })).toBeTruthy();
    // özet, ritim ve ısı haritası aynı nedenle düşer; yine de tek uyarı görünür
    await new Promise((r) => setTimeout(r, 300));
    expect(screen.getAllByRole('alert')).toHaveLength(1);
    expect(screen.getAllByText('Sorgu çok büyük; dönemi daralt.')).toHaveLength(1);
  });

  it('şimdi: image_event ile hero backdrop ve poster /v1/image/events/{id} ister; rozet küçük görsel taşır', async () => {
    installMock();
    const { container } = mount(<Overview />, '/?period=2026-11');
    await screen.findByText('Şimdi çalıyor', {}, T);
    expect(container.querySelector('.ov-now .k-hero__img')?.getAttribute('src')).toMatch(/^\/v1\/image\/events\/m\d\d$/);
    expect(container.querySelector('.ov-now__art img')?.getAttribute('src')).toMatch(/^\/v1\/image\/events\//);
    expect(container.querySelector('.ov-now__glyph')).toBeNull();
    expect(container.querySelectorAll('.ov-chip__art').length).toBeGreaterThan(0);
  });

  it('şimdi: görsel kimliği yoksa baş harf kutusu yerine ışımalı yedek, kompakt hero', async () => {
    installMock({ gorsel: '0' });
    const { container } = mount(<Overview />, '/?period=2026-11');
    await screen.findByText('Şimdi çalıyor', {}, T);
    expect(container.querySelector('.ov-now__art')).toBeNull();
    expect(container.querySelector('.ov-now .k-poster__initial')).toBeNull();
    expect(container.querySelector('.ov-now__glyph svg')).not.toBeNull();
    expect(container.querySelector('.ov-now')?.getAttribute('data-size')).toBe('md');
    expect(container.querySelector('.ov-now__layout')?.getAttribute('data-art')).toBe('none');
  });

  it('kısmi: yalnız uygulama dolu → hero uygulama gösterir', async () => {
    installMock({ senaryo: 'kismi' });
    mount(<Overview />, '/?period=2026-11');
    expect(await screen.findByText('Şimdi aktif', {}, T)).toBeTruthy();
  });
});

describe('Genel bakış yardımcıları', () => {
  it('nowViews öncelik sırası', () => {
    expect(nowViews(undefined)).toEqual([]);
    const v = nowViews({
      app: { name: 'Editör', since: '2026-11-21T10:00:00Z' }, game: { name: 'Oyun', since: '2026-11-21T10:00:00Z' },
      listening: { album: 'A', artist: 'B', since: '2026-11-21T10:00:00Z', title: 'Parça' }, updated_at: '2026-11-21T10:00:00Z', watching: null,
    });
    expect(v.map((x) => x.source)).toEqual(['music', 'games', 'usage']);
    expect(v[0]).toMatchObject({ title: 'Parça', sub: 'B · A' });
    expect(v[0]!.eventId).toBeUndefined();
  });
  it('nowViews image_event kimliklerini taşır', () => {
    const t = '2026-11-21T10:00:00Z';
    const v = nowViews({
      app: null, game: { name: 'Oyun', since: t, image_event: 'g01' },
      listening: { album: null, artist: 'B', since: t, title: 'Parça', image_event: 'm01' }, updated_at: t,
      watching: { episode: null, episode_number: null, expires_at: null, season: null, show: null, since: t, started_at: null, title: 'Film', type: 'movie', image_event: 'w01' },
    });
    expect(v.map((x) => x.eventId)).toEqual(['m01', 'w01', 'g01']);
  });
  it('saatlik seri 400 kovayı aşmaz; ısı haritası ≤ 400 gün', () => {
    const today = new Date(Date.UTC(2026, 10, 21));
    for (const key of ['2026', '2026-11', '2026-W47', '2026-11-19']) {
      const r = rhythmRange(parsePeriod(key)!, today)!;
      expect((r.end.getTime() - r.start.getTime()) / 3_600_000).toBeLessThanOrEqual(400);
      const h = heatRange(parsePeriod(key)!, today);
      expect((h.to.getTime() - h.from.getTime()) / 86_400_000 + 1).toBeLessThanOrEqual(400);
    }
    expect(rhythmRange(parsePeriod('2027-01')!, today)).toBeNull();
  });
});

describe('Keşif', () => {
  it('dolu: devam, takvim (gün gruplu), öneriler, benzerler', async () => {
    installMock();
    const { container } = mount(<Discover />, '/kesif');
    expect(await screen.findByRole('heading', { name: 'İzlemeye devam et' }, T)).toBeTruthy();
    await waitFor(() => expect(container.querySelectorAll('.dc-continue').length).toBeGreaterThan(0), T);
    expect(container.querySelector('.dc-steps')).not.toBeNull();
    expect(await screen.findByRole('heading', { name: 'Yaklaşan bölümler' }, T)).toBeTruthy();
    await waitFor(() => expect(container.querySelectorAll('.dc-day').length).toBeGreaterThan(0), T);
    expect(await screen.findByRole('heading', { name: 'Sana önerilenler' }, T)).toBeTruthy();
    expect(await screen.findByRole('heading', { name: /gibi$/ }, T)).toBeTruthy();
    expect(screen.queryByText(/TMDB gerekiyor/)).toBeNull();
  });

  it('boş: her bölüm zarif boş durum gösterir', async () => {
    installMock({ senaryo: 'bos' });
    mount(<Discover />, '/kesif');
    expect(await screen.findByText('Devam edecek dizi yok', {}, T)).toBeTruthy();
    expect(await screen.findByText('Önümüzdeki günlerde yeni bölüm yok', {}, T)).toBeTruthy();
  });

  it('hata: continue 502 hata durumu; diğerleri 409 TMDB_NOT_CONFIGURED notu + /panel/ bağlantısı', async () => {
    installMock({ senaryo: 'hata' });
    mount(<Discover />, '/kesif');
    expect((await screen.findAllByRole('alert', {}, T)).length).toBeGreaterThan(0);
    await waitFor(() => expect(screen.getAllByText(/TMDB gerekiyor/).length).toBeGreaterThanOrEqual(2), T);
    expect(screen.getAllByText(/Yönetim panelinden TMDB'yi aç/).length).toBeGreaterThanOrEqual(2);
    const link = screen.getAllByRole('link', { name: 'Yönetim paneline git' })[0]!;
    expect(link.getAttribute('href')).toBe('/panel/');
  });

  it('aynı nedenle düşen bölümler tek uyarı gösterir', async () => {
    installMock();
    vi.stubGlobal('fetch', () => Promise.resolve(new Response(JSON.stringify({ code: 'UPSTREAM', detail: 'x' }), { status: 502, headers: { 'content-type': 'application/json' } })));
    mount(<Discover />, '/kesif');
    const alerts = await screen.findAllByRole('alert', {}, T);
    await new Promise((r) => setTimeout(r, 300));
    expect(screen.getAllByRole('alert')).toHaveLength(1);
    expect(within(alerts[0]!).getByRole('button', { name: 'Yeniden dene' })).toBeTruthy();
  });

  it('isTmdbMissing yalnız 409 TMDB_NOT_CONFIGURED', () => {
    expect(isTmdbMissing(new ApiError(409, { code: 'TMDB_NOT_CONFIGURED', detail: 'x' }))).toBe(true);
    expect(isTmdbMissing(new ApiError(409, { code: 'BASKA', detail: 'x' }))).toBe(false);
    expect(isTmdbMissing(new Error('x'))).toBe(false);
  });
});

describe('Özetler', () => {
  it('yıl özeti: yıl kapağı, yıl cümlesi, en çoklar, değişim, en yoğun zamanlar, seri, Wrapped', async () => {
    installMock();
    const { container } = mount(<Summaries />, '/ozetler?period=2026');
    expect(await screen.findByRole('heading', { name: 'Yılın en çokları' }, T)).toBeTruthy();
    expect(container.querySelector('.sm-cover__year')?.textContent).toBe('2026');
    expect(container.querySelector('.sm-cover .ov-sentence')?.textContent).toMatch(/^2026'da .*müzik dinledin/);
    expect(screen.getByRole('link', { name: '2026 sunumunu aç' })).toBeTruthy();
    expect(container.querySelectorAll('.sm-top').length).toBeGreaterThanOrEqual(4);
    expect(screen.getByRole('heading', { name: 'Geçen döneme göre' })).toBeTruthy();
    expect(screen.getByRole('heading', { name: 'Ay ay yılın' })).toBeTruthy();
    expect(await screen.findByText('yıl için saat dökümü yok', {}, T)).toBeTruthy();
  });

  it('ay ya da gün seçiliyse o yıla çevrilir (ay özeti Genel bakış\'tadır)', async () => {
    installMock();
    const { container } = mount(<Summaries />, '/ozetler?period=2026-11-19');
    await waitFor(() => expect(screen.getByTestId('where').textContent).toBe('/ozetler?period=2026'));
    await waitFor(() => expect(container.querySelector('.sm-cover__year')?.textContent).toBe('2026'), T);
  });

  it('boş ve hata', async () => {
    installMock({ senaryo: 'bos' });
    const a = mount(<Summaries />, '/ozetler?period=2026');
    expect(await screen.findByText('Bu dönemde özet çıkarılacak veri yok', {}, T)).toBeTruthy();
    a.unmount();
    installMock({ senaryo: 'hata' });
    mount(<Summaries />, '/ozetler?period=2026');
    expect((await screen.findAllByRole('alert', {}, T)).length).toBeGreaterThan(0);
  });

  it('computePeaks en yoğun gün, hafta günü ve saati bulur', () => {
    const row = (date: string, hour: number | null, listen: number): StatsSeriesRow => ({
      counts: {}, date, end: '', key: hour === null ? date : `${date}T${String(hour).padStart(2, '0')}`, seconds: { listen }, start: '',
    });
    const days = [row('2026-11-16', null, 100), row('2026-11-17', null, 900), row('2026-11-18', null, 50)];
    const hours = [row('2026-11-17', 21, 800), row('2026-11-17', 9, 100), row('2026-11-16', 21, 100)];
    const p = computePeaks(days, hours);
    expect(p.day).toEqual({ date: '2026-11-17', value: 900 });
    expect(p.weekdays[1]).toBe(900);
    expect(p.hour).toBe(21);
    expect(computePeaks(days, null).hour).toBeNull();
  });
});
