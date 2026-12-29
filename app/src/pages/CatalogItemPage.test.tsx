import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MemoryRouter, Route, Routes } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { MediaItemChildren, MediaItemDetail, MediaItemHistory } from '../api/types';
import { clearQueryCache } from '../api/useQuery';
import { CatalogItemPage } from './CatalogItemPage';

const mocks = vi.hoisted(() => ({
  getCatalogItem: vi.fn(),
  getCatalogChildren: vi.fn(),
  getCatalogHistory: vi.fn(),
  isEn: false,
}));

vi.mock('../api/endpoints', () => ({
  getCatalogItem: (...args: unknown[]) => mocks.getCatalogItem(...args),
  getCatalogChildren: (...args: unknown[]) => mocks.getCatalogChildren(...args),
  getCatalogHistory: (...args: unknown[]) => mocks.getCatalogHistory(...args),
}));

vi.mock('../lib/i18n', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../lib/i18n')>();
  return {
    ...actual,
    L: (tr: string, en: string) => (mocks.isEn ? en : tr),
    plural: (n: number, one: string, many: string) => (n === 1 ? one : many),
    locale: () => (mocks.isEn ? 'en-US' : 'tr-TR'),
    isEn: () => mocks.isEn,
  };
});

const SHOW_DETAIL: MediaItemDetail = {
  id: 'cat-show-s01',
  kind: 'show',
  title: 'Karanlık Yamaç',
  subtitle: '2 sezon · 6 bölüm',
  release_year: 2022,
  identifiers: [
    { scheme: 'tmdb', value: '7001' },
    { scheme: 'imdb', value: 'tt0007001' },
  ],
  metadata: {
    overview: 'Küçük bir topluluğun sırları açığa çıkar.',
    tagline: 'Sessizliğin ardındaki gerçek.',
    genres: ['Drama', 'Gerilim'],
    attribution: 'Veri kaynağı: yapay harness kataloğu',
  },
  children_summary: { season_count: 2, episode_count: 6 },
  history_summary: {
    count: 6,
    total_seconds: 16200,
    first_at: '2025-10-01T20:00:00Z',
    last_at: '2025-10-22T20:00:00Z',
  },
  review: {
    kind: 'show',
    item_key: 'tmdb:7001',
    title: 'Karanlık Yamaç',
    rating: 9,
    body: 'Sezon finalindeki beklenmedik dönüş.',
    spoiler: true,
    visibility: 'private',
    created_at: '2025-10-05T19:00:00Z',
    updated_at: '2025-10-22T21:00:00Z',
  },
  created_at: 1760000000,
  updated_at: 1761000000,
};

const SEASONS_LIST: MediaItemChildren = {
  parent_id: 'cat-show-s01',
  season: null,
  items: [
    { id: 'cat-season-s01-1', kind: 'season', title: 'Sezon 1', subtitle: '3 bölüm', release_year: 2022, position: 1, play_count: 3, total_seconds: 8100, last_at: '2025-10-10T20:00:00Z' },
    { id: 'cat-season-s01-2', kind: 'season', title: 'Sezon 2', subtitle: '3 bölüm', release_year: 2023, position: 2, play_count: 3, total_seconds: 8100, last_at: '2025-10-22T20:00:00Z' },
  ],
};

const SEASON_2_EPS: MediaItemChildren = {
  parent_id: 'cat-show-s01',
  season: 2,
  items: [
    { id: 'cat-ep-s01-2-1', kind: 'episode', title: 'Eşik II', subtitle: 'S02E01', release_year: 2023, position: 1, play_count: 1, total_seconds: 2700, last_at: '2025-10-20T20:00:00Z' },
  ],
};

const HIST_PAGE_1: MediaItemHistory = {
  media_item_id: 'cat-show-s01',
  items: [
    { id: 'h1', type: 'watch', source: 'trakt', title: 'Eşik', subtitle: 'S01E01', started_at: '2025-10-22T20:00:00Z', duration_s: 2700 },
  ],
  next_cursor: 'off:1',
};

const HIST_PAGE_2: MediaItemHistory = {
  media_item_id: 'cat-show-s01',
  items: [
    { id: 'h2', type: 'watch', source: 'trakt', title: 'Kırık Ayna', subtitle: 'S01E02', started_at: '2025-10-18T20:00:00Z', duration_s: 2700 },
  ],
  next_cursor: null,
};

function renderAt(path = '/katalog/cat-show-s01') {
  return render(
    <MemoryRouter initialEntries={[path]}>
      <Routes>
        <Route path="/katalog/:id" element={<CatalogItemPage />} />
        <Route path="/ara" element={<div>Ara sayfası</div>} />
        <Route path="/incelemeler" element={<div>İncelemeler sayfası</div>} />
      </Routes>
    </MemoryRouter>,
  );
}

describe('CatalogItemPage', () => {
  beforeEach(() => {
    clearQueryCache();
    mocks.isEn = false;
    mocks.getCatalogItem.mockReset();
    mocks.getCatalogChildren.mockReset();
    mocks.getCatalogHistory.mockReset();
  });

  afterEach(() => {
    cleanup();
  });

  it('detay, harici kimlikler, inceleme özeti, sezon seçici ve tarihçe sayfalamasını gösterir', async () => {
    mocks.getCatalogItem.mockResolvedValue(SHOW_DETAIL);
    mocks.getCatalogChildren.mockImplementation((_id: string, p: { season?: number }) => (
      Promise.resolve(p.season === 2 ? SEASON_2_EPS : SEASONS_LIST)
    ));
    mocks.getCatalogHistory.mockImplementation((_id: string, p: { cursor?: string }) => (
      Promise.resolve(p.cursor === 'off:1' ? HIST_PAGE_2 : HIST_PAGE_1)
    ));

    renderAt();

    expect(await screen.findByRole('heading', { name: 'Karanlık Yamaç' })).toBeTruthy();
    expect(screen.getByText('TMDB')).toBeTruthy();
    expect(screen.getByText('7001')).toBeTruthy();
    expect(screen.getByText('IMDB')).toBeTruthy();
    expect(screen.getByText('tt0007001')).toBeTruthy();
    expect(screen.getByText('6 izleme')).toBeTruthy();
    expect(screen.getAllByText('9/10')).toHaveLength(2);
    expect(screen.getByRole('button', { name: /Spoiler/i })).toBeTruthy();

    // Alt öğeler: başlangıçta sezonlar
    expect(await screen.findByRole('link', { name: /Sezon 1/i })).toBeTruthy();

    // Sezon 2 seçildiğinde `?season=2` gönderilir ve bölümler listelenir
    fireEvent.click(screen.getByRole('button', { name: 'Sezon 2' }));
    await waitFor(() => {
      expect(mocks.getCatalogChildren).toHaveBeenCalledWith(
        'cat-show-s01',
        { season: 2 },
        expect.anything(),
      );
    });
    const epLink = await screen.findByRole('link', { name: /Eşik II/i });
    expect(epLink.getAttribute('href')).toBe('/katalog/cat-ep-s01-2-1');

    // Tarihçe sayfalaması
    expect(await screen.findByText('Eşik')).toBeTruthy();
    const loadMore = screen.getByRole('button', { name: 'Daha fazla yükle' });
    fireEvent.click(loadMore);
    await waitFor(() => {
      expect(mocks.getCatalogHistory).toHaveBeenCalledWith(
        'cat-show-s01',
        expect.objectContaining({ cursor: 'off:1' }),
        expect.anything(),
      );
    });
    expect(await screen.findByText('Kırık Ayna')).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Daha fazla yükle' })).toBeNull();
  });

  it('İngilizce etiketlerle çalışır', async () => {
    mocks.isEn = true;
    mocks.getCatalogItem.mockResolvedValue({ ...SHOW_DETAIL, review: null });
    mocks.getCatalogChildren.mockResolvedValue(SEASONS_LIST);
    mocks.getCatalogHistory.mockResolvedValue({ ...HIST_PAGE_1, next_cursor: null });

    renderAt();

    expect(await screen.findByRole('heading', { name: 'Karanlık Yamaç' })).toBeTruthy();
    expect(screen.getByText('Seasons & episodes')).toBeTruthy();
    expect(screen.getByText('Personal timeline')).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Season 2' })).toBeTruthy();
  });
});
