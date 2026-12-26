import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { AppSession, MediaEventDetail, ReviewItem } from '../api/types';
import { clearQueryCache } from '../api/useQuery';
import { setLang } from '../lib/i18n';
import { MediaDetailModal } from './MediaDetailModal';

const T = { timeout: 3000 };

const OWNER_SESSION: AppSession = { authenticated: true, kind: 'owner', locked: false, read_only: false };
const VIEW_SESSION: AppSession = { authenticated: true, kind: 'view', locked: false, read_only: true };
const LOCAL_SESSION: AppSession = { authenticated: true, kind: 'local', locked: false, read_only: true };

const jsonRes = (body: unknown, status = 200) =>
  new Response(status === 204 ? null : JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });

const MOVIE_DETAIL: MediaEventDetail = {
  event_id: 'w01',
  media_type: 'movie',
  title: 'Kırık Pusula',
  subtitle: '2021',
  image_event: 'w01',
  tmdb_id: 8001,
  metadata: {
    provider: 'tmdb',
    overview: 'Kıyı kasabasında geçen gizemli bir yolculuk.',
    show_overview: null,
    tagline: 'Her yön eve çıkmaz.',
    episode_name: null,
    season: null,
    episode: null,
    release_year: 2021,
    developer: null,
    genres: ['Drama', 'Gizem'],
    duration_s: 6900,
    seasons_count: null,
    episodes_count: null,
    author: null,
    platform: null,
    attribution: 'Veri kaynağı: TMDB',
  },
  history: {
    count: 2,
    total_seconds: 13800,
    first_at: '2025-09-01T19:00:00Z',
    last_at: '2025-10-18T21:15:00Z',
    recent: [
      { at: '2025-10-18T21:15:00Z', duration_s: 6900, label: null },
      { at: '2025-09-01T19:00:00Z', duration_s: 6900, label: null },
    ],
  },
  review_target: { kind: 'movie', item_key: 'tmdb:8001', title: 'Kırık Pusula' },
  review: null,
};

const EPISODE_DETAIL_FALLBACK: MediaEventDetail = {
  event_id: 'ep01',
  media_type: 'episode',
  title: 'Eşik',
  subtitle: 'Karanlık Yamaç · S01E01',
  image_event: 's01',
  tmdb_id: 7001,
  metadata: {
    provider: 'tmdb',
    overview: null,
    show_overview: 'Karanlık Yamaç dizisinin genel özeti.',
    tagline: null,
    episode_name: 'Eşik',
    season: 1,
    episode: 1,
    release_year: 2023,
    developer: null,
    genres: ['Gerilim'],
    duration_s: 2700,
    seasons_count: null,
    episodes_count: null,
    author: null,
    platform: null,
    attribution: null,
  },
  history: {
    count: 1,
    total_seconds: 2700,
    first_at: '2025-10-10T20:00:00Z',
    last_at: '2025-10-10T20:00:00Z',
    recent: [{ at: '2025-10-10T20:00:00Z', duration_s: 2700, label: 'S01E01 · Eşik' }],
  },
  review_target: { kind: 'show', item_key: 'tmdb:7001', title: 'Karanlık Yamaç' },
  review: null,
};

const EPISODE_DETAIL_BOTH: MediaEventDetail = {
  ...EPISODE_DETAIL_FALLBACK,
  metadata: {
    ...EPISODE_DETAIL_FALLBACK.metadata,
    overview: 'İlk bölümün kendi sinopsisi.',
    show_overview: 'Karanlık Yamaç dizisinin genel özeti.',
  },
};

const GAME_DETAIL: MediaEventDetail = {
  event_id: 'g01',
  media_type: 'game',
  title: 'Sis Adası',
  subtitle: 'Örnek Stüdyo',
  image_event: 'g01',
  tmdb_id: null,
  metadata: {
    provider: 'igdb',
    overview: 'Atmosferik keşif ve bulmaca oyunu.',
    show_overview: null,
    tagline: null,
    episode_name: null,
    season: null,
    episode: null,
    release_year: 2022,
    developer: 'Örnek Stüdyo',
    genres: ['Macera'],
    duration_s: null,
    seasons_count: null,
    episodes_count: null,
    author: null,
    platform: 'PC',
    attribution: 'Veri kaynağı: IGDB',
  },
  history: {
    count: 4,
    total_seconds: 14400,
    first_at: '2025-08-05T18:00:00Z',
    last_at: '2025-10-24T22:00:00Z',
    recent: [{ at: '2025-10-24T22:00:00Z', duration_s: 5400, label: 'PC' }],
  },
  review_target: { kind: 'game', item_key: 'igdb:501', title: 'Sis Adası' },
  review: null,
};

const BOOK_DETAIL: MediaEventDetail = {
  event_id: 'b01',
  media_type: 'book',
  title: 'Yarım Kalan Harita',
  subtitle: 'Nehir Alkan',
  image_event: 'b01',
  tmdb_id: null,
  metadata: {
    provider: 'hardcover',
    overview: null,
    show_overview: null,
    tagline: null,
    episode_name: null,
    season: null,
    episode: null,
    release_year: 2020,
    developer: null,
    genres: ['Edebiyat'],
    duration_s: null,
    seasons_count: null,
    episodes_count: null,
    author: 'Nehir Alkan',
    platform: null,
    attribution: null,
  },
  history: {
    count: 1,
    total_seconds: null,
    first_at: '2025-10-14T16:00:00Z',
    last_at: '2025-10-14T16:00:00Z',
    recent: [{ at: '2025-10-14T16:00:00Z', duration_s: null, label: 'Bitirildi' }],
  },
  review_target: null,
  review: null,
};

const EXISTING_REVIEW: ReviewItem = {
  kind: 'movie',
  item_key: 'tmdb:8001',
  title: 'Kırık Pusula',
  rating: 9,
  body: 'Sondaki sahne çok etkileyiciydi.',
  spoiler: true,
  visibility: 'public',
  created_at: '2025-10-20T10:00:00Z',
  updated_at: '2025-10-21T10:00:00Z',
};

interface RecordedCall { method: string; url: string; body: unknown }

function stubApi(session: AppSession, detail: MediaEventDetail | (() => Response)) {
  const calls: RecordedCall[] = [];
  vi.stubGlobal('fetch', async (input: RequestInfo | URL, init?: RequestInit) => {
    const rawUrl = typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
    const url = new URL(rawUrl, 'http://localhost');
    const method = (init?.method ?? 'GET').toUpperCase();
    const parsedBody = typeof init?.body === 'string' ? JSON.parse(init.body) : undefined;
    calls.push({ method, url: url.pathname + url.search, body: parsedBody });

    if (url.pathname === '/v1/app/session') return jsonRes(session);
    if (url.pathname.endsWith('/detail') && method === 'GET') {
      return typeof detail === 'function' ? detail() : jsonRes(detail);
    }
    const rm = url.pathname.match(/^\/v1\/reviews\/(show|movie|game|book)\/([^/]+)$/);
    if (rm && method === 'PUT') {
      const b = parsedBody as { title: string; rating?: number | null; body?: string; spoiler?: boolean; visibility?: ReviewItem['visibility'] };
      const saved: ReviewItem = {
        kind: rm[1] as ReviewItem['kind'],
        item_key: decodeURIComponent(rm[2]!),
        title: b.title,
        rating: b.rating ?? null,
        body: b.body ?? '',
        spoiler: Boolean(b.spoiler),
        visibility: b.visibility ?? 'private',
        created_at: '2025-10-25T10:00:00Z',
        updated_at: '2025-10-25T10:00:00Z',
      };
      return jsonRes(saved);
    }
    if (rm && method === 'DELETE') {
      return jsonRes(null, 204);
    }
    return jsonRes({ code: 'NOT_FOUND', detail: 'not found' }, 404);
  });
  return calls;
}

beforeEach(() => {
  clearQueryCache();
  setLang('tr');
});

afterEach(() => {
  cleanup();
  clearQueryCache();
  setLang('tr');
  vi.unstubAllGlobals();
});

describe('MediaDetailModal', () => {
  it('film ayrıntısı, meta etiketleri, geçmiş ve afişi CSP uyumlu gösterir', async () => {
    stubApi(OWNER_SESSION, MOVIE_DETAIL);
    const { baseElement } = render(
      <MediaDetailModal target={{ eventId: 'w01', scope: 'event', source: 'watch' }} onClose={() => {}} />,
    );

    const dialog = await screen.findByRole('dialog', {}, T);
    expect(await within(dialog).findByRole('heading', { name: 'Kırık Pusula' }, T)).toBeTruthy();
    expect(within(dialog).getByText('Kıyı kasabasında geçen gizemli bir yolculuk.')).toBeTruthy();
    expect(within(dialog).getByText('Her yön eve çıkmaz.')).toBeTruthy();
    expect(within(dialog).getByText('Drama')).toBeTruthy();
    expect(within(dialog).getByText('Gizem')).toBeTruthy();
    expect(within(dialog).getByText('Veri kaynağı: TMDB')).toBeTruthy();
    expect(within(dialog).getByText('2 izleme')).toBeTruthy();

    const img = dialog.querySelector('img.k-poster__img') as HTMLImageElement | null;
    expect(img?.getAttribute('src')).toBe('/v1/image/events/w01');
    expect(dialog.querySelector('.k-poster')?.getAttribute('data-ratio')).toBe('2:3');

    // Hiçbir raw item_key alanı olmamalı
    expect(within(dialog).queryByLabelText(/Öğe anahtarı|Item key/i)).toBeNull();

    // Sıfır harici URL / script / inline style string
    expect(baseElement.querySelectorAll('script, style, link').length).toBe(0);
    const withoutSvgNs = dialog.innerHTML.replaceAll('xmlns="http://www.w3.org/2000/svg"', '');
    expect(withoutSvgNs).not.toMatch(/https?:\/\/|data:|blob:/);
  });

  it('bölümde episode overview yoksa show_overview yedek etiketiyle gösterilir', async () => {
    stubApi(OWNER_SESSION, EPISODE_DETAIL_FALLBACK);
    render(<MediaDetailModal target={{ eventId: 'ep01', scope: 'event', source: 'watch' }} onClose={() => {}} />);

    const dialog = await screen.findByRole('dialog', {}, T);
    expect(await within(dialog).findByText('Dizi özeti', {}, T)).toBeTruthy();
    expect(within(dialog).getByText('Karanlık Yamaç dizisinin genel özeti.')).toBeTruthy();
    expect(within(dialog).getByText('Diziye puan ver: Karanlık Yamaç')).toBeTruthy();
  });

  it('bölümde hem episode hem show overview varsa birincil sinopsis ve açılır dizi özeti gösterilir', async () => {
    stubApi(OWNER_SESSION, EPISODE_DETAIL_BOTH);
    render(<MediaDetailModal target={{ eventId: 'ep01', scope: 'event', source: 'watch' }} onClose={() => {}} />);

    const dialog = await screen.findByRole('dialog', {}, T);
    expect(await within(dialog).findByText('İlk bölümün kendi sinopsisi.', {}, T)).toBeTruthy();
    const summary = within(dialog).getByText('Dizi özeti');
    expect(summary.tagName).toBe('SUMMARY');
    expect(within(dialog).getByText('Karanlık Yamaç dizisinin genel özeti.')).toBeTruthy();
  });

  it('oyun (16:9 + developer/platform) ve kitap (özet yok ipucu + review form yok) doğru render edilir', async () => {
    stubApi(OWNER_SESSION, GAME_DETAIL);
    const { rerender } = render(
      <MediaDetailModal target={{ eventId: 'g01', scope: 'event', source: 'games' }} onClose={() => {}} />,
    );
    let dialog = await screen.findByRole('dialog', {}, T);
    await waitFor(() => expect(dialog.querySelector('.mdm-chips')).toBeTruthy(), T);
    const chips = within(dialog.querySelector('.mdm-chips') as HTMLElement);
    expect(chips.getByText('Örnek Stüdyo')).toBeTruthy();
    expect(chips.getByText('PC')).toBeTruthy();
    expect(within(dialog).getByText('4 oturum')).toBeTruthy();
    expect(dialog.querySelector('.k-poster')?.getAttribute('data-ratio')).toBe('16:9');

    stubApi(OWNER_SESSION, BOOK_DETAIL);
    rerender(<MediaDetailModal target={{ eventId: 'b01', scope: 'event', source: 'books' }} onClose={() => {}} />);
    dialog = await screen.findByRole('dialog', {}, T);
    expect(await within(dialog).findByText('Yarım Kalan Harita', {}, T)).toBeTruthy();
    expect(within(dialog).getByText('Nehir Alkan', { selector: '.mdm-subtitle' })).toBeTruthy();
    expect(within(dialog).getByText(/önbelleğe alınmış bir özet yok/)).toBeTruthy();
    expect(within(dialog).queryByRole('button', { name: 'Kaydet' })).toBeNull();
  });

  it('kitap için review_target geldiğinde 1–10 puanlama ve inceleme kaydetme çalışır', async () => {
    const bookWithTarget: MediaEventDetail = {
      ...BOOK_DETAIL,
      review_target: { kind: 'book', item_key: 'hardcover:42', title: 'Yarım Kalan Harita' },
    };
    const calls = stubApi(OWNER_SESSION, bookWithTarget);
    render(<MediaDetailModal target={{ eventId: 'b01', scope: 'event', source: 'books' }} onClose={() => {}} />);

    const dialog = await screen.findByRole('dialog', {}, T);
    expect(await within(dialog).findByRole('heading', { name: 'Yarım Kalan Harita' }, T)).toBeTruthy();
    expect(within(dialog).getByText('Puan ve inceleme')).toBeTruthy();

    fireEvent.click(within(dialog).getByRole('button', { name: '8 / 10' }));
    fireEvent.change(within(dialog).getByLabelText(/İnceleme notu/), { target: { value: 'Harika bir roman.' } });
    fireEvent.click(within(dialog).getByRole('button', { name: 'Kaydet' }));

    await waitFor(() => {
      const put = calls.find((c) => c.method === 'PUT' && c.url === '/v1/reviews/book/hardcover%3A42');
      expect(put?.body).toEqual({
        title: 'Yarım Kalan Harita',
        rating: 8,
        body: 'Harika bir roman.',
        spoiler: false,
        visibility: 'private',
      });
    }, T);
    expect(await within(dialog).findByRole('status', {}, T)).toBeTruthy();
  });

  it('sahip oturumu yerinde puan (1–10), kaydetme ve onaylı silme yapar (item_key alanı yok)', async () => {
    const calls = stubApi(OWNER_SESSION, MOVIE_DETAIL);
    render(<MediaDetailModal target={{ eventId: 'w01', scope: 'event', source: 'watch' }} onClose={() => {}} />);

    const dialog = await screen.findByRole('dialog', {}, T);
    expect(await within(dialog).findByRole('heading', { name: 'Kırık Pusula' }, T)).toBeTruthy();
    expect(within(dialog).queryByLabelText(/Öğe anahtarı/)).toBeNull();

    // Puan ve metin olmadan kaydetme doğrulama hatası verir
    fireEvent.click(within(dialog).getByRole('button', { name: 'Kaydet' }));
    expect(await within(dialog).findByRole('alert', {}, T)).toBeTruthy();
    expect(calls.some((c) => c.method === 'PUT')).toBe(false);

    // 8 puan ver, tekrar basınca temizle, sonra 9 ver
    const btn8 = within(dialog).getByRole('button', { name: '8 / 10' });
    fireEvent.click(btn8);
    expect(btn8.getAttribute('aria-pressed')).toBe('true');
    fireEvent.click(btn8);
    expect(btn8.getAttribute('aria-pressed')).toBe('false');
    fireEvent.click(within(dialog).getByRole('button', { name: '9 / 10' }));

    fireEvent.change(within(dialog).getByLabelText(/İnceleme notu/), { target: { value: 'Görselliği büyüleyici.' } });
    fireEvent.click(within(dialog).getByRole('checkbox', { name: /spoiler içeriyor/i }));
    fireEvent.click(within(dialog).getByRole('button', { name: 'Kaydet' }));

    await waitFor(() => {
      const put = calls.find((c) => c.method === 'PUT' && c.url === '/v1/reviews/movie/tmdb%3A8001');
      expect(put?.body).toEqual({
        title: 'Kırık Pusula',
        rating: 9,
        body: 'Görselliği büyüleyici.',
        spoiler: true,
        visibility: 'private',
      });
    }, T);
    expect(await within(dialog).findByRole('status', {}, T)).toBeTruthy();

    // Silme onayı + silme isteği
    fireEvent.click(within(dialog).getByRole('button', { name: 'Sil' }));
    fireEvent.click(within(dialog).getByRole('button', { name: 'Evet, sil' }));
    await waitFor(() => {
      expect(calls.some((c) => c.method === 'DELETE' && c.url === '/v1/reviews/movie/tmdb%3A8001')).toBe(true);
    }, T);
    expect(await within(dialog).findByText('İnceleme silindi.', {}, T)).toBeTruthy();
  });

  it.each([
    ['view', VIEW_SESSION],
    ['local', LOCAL_SESSION],
  ])('kısıtlı/salt-okunur (%s) oturumda yazma formu gizlenir; mevcut inceleme spoiler korumalı salt okunur gösterilir', async (_label, session) => {
    stubApi(session, { ...MOVIE_DETAIL, review: EXISTING_REVIEW });
    render(<MediaDetailModal target={{ eventId: 'w01', scope: 'event', source: 'watch' }} onClose={() => {}} />);

    const dialog = await screen.findByRole('dialog', {}, T);
    expect(await within(dialog).findByText('9/10', {}, T)).toBeTruthy();
    expect(within(dialog).queryByRole('button', { name: 'Kaydet' })).toBeNull();
    expect(within(dialog).queryByRole('button', { name: 'Sil' })).toBeNull();
    expect(within(dialog).queryByText('Sondaki sahne çok etkileyiciydi.')).toBeNull();

    fireEvent.click(within(dialog).getByRole('button', { name: /Spoiler içerir/ }));
    expect(within(dialog).getByText('Sondaki sahne çok etkileyiciydi.')).toBeTruthy();
  });

  it('Escape tuşu modalı kapatır ve odağı tetikleyici öğeye geri döndürür', async () => {
    stubApi(OWNER_SESSION, MOVIE_DETAIL);
    const trigger = document.createElement('button');
    trigger.textContent = 'Aç';
    document.body.appendChild(trigger);
    trigger.focus();

    const onClose = vi.fn();
    const { rerender } = render(
      <MediaDetailModal target={{ eventId: 'w01', scope: 'event', source: 'watch' }} returnFocusTo={trigger} onClose={onClose} />,
    );
    await screen.findByRole('dialog', {}, T);
    fireEvent.keyDown(document, { key: 'Escape' });
    expect(onClose).toHaveBeenCalledTimes(1);

    rerender(<MediaDetailModal target={null} returnFocusTo={trigger} onClose={onClose} />);
    expect(document.activeElement).toBe(trigger);
    trigger.remove();
  });

  it('hata durumunda ErrorState ve yeniden deneme çalışır', async () => {
    let fail = true;
    stubApi(OWNER_SESSION, () => (fail ? jsonRes({ code: 'INTERNAL', detail: 'boom' }, 500) : jsonRes(MOVIE_DETAIL)));
    render(<MediaDetailModal target={{ eventId: 'w01', scope: 'event', source: 'watch' }} onClose={() => {}} />);

    const alert = await screen.findByRole('alert', {}, T);
    fail = false;
    fireEvent.click(within(alert).getByRole('button', { name: 'Yeniden dene' }));
    expect(await screen.findByRole('heading', { name: 'Kırık Pusula' }, T)).toBeTruthy();
  });
});
