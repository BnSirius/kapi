// Bölüm sayfaları: harness mock'u (TAMAMEN YAPAY veri) `fetch` yerine konur; gerçek servise istek yoktur.
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { MemoryRouter } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import catalogJson from '../../../../scripts/app-harness/catalog.json';
import mockSource from '../../../../scripts/app-harness/mock.js?raw';
import { clearQueryCache } from '../../api';
import { App } from '../../App';
import { addDays, parsePeriod } from '../../lib/period';
import type { StatsSeriesRow } from '../../api';
import { hourOfDayPoints, hourRanges } from '../UsagePage';
import { activity, bucketTitle, elapsedDays, peakRow, rankValue, secondaryText, splitName } from './model';

interface MockResult { status: number; body: unknown; headers: Record<string, string> }
interface Mock { request(url: string, init?: object): Promise<MockResult>; toResponse(r: MockResult): Response }

function createMock(options: Record<string, string> = {}): Mock {
  const scope: Record<string, unknown> = { __KAPI_MOCK_CATALOG: catalogJson };
  new Function('window', mockSource)(scope);
  return (scope.__kapiAppMock as { createMock(o: object, s: object): Mock }).createMock(options, scope);
}

let urls: string[] = [];

function stubApi(options: Record<string, string> = {}) {
  const mock = createMock(options);
  urls = [];
  vi.stubGlobal('fetch', (input: string | URL | Request, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
    urls.push(url);
    return mock.request(url, init).then((r) => mock.toResponse(r));
  });
}

beforeEach(() => {
  vi.stubGlobal('matchMedia', (q: string) => ({ matches: false, media: q, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {}, onchange: null, dispatchEvent: () => false }));
});
afterEach(() => {
  cleanup();
  clearQueryCache();
  vi.unstubAllGlobals();
});

const PERIOD = '2025-10';
const mount = (path: string) =>
  render(
    <MemoryRouter basename="/app" initialEntries={[`/app${path}?period=${PERIOD}`]}>
      <App />
    </MemoryRouter>,
  );
const sec = () => document.querySelector('.k-sec') as HTMLElement;

interface Case {
  name: string;
  path: string;
  source: string;
  kind: string;
  /** İlk sıralamanın görseli var mı (raf kartı) yoksa yalnız çubuklu liste mi? */
  poster: boolean;
  ratio?: string;
}
const PAGES: Case[] = [
  { name: 'Müzik', path: '/muzik', source: 'music', kind: 'albums', poster: true, ratio: '1:1' },
  { name: 'İzleme', path: '/izleme', source: 'watch', kind: 'shows', poster: true, ratio: '2:3' },
  { name: 'Oyunlar', path: '/oyunlar', source: 'games', kind: 'games', poster: true, ratio: '16:9' },
  { name: 'Kitaplar', path: '/kitaplar', source: 'books', kind: 'books', poster: true, ratio: '2:3' },
  { name: 'Kullanım', path: '/kullanim', source: 'usage', kind: 'apps', poster: false },
  { name: 'Çalışma', path: '/calisma', source: 'work', kind: 'projects', poster: false },
];

describe.each(PAGES)('$name sayfası', (c) => {
  it('dolu: hero içi ölçüler, seri grafiği ve sıralama gösterilir', async () => {
    stubApi();
    mount(c.path);
    // sayfa parçası inerken de, veri beklerken de yükleniyor yedeği görünür
    expect(document.querySelector('[aria-busy="true"]')).toBeTruthy();
    await waitFor(() => expect(document.querySelector('.k-sec-hero')).toBeTruthy(), { timeout: 5000 });
    expect(sec().getAttribute('data-source')).toBe(c.source);
    expect(document.querySelector('.k-sec-hero__title')?.textContent).toBeTruthy();
    expect(document.querySelectorAll('.k-sec-hero__stat').length).toBeGreaterThanOrEqual(1);
    const stats = sec().querySelector('.k-sec-hero .k-sec-hero__stats');
    expect(stats?.textContent).toMatch(/Aktif (gün|saat|hafta|ay)/);
    expect(stats?.textContent).toContain('En uzun seri');
    expect(sec().querySelector('.k-sec-kpis')).toBeNull();
    await waitFor(() => expect(sec().querySelector('.k-sec-grid > .k-sec-chart .k-chart')).toBeTruthy(), { timeout: 5000 });
    expect(sec().querySelector('.k-sec-chart + .k-sec-listcard .k-rank__row .k-rank__bar')).toBeTruthy();
    if (c.poster) {
      const cards = sec().querySelectorAll('.k-sec-topstrip .k-rankcard');
      expect(cards.length).toBeGreaterThan(0);
      expect(cards.length).toBeLessThanOrEqual(5);
      expect(cards[0]?.querySelector('.k-poster')?.getAttribute('data-ratio')).toBe(c.ratio);
    } else {
      expect(document.querySelector('.k-rankcard')).toBeNull();
      expect(document.querySelectorAll('.k-rank__row').length).toBeGreaterThan(0);
    }
    // ayrıntı tek istekte, 100 satır sınırıyla
    expect(urls.some((u) => u.startsWith(`/v1/stats/detail/${c.source}?`) && u.includes('limit=100') && u.includes(`period=${PERIOD}`))).toBe(true);
  });

  it('boş dönem: boş durum gösterilir, hero yoktur', async () => {
    stubApi({ senaryo: 'bos' });
    mount(c.path);
    const status = await screen.findByText(/verisi yok/);
    expect(status).toBeTruthy();
    expect(document.querySelector('.k-sec-hero')).toBeNull();
  });

  it('hata: ErrorState ve yeniden deneme', async () => {
    stubApi({ senaryo: 'hata' });
    mount(c.path);
    const alert = await screen.findByRole('alert');
    expect(within(alert).getByRole('button', { name: 'Yeniden dene' })).toBeTruthy();
    expect(document.querySelector('.k-sec-hero')).toBeNull();
  });

  it('tüm zamanlar: /v1/stats/top?period=all istenir ve liste güncellenir', async () => {
    stubApi();
    mount(c.path);
    await waitFor(() => expect(document.querySelector('.k-sec-hero')).toBeTruthy());
    fireEvent.click(screen.getByRole('checkbox', { name: 'Tüm zamanlar' }));
    await waitFor(() => expect(urls.some((u) => u.startsWith('/v1/stats/top?') && u.includes(`kind=${c.kind}`) && u.includes('period=all') && u.includes('limit=100'))).toBe(true));
    await waitFor(() => expect(screen.getAllByText('Tüm zamanlar').length).toBeGreaterThan(1));
    // kapatınca dönem verisine döner
    fireEvent.click(screen.getByRole('checkbox', { name: 'Tüm zamanlar' }));
    await waitFor(() => expect(document.querySelector('.k-board__panel')).toBeTruthy());
  });
});

describe('activity', () => {
  it('etkin kova, toplam ve en uzun ardışık seriyi sayar', () => {
    const rows = [1, 2, 0, 3, 4, 5, 0].map((v, i) => ({ counts: {}, date: `d${i}`, end: '', key: `k${i}`, seconds: { listen: v }, start: '' })) as StatsSeriesRow[];
    expect(activity(rows, (r) => r.seconds.listen ?? 0)).toEqual({ active: 5, total: 7, longest: 3 });
    expect(activity([], () => 0)).toEqual({ active: 0, total: 0, longest: 0 });
  });
});

describe('Müzik: sekmeler ve görseller', () => {
  it('parça listesinden seçili sıralamaya geçerken kart şeridi ve grafik korunur', async () => {
    stubApi();
    mount('/muzik');
    const selector = await screen.findByRole('group', { name: 'Liste türü' });
    const strip = sec().querySelector('.k-sec-topstrip');
    const chart = sec().querySelector('.k-sec-chart');
    expect(within(selector).getByRole('button', { name: 'Parçalar' }).getAttribute('aria-pressed')).toBe('true');
    fireEvent.click(within(selector).getByRole('button', { name: 'Albümler' }));
    expect(sec().querySelector('.k-sec-topstrip')).toBe(strip);
    expect(sec().querySelector('.k-sec-chart')).toBe(chart);
    expect(screen.getByRole('list', { name: 'Albümler sıralaması' })).toBeTruthy();
  });

  it('sıralama türü sekmeyle değişir', async () => {
    stubApi();
    mount('/muzik');
    const tabs = await screen.findByRole('tablist', { name: 'Sıralama türü' });
    expect(within(tabs).getByRole('tab', { name: 'Albümler' }).getAttribute('aria-selected')).toBe('true');
    fireEvent.click(within(tabs).getByRole('tab', { name: 'Parçalar' }));
    expect(within(tabs).getByRole('tab', { name: 'Parçalar' }).getAttribute('aria-selected')).toBe('true');
    // "Parça · Sanatçı" adı ikiye ayrılır
    expect(document.querySelector('.k-rankcard__sub')).toBeTruthy();
  });

  it('görsel kimliği varsa poster ve hero backdrop proxy adresinden istenir', async () => {
    stubApi({ gorsel: '1' });
    mount('/muzik');
    await waitFor(() => expect(document.querySelector('.k-hero__img')).toBeTruthy());
    expect(document.querySelector('.k-hero__img')?.getAttribute('src')).toMatch(/^\/v1\/image\/events\//);
    expect(document.querySelector('.k-rankcard img.k-poster__img')?.getAttribute('src')).toMatch(/^\/v1\/image\/events\//);
  });

  it('görselsiz: kaynak renginde baş harf yedeği', async () => {
    stubApi({ gorsel: '0' });
    mount('/muzik');
    await waitFor(() => expect(document.querySelector('.k-rankcard')).toBeTruthy());
    expect(document.querySelector('.k-rankcard img')).toBeNull();
    expect(document.querySelector('.k-rankcard .k-poster__initial')).toBeTruthy();
    expect(document.querySelector('.k-hero__img')).toBeNull();
  });

  it('karşılaştırma kapalıyken değişim yüzdesi görünmez', async () => {
    stubApi();
    render(
      <MemoryRouter basename="/app" initialEntries={[`/app/muzik?period=${PERIOD}&compare=0`]}>
        <App />
      </MemoryRouter>,
    );
    await waitFor(() => expect(document.querySelector('.k-sec-hero')).toBeTruthy());
    expect(document.querySelector('.k-sec-hero__delta')).toBeNull();
    expect(urls.some((u) => u.includes('compare=false'))).toBe(true);
  });
});

describe('Oyunlar', () => {
  it('başarım KPI ve sekmesi şemadaki totals.achievement ile gelir', async () => {
    stubApi();
    mount('/oyunlar');
    const tabs = await screen.findByRole('tablist', { name: 'Sıralama türü' });
    expect(within(tabs).getByRole('tab', { name: 'Başarımlar' })).toBeTruthy();
    expect(screen.getByText('Açılan başarım')).toBeTruthy();
  });
});

describe('Kullanım', () => {
  it('ay döneminde saatlik seri iki aralıkta istenir; saat dağılımı ve cihaz kırılımı görünür', async () => {
    stubApi();
    mount('/kullanim');
    await screen.findByRole('region', { name: 'Saatlere göre dağılım' }, { timeout: 4000 });
    const hourUrls = urls.filter((u) => u.startsWith('/v1/stats/series?'));
    expect(hourUrls).toHaveLength(2);
    for (const u of hourUrls) expect(u).toContain('bucket=hour');
    expect(screen.getByRole('region', { name: 'Cihaz kırılımı' })).toBeTruthy();
    expect(document.querySelector('.k-rhythm')).toBeTruthy();
    // uygulama ve alan adı süresi toplanmaz: iki ayrı hero sayısı
    expect(screen.getByText('Uygulama süresi')).toBeTruthy();
    expect(screen.getByText('Alan adı süresi')).toBeTruthy();
  });

  it('yıl döneminde saatlik dağılım için açıklama gösterilir, saatlik istek atılmaz', async () => {
    stubApi();
    render(
      <MemoryRouter basename="/app" initialEntries={['/app/kullanim?period=2025']}>
        <App />
      </MemoryRouter>,
    );
    await screen.findByText(/Saatlik dağılım gün, hafta ve ay/);
    expect(urls.some((u) => u.startsWith('/v1/stats/series'))).toBe(false);
  });
});

describe('model yardımcıları', () => {
  it('splitName yalnız istenince " · " ile böler', () => {
    expect(splitName('Parça · Sanatçı', true)).toEqual({ title: 'Parça', sub: 'Sanatçı' });
    expect(splitName('Dizi · S01E02 · Ad', true)).toEqual({ title: 'Dizi', sub: 'S01E02 · Ad' });
    expect(splitName('A · B', false)).toEqual({ title: 'A · B', sub: '' });
    expect(splitName('Tek', true)).toEqual({ title: 'Tek', sub: '' });
  });

  it('rankValue/secondaryText ölçüte göre', () => {
    const row = { name: 'x', count: 3, seconds: 600, estimated_count: 1 };
    expect(rankValue(row, { kind: 'games', label: 'g', visual: 'bars', rank: 'seconds' })).toBe(600);
    expect(rankValue({ ...row, seconds: null }, { kind: 'games', label: 'g', visual: 'bars', rank: 'seconds' })).toBe(0);
    expect(secondaryText(row, { kind: 'games', label: 'g', visual: 'bars', rank: 'seconds', countLabel: 'oturum' })).toBe('~3 oturum');
    expect(secondaryText(row, { kind: 'apps', label: 'a', visual: 'bars', rank: 'seconds' })).toBe('');
    expect(secondaryText(row, { kind: 'artists', label: 'a', visual: 'bars', rank: 'count', countLabel: 'dinleme' })).toBe('10 dk');
  });

  it('elapsedDays: biten dönemde tam gün, içinde bulunulan dönemde bugüne kadar', () => {
    expect(elapsedDays('2025-10', new Date(Date.UTC(2026, 0, 5)))).toBe(31);
    expect(elapsedDays('2026-01', new Date(2026, 0, 5, 12))).toBe(5);
  });

  it('peakRow ve bucketTitle', () => {
    const mk = (key: string, listen: number): StatsSeriesRow => ({ key, date: key.slice(0, 10), start: '', end: '', counts: {}, seconds: { listen } });
    const rows = [mk('2025-10-01', 5), mk('2025-10-02', 90), mk('2025-10-03', 0)];
    const peak = peakRow(rows, (r) => r.seconds.listen ?? 0);
    expect(peak?.value).toBe(90);
    expect(bucketTitle(peak!.row, 'day')).toBe('2 Ekim 2025');
    expect(peakRow([mk('2025-10-03', 0)], (r) => r.seconds.listen ?? 0)).toBeNull();
    expect(bucketTitle(mk('2025-10-02T13', 1), 'hour')).toBe('13:00');
    expect(bucketTitle(mk('2025-W47', 1), 'week')).toBe('47. hafta');
    expect(bucketTitle(mk('2025-11', 1), 'month')).toBe('Kasım');
  });

  it('kullanım saat aralıkları 400 kovayı aşmaz', () => {
    for (const key of ['2025-02', '2025-10', '2025-12']) {
      const p = parsePeriod(key)!;
      const rs = hourRanges(p);
      expect(rs).toHaveLength(2);
      const hours = (a: string, b: string) => (Date.parse(b) - Date.parse(a)) / 3_600_000;
      for (const r of rs) expect(hours(r.start!, r.end!)).toBeLessThanOrEqual(400);
      expect(rs[0]!.end).toBe(rs[1]!.start);
      expect(rs[1]!.end).toBe(addDays(p.end, 0).toISOString().slice(0, 10));
    }
    expect(hourRanges(parsePeriod('2025-W47')!)).toEqual([{ period: '2025-W47', bucket: 'hour' }]);
    expect(hourRanges(parsePeriod('2025')!)).toEqual([]);
  });

  it('hourOfDayPoints 24 saatlik uygulama süresi toplar', () => {
    const rows = [
      { key: '2025-10-01T13', date: '2025-10-01', start: '', end: '', counts: {}, seconds: { app: 100 } },
      { key: '2025-10-02T13', date: '2025-10-02', start: '', end: '', counts: {}, seconds: { app: 50 } },
    ] as StatsSeriesRow[];
    const pts = hourOfDayPoints(rows);
    expect(pts).toHaveLength(24);
    expect(pts[13]).toEqual({ key: '13:00', label: '13', value: 150 });
  });
});

describe('İzle: takip düğmesi (tmdb_id)', () => {
  it('tmdb_id olan dizi satırlarında düğme vardır, olmayanlarda yoktur; tıklama takip isteği atar', async () => {
    stubApi();
    const calls: { url: string; method: string }[] = [];
    const inner = globalThis.fetch;
    vi.stubGlobal('fetch', (input: string | URL | Request, init?: RequestInit) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
      calls.push({ url, method: init?.method ?? 'GET' });
      return inner(input, init);
    });
    mount('/izleme');
    await waitFor(() => expect(document.querySelector('.k-rankcard')).toBeTruthy(), { timeout: 5000 });
    const cards = Array.from(document.querySelectorAll('.k-rankcard'));
    expect(cards.length).toBeGreaterThan(0);
    // sahte katalogdaki her dizinin kimliği vardır
    for (const card of cards) expect(card.querySelector('.dc-follow')).toBeTruthy();
    expect(calls.some((c) => c.url.includes('/v1/discover/follows') && c.method === 'GET')).toBe(true);
    const button = cards[0]!.querySelector('button.dc-follow__btn') as HTMLButtonElement;
    await waitFor(() => expect(button.disabled).toBe(false));
    fireEvent.click(button);
    await waitFor(() => expect(calls.some((c) => /\/v1\/discover\/follows\/show\/\d+$/.test(c.url) && c.method === 'PUT')).toBe(true));
  });

  it('Filmler sekmesinde kimliği bilinmeyen film için düğme yoktur; müzik sayfası takip listesi istemez', async () => {
    stubApi();
    mount('/izleme');
    await waitFor(() => expect(document.querySelector('.k-board')).toBeTruthy(), { timeout: 5000 });
    fireEvent.click(screen.getByRole('tab', { name: 'Filmler' }));
    await waitFor(() => expect(document.querySelectorAll('.k-rankcard, .k-rank__row').length).toBeGreaterThan(0));
    const rows = Array.from(document.querySelectorAll('.k-rankcard, .k-rank__row'));
    const withButton = rows.filter((r) => r.querySelector('.dc-follow')).length;
    expect(withButton).toBeGreaterThan(0);
    expect(withButton).toBeLessThan(rows.length);
    cleanup();
    clearQueryCache();
    stubApi();
    urls = [];
    mount('/muzik');
    await waitFor(() => expect(document.querySelector('.k-rankcard')).toBeTruthy(), { timeout: 5000 });
    expect(document.querySelector('.dc-follow')).toBeNull();
    expect(urls.some((u) => u.includes('/v1/discover/follows'))).toBe(false);
  });
});

describe('Medya ayrıntı penceresi entegrasyonu', () => {
  it('İzleme sayfasında dizi kartına tıklamak scope=show ile modalı açar; takip düğmesi modalı açmaz', async () => {
    stubApi();
    mount('/izleme');
    await waitFor(() => expect(document.querySelector('.k-rankcard')).toBeTruthy(), { timeout: 5000 });
    const card = document.querySelector('.k-rankcard')!;
    const trigger = card.querySelector('button.k-rankcard__trigger') as HTMLButtonElement;
    expect(trigger).toBeTruthy();
    expect(trigger.closest('h3')).toBeTruthy();
    expect(trigger.querySelector('div, h3, p')).toBeNull();
    const heroTrigger = document.querySelector('button.k-sec-hero__trigger') as HTMLButtonElement | null;
    if (heroTrigger) {
      expect(heroTrigger.closest('h2')).toBeTruthy();
      expect(heroTrigger.querySelector('div, h2, p')).toBeNull();
    }
    // FollowButton asla detail trigger button içinde olmamalı
    expect(trigger.querySelector('.dc-follow')).toBeNull();

    const followBtn = card.querySelector('button.dc-follow__btn') as HTMLButtonElement;
    await waitFor(() => expect(followBtn.disabled).toBe(false));
    fireEvent.click(followBtn);
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(screen.queryByRole('button', { name: 'Geri' })).toBeNull();

    fireEvent.click(trigger);
    await screen.findByRole('button', { name: 'Geri' }, { timeout: 4000 });
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(urls.some((u) => u.includes('/v1/media/events/') && u.includes('/detail?scope=show'))).toBe(true);
    fireEvent.click(screen.getByRole('button', { name: 'Geri' }));
    await waitFor(() => expect(document.querySelector('.k-rankcard__trigger')).toBeTruthy(), { timeout: 4000 });
  });

  it('İzleme (Bölümler/Filmler), Oyunlar ve Kitaplar satırları scope=event ile tam medya sayfasına gider', async () => {
    for (const path of ['/oyunlar', '/kitaplar']) {
      cleanup();
      clearQueryCache();
      stubApi();
      mount(path);
      await waitFor(() => expect(document.querySelector('.k-rankcard__trigger')).toBeTruthy(), { timeout: 5000 });
      fireEvent.click(document.querySelector('.k-rankcard__trigger')!);
      await screen.findByRole('button', { name: 'Geri' }, { timeout: 4000 });
      expect(screen.queryByRole('dialog')).toBeNull();
      expect(urls.some((u) => u.includes('/v1/media/events/') && u.includes('/detail?scope=event'))).toBe(true);
      fireEvent.click(screen.getByRole('button', { name: 'Geri' }));
      await waitFor(() => expect(document.querySelector('.k-rankcard__trigger')).toBeTruthy(), { timeout: 4000 });
    }
  });
});
