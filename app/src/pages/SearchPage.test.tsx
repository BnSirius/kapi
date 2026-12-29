import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MemoryRouter, Route, Routes, useLocation } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { CatalogSearchResult } from '../api/types';
import { clearQueryCache } from '../api/useQuery';
import { SearchPage } from './SearchPage';

const mocks = vi.hoisted(() => ({
  searchCatalog: vi.fn(),
  isEn: false,
}));

vi.mock('../api/endpoints', () => ({
  searchCatalog: (...args: unknown[]) => mocks.searchCatalog(...args),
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

function Where() {
  const l = useLocation();
  return <output data-testid="where">{l.pathname + l.search}</output>;
}

function renderAt(path = '/ara') {
  return render(
    <MemoryRouter initialEntries={[path]}>
      <Routes>
        <Route path="/ara" element={<><SearchPage /><Where /></>} />
        <Route path="/katalog/:id" element={<div>Katalog sayfası</div>} />
        <Route path="/incelemeler" element={<div>İncelemeler sayfası</div>} />
      </Routes>
    </MemoryRouter>,
  );
}

const SAMPLE_RESULT: CatalogSearchResult = {
  query: 'kıyı',
  items: [
    { id: 'cat-movie-w01', kind: 'movie', title: 'Kırık Pusula', subtitle: '2021', release_year: 2021 },
    { id: 'cat-artist-01', kind: 'artist', title: 'Mavi Kıyı Orkestrası', subtitle: '2 albüm', release_year: null },
  ],
  reviews: [
    {
      kind: 'movie',
      item_key: 'tmdb:8001',
      title: 'Kırık Pusula',
      rating: 8,
      body: 'Final sahnesi sürprizli.',
      spoiler: true,
      visibility: 'public',
      created_at: '2025-10-15T18:00:00Z',
      updated_at: '2025-10-18T20:00:00Z',
    },
  ],
};

describe('SearchPage', () => {
  beforeEach(() => {
    clearQueryCache();
    mocks.isEn = false;
    mocks.searchCatalog.mockReset();
  });

  afterEach(() => {
    cleanup();
  });

  it('boş sorguda yardımcı boş durum gösterir ve istek atmaz', () => {
    renderAt('/ara');
    expect(screen.getByText('Bir başlık, sanatçı ya da inceleme ara')).toBeTruthy();
    expect(mocks.searchCatalog).not.toHaveBeenCalled();
  });

  it('debounced arama yapar, katalog kartlarını ve spoiler korumalı incelemeleri gösterir', async () => {
    mocks.searchCatalog.mockResolvedValue(SAMPLE_RESULT);
    renderAt('/ara');

    const input = screen.getByRole('searchbox', { name: 'Arama sorgusu' });
    fireEvent.change(input, { target: { value: 'kıyı' } });

    await waitFor(() => {
      expect(mocks.searchCatalog).toHaveBeenCalledWith(
        expect.objectContaining({ q: 'kıyı', limit: 50 }),
        expect.anything(),
      );
    });

    const itemLink = await screen.findByRole('link', { name: /Kırık Pusula/i });
    expect(itemLink.getAttribute('href')).toBe('/katalog/cat-movie-w01');
    expect(screen.getByRole('link', { name: /Mavi Kıyı Orkestrası/i }).getAttribute('href')).toBe('/katalog/cat-artist-01');
    expect(screen.getByText('8/10')).toBeTruthy();
    expect(screen.getByRole('button', { name: /Spoiler içerir/i })).toBeTruthy();
    expect(screen.getByRole('link', { name: 'İncelemelerde aç' }).getAttribute('href')).toBe('/incelemeler');
  });

  it('tür filtresi chipleri ve müzik filtresi doğru çalışır', async () => {
    mocks.searchCatalog.mockResolvedValue(SAMPLE_RESULT);
    renderAt('/ara?q=kıyı');

    await screen.findByRole('link', { name: /Mavi Kıyı Orkestrası/i });

    fireEvent.click(screen.getByRole('button', { name: 'Film' }));
    await waitFor(() => {
      expect(mocks.searchCatalog).toHaveBeenCalledWith(
        expect.objectContaining({ q: 'kıyı', kind: 'movie', limit: 30 }),
        expect.anything(),
      );
    });

    fireEvent.click(screen.getByRole('button', { name: 'Müzik' }));
    await waitFor(() => {
      expect(screen.getByRole('group', { name: 'Müzik alt filtresi' })).toBeTruthy();
    });
    // Müzik filtresi film öğesini ve incelemeleri gizler, sanatçıyı gösterir.
    expect(screen.queryByRole('link', { name: /Kırık Pusula/i })).toBeNull();
    expect(screen.getByRole('link', { name: /Mavi Kıyı Orkestrası/i })).toBeTruthy();
    expect(screen.queryByRole('link', { name: 'İncelemelerde aç' })).toBeNull();
  });

  it('İngilizce etiketleri doğru gösterir', () => {
    mocks.isEn = true;
    renderAt('/ara');
    expect(screen.getByRole('heading', { name: 'Search catalog' })).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Movies' })).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Music' })).toBeTruthy();
  });
});
