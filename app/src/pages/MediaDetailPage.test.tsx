import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MemoryRouter, Route, Routes } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { MediaEventDetail, ReviewItem } from '../api/types';
import { MediaDetailPage } from './MediaDetailPage';

const mocks = vi.hoisted(() => ({
  getMediaEventDetail: vi.fn(),
  upsertReview: vi.fn(),
  deleteReview: vi.fn(),
  useSession: vi.fn(),
  isEn: false,
}));

vi.mock('../api/endpoints', () => ({
  getMediaEventDetail: (...args: unknown[]) => mocks.getMediaEventDetail(...args),
  upsertReview: (...args: unknown[]) => mocks.upsertReview(...args),
  deleteReview: (...args: unknown[]) => mocks.deleteReview(...args),
  eventImageUrl: (id: string) => `/v1/image/events/${id}`,
}));

vi.mock('../api/hooks', async () => {
  const actual = await vi.importActual<typeof import('../api/hooks')>('../api/hooks');
  return {
    ...actual,
    useSession: () => mocks.useSession(),
    useCanWriteSession: () => {
      const s = mocks.useSession().data;
      return Boolean(s?.authenticated && (s.kind === 'owner' || s.kind === 'local') && s.read_only !== true);
    },
  };
});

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

function makeShowDetail(overrides: Partial<MediaEventDetail> = {}): MediaEventDetail {
  return {
    event_id: 'demo-ep-1',
    media_type: 'show',
    title: 'Kuzey Sinyali',
    subtitle: '2 sezon · 16 bölüm',
    image_event: 'demo-ep-1',
    tmdb_id: 9001,
    metadata: {
      provider: 'tmdb',
      overview: 'Buzul kıyısında kaybolan bir gözlem istasyonunun gizemini araştıran ekip.',
      show_overview: null,
      tagline: 'Sessizlik en yüksek frekanstır.',
      episode_name: null,
      season: null,
      episode: null,
      release_year: 2025,
      genres: ['Bilim Kurgu', 'Gerilim'],
      seasons_count: 2,
      episodes_count: 16,
      duration_s: 3120,
      developer: null,
      author: null,
      platform: null,
      attribution: 'Veri kaynağı: TMDB',
    },
    history: {
      count: 4,
      total_seconds: 12480,
      first_at: '2026-12-20T20:00:00Z',
      last_at: '2026-12-25T21:30:00Z',
      recent: [
        { at: '2026-12-25T21:30:00Z', duration_s: 3120, label: 'S01E02 · Beyaz Gürültü' },
      ],
    },
    review_target: { kind: 'show', item_key: 'tmdb:9001', title: 'Kuzey Sinyali' },
    review: null,
    ...overrides,
  };
}

function renderAt(path = '/medya/demo-ep-1?scope=show') {
  return render(
    <MemoryRouter initialEntries={[path]}>
      <Routes>
        <Route path="/medya/:eventId" element={<MediaDetailPage />} />
        <Route path="/izleme" element={<div>İzleme sayfası</div>} />
        <Route path="/incelemeler" element={<div>İncelemeler arşivi</div>} />
      </Routes>
    </MemoryRouter>,
  );
}

describe('MediaDetailPage', () => {
  beforeEach(() => {
    mocks.isEn = false;
    mocks.getMediaEventDetail.mockReset();
    mocks.upsertReview.mockReset();
    mocks.deleteReview.mockReset();
    mocks.useSession.mockReturnValue({
      data: { authenticated: true, kind: 'owner', read_only: false, locked: false },
      loading: false,
    });
  });

  afterEach(() => {
    cleanup();
  });

  it('tam sayfa dizi ayrıntısını modal olmadan gösterir ve yerinde puan/inceleme kaydeder', async () => {
    mocks.getMediaEventDetail.mockResolvedValueOnce(makeShowDetail());
    const saved: ReviewItem = {
      kind: 'show',
      item_key: 'tmdb:9001',
      title: 'Kuzey Sinyali',
      rating: 9,
      body: 'Atmosferi çok güçlü.',
      spoiler: false,
      visibility: 'public',
      created_at: '2026-12-26T10:00:00Z',
      updated_at: '2026-12-26T10:00:00Z',
    };
    mocks.upsertReview.mockResolvedValueOnce(saved);

    renderAt();

    expect(await screen.findByRole('heading', { name: 'Kuzey Sinyali' })).toBeTruthy();
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(screen.getByText(/Buzul kıyısında kaybolan/)).toBeTruthy();
    expect(screen.getByText('Sessizlik en yüksek frekanstır.')).toBeTruthy();
    expect(screen.getByText('S01E02 · Beyaz Gürültü')).toBeTruthy();
    expect(mocks.getMediaEventDetail).toHaveBeenCalledWith(
      'demo-ep-1',
      expect.objectContaining({ scope: 'show' }),
    );

    fireEvent.click(screen.getByRole('button', { name: '9 / 10' }));
    fireEvent.change(screen.getByRole('textbox'), { target: { value: 'Atmosferi çok güçlü.' } });
    fireEvent.click(screen.getByLabelText(/Herkese açık/i));
    fireEvent.click(screen.getByRole('button', { name: /Kaydet/i }));

    await waitFor(() => {
      expect(mocks.upsertReview).toHaveBeenCalledWith(
        'show',
        'tmdb:9001',
        expect.objectContaining({ rating: 9, body: 'Atmosferi çok güçlü.', visibility: 'public' }),
        expect.anything(),
      );
    });
    expect(await screen.findByText('İnceleme kaydedildi.')).toBeTruthy();
    expect(screen.getByText('9/10')).toBeTruthy();
  });

  it('kitap ayrıntısı ve İngilizce metinleri doğru gösterir', async () => {
    mocks.isEn = true;
    mocks.getMediaEventDetail.mockResolvedValueOnce(
      makeShowDetail({
        event_id: 'b01',
        media_type: 'book',
        title: 'Dune',
        subtitle: 'Frank Herbert',
        metadata: {
          ...makeShowDetail().metadata,
          overview: 'Desert planet political epic.',
          tagline: null,
          seasons_count: null,
          episodes_count: null,
          duration_s: null,
          author: 'Frank Herbert',
          genres: ['Sci-Fi'],
        },
        review_target: { kind: 'book', item_key: 'hc:1001', title: 'Dune' },
      }),
    );

    renderAt('/medya/b01?scope=event');

    expect(await screen.findByRole('heading', { name: 'Dune' })).toBeTruthy();
    expect(screen.getByRole('button', { name: /Back/i })).toBeTruthy();
    expect(screen.getAllByText('Frank Herbert').length).toBeGreaterThanOrEqual(1);
    expect(screen.getByText('Your rating & review')).toBeTruthy();
  });
});
