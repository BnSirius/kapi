import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { MemoryRouter } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { AppSession, ReviewItem, ReviewList } from '../api/types';
import { clearQueryCache } from '../api/useQuery';
import { setLang } from '../lib/i18n';
import { ReviewsPage } from './ReviewsPage';

const T = { timeout: 3000 };

const OWNER_SESSION: AppSession = { authenticated: true, kind: 'owner', locked: false, read_only: false };
const VIEW_SESSION: AppSession = { authenticated: true, kind: 'view', locked: false, read_only: true };
const LOCAL_SESSION: AppSession = { authenticated: true, kind: 'local', locked: false, read_only: true };

const jsonRes = (body: unknown, status = 200) =>
  new Response(status === 204 ? null : JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });

const SAMPLE_REVIEWS: ReviewItem[] = [
  {
    kind: 'show',
    item_key: 'tmdb:100',
    title: 'Kuzey Rüzgârı',
    rating: 9,
    body: 'Final bölümünde büyük ters köşe vardı.',
    spoiler: true,
    visibility: 'private',
    created_at: '2026-11-10T10:00:00Z',
    updated_at: '2026-11-20T12:00:00Z',
  },
  {
    kind: 'movie',
    item_key: 'tmdb:200',
    title: 'Gece Treni',
    rating: 8,
    body: 'Atmosferi güçlü, kurgusu sıkı bir film.',
    spoiler: false,
    visibility: 'public',
    created_at: '2026-11-05T09:00:00Z',
    updated_at: '2026-11-18T14:00:00Z',
  },
  {
    kind: 'game',
    item_key: 'steam:620',
    title: 'Portal 2',
    rating: 10,
    body: 'Bulmaca tasarımı zamansız.',
    spoiler: false,
    visibility: 'public',
    created_at: '2026-11-01T08:00:00Z',
    updated_at: '2026-11-15T16:00:00Z',
  },
];

interface RecordedCall {
  method: string;
  url: string;
  body: unknown;
}

function setupFetch(session: AppSession, initial: ReviewItem[] = SAMPLE_REVIEWS, opts: {
  nextCursor?: string | null;
  secondPage?: ReviewItem[];
  onList?: (url: URL) => Response | undefined;
  onPut?: (url: URL, body: unknown) => Response | undefined;
  onDelete?: (url: URL) => Response | undefined;
} = {}) {
  const calls: RecordedCall[] = [];
  let store = [...initial];

  vi.stubGlobal('fetch', async (input: RequestInfo | URL, init?: RequestInit) => {
    const rawUrl = typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
    const url = new URL(rawUrl, 'http://localhost');
    const method = (init?.method ?? 'GET').toUpperCase();
    const parsedBody = typeof init?.body === 'string' ? JSON.parse(init.body) : undefined;
    calls.push({ method, url: url.pathname + url.search, body: parsedBody });

    if (url.pathname === '/v1/app/session') return jsonRes(session);

    if (url.pathname === '/v1/reviews' && method === 'GET') {
      const override = opts.onList?.(url);
      if (override) return override;

      if (url.searchParams.get('cursor') === 'page-2') {
        const page2: ReviewList = { items: opts.secondPage ?? [], next_cursor: null };
        return jsonRes(page2);
      }

      const kind = url.searchParams.get('kind');
      const vis = url.searchParams.get('visibility');
      const sort = url.searchParams.get('sort') ?? 'updated';

      if (session.kind !== 'owner' && vis === 'private') {
        return jsonRes({ code: 'FORBIDDEN', detail: 'forbidden' }, 403);
      }

      let filtered = store.filter((it) => {
        if (session.kind !== 'owner' && it.visibility !== 'public') return false;
        if (kind && it.kind !== kind) return false;
        if (vis && it.visibility !== vis) return false;
        return true;
      });

      if (sort === 'rating') {
        filtered = [...filtered].sort((a, b) => (b.rating ?? -1) - (a.rating ?? -1));
      } else {
        filtered = [...filtered].sort((a, b) => b.updated_at.localeCompare(a.updated_at));
      }

      return jsonRes({ items: filtered, next_cursor: opts.nextCursor ?? null });
    }

    const match = url.pathname.match(/^\/v1\/reviews\/(show|movie|game)\/([^/]+)$/);
    if (match && method === 'PUT') {
      const override = opts.onPut?.(url, parsedBody);
      if (override) return override;
      const kind = match[1] as ReviewItem['kind'];
      const itemKey = decodeURIComponent(match[2]!);
      const b = parsedBody as {
        title: string;
        rating?: number | null;
        body?: string;
        spoiler?: boolean;
        visibility?: ReviewItem['visibility'];
      };
      const existing = store.find((r) => r.kind === kind && r.item_key === itemKey);
      const saved: ReviewItem = {
        kind,
        item_key: itemKey,
        title: b.title,
        rating: b.rating ?? null,
        body: b.body ?? '',
        spoiler: Boolean(b.spoiler),
        visibility: b.visibility ?? 'private',
        created_at: existing?.created_at ?? '2026-11-25T10:00:00Z',
        updated_at: '2026-11-25T10:00:00Z',
      };
      store = [saved, ...store.filter((r) => !(r.kind === kind && r.item_key === itemKey))];
      return jsonRes(saved);
    }

    if (match && method === 'DELETE') {
      const override = opts.onDelete?.(url);
      if (override) return override;
      const kind = match[1] as ReviewItem['kind'];
      const itemKey = decodeURIComponent(match[2]!);
      store = store.filter((r) => !(r.kind === kind && r.item_key === itemKey));
      return jsonRes(null, 204);
    }

    return jsonRes({ code: 'NOT_FOUND', detail: 'not found' }, 404);
  });

  return calls;
}

function mount() {
  return render(
    <MemoryRouter initialEntries={['/incelemeler']}>
      <ReviewsPage />
    </MemoryRouter>,
  );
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

describe('ReviewsPage', () => {
  it('sahip görünümünde yeni inceleme varsayılan olarak private eklenir ve doğrulama çalışır', async () => {
    const calls = setupFetch(OWNER_SESSION, []);
    mount();

    expect(await screen.findByText('Henüz inceleme yok', {}, T)).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Yeni inceleme' }));

    const privateRadio = screen.getByRole('radio', { name: /Özel/ }) as HTMLInputElement;
    expect(privateRadio.checked).toBe(true);

    // Anahtar + başlık + en az bir puan/metin doğrulaması
    fireEvent.change(screen.getByLabelText(/Öğe anahtarı/), { target: { value: 'bad/key' } });
    fireEvent.change(screen.getByLabelText(/Başlık/), { target: { value: 'Yeni Oyun' } });
    fireEvent.click(screen.getByRole('button', { name: 'Kaydet' }));
    expect(await screen.findByRole('alert', {}, T)).toBeTruthy();
    expect(screen.getByRole('alert').textContent).toContain('A–Z, a–z, 0–9, -, _, ., ~, :');

    // Boşluk ve Unicode içeren item_key değerleri istemcide reddedilmeli
    fireEvent.change(screen.getByLabelText(/Öğe anahtarı/), { target: { value: 'elden ring' } });
    fireEvent.click(screen.getByRole('button', { name: 'Kaydet' }));
    expect(screen.getByRole('alert').textContent).toContain('A–Z, a–z, 0–9, -, _, ., ~, :');

    fireEvent.change(screen.getByLabelText(/Öğe anahtarı/), { target: { value: 'şövalye:1' } });
    fireEvent.click(screen.getByRole('button', { name: 'Kaydet' }));
    expect(screen.getByRole('alert').textContent).toContain('A–Z, a–z, 0–9, -, _, ., ~, :');
    expect(calls.some((c) => c.method === 'PUT')).toBe(false);

    fireEvent.change(screen.getByLabelText(/Öğe anahtarı/), { target: { value: 'steam:440' } });
    fireEvent.click(screen.getByRole('button', { name: 'Kaydet' }));
    expect(screen.getByRole('alert').textContent).toMatch(/puan veya inceleme metni/);

    fireEvent.change(screen.getByLabelText(/^Tür$/), { target: { value: 'game' } });
    fireEvent.change(screen.getByLabelText(/Puan/), { target: { value: '9' } });
    fireEvent.change(screen.getByLabelText(/İnceleme metni/), { target: { value: 'Harika takım oyunu.' } });
    fireEvent.click(screen.getByRole('button', { name: 'Kaydet' }));

    await waitFor(() => {
      const put = calls.find((c) => c.method === 'PUT' && c.url === '/v1/reviews/game/steam%3A440');
      expect(put).toBeTruthy();
      expect(put?.body).toEqual({
        title: 'Yeni Oyun',
        rating: 9,
        body: 'Harika takım oyunu.',
        spoiler: false,
        visibility: 'private',
      });
    }, T);

    expect(await screen.findByText('Yeni Oyun', {}, T)).toBeTruthy();
    expect(screen.getByRole('status').textContent).toContain('İnceleme kaydedildi.');
  });

  it('mevcut incelemeyi düzenler, görünürlüğü private→public ve spoiler işaretini değiştirir', async () => {
    const calls = setupFetch(OWNER_SESSION);
    mount();

    expect(await screen.findByText('Kuzey Rüzgârı', {}, T)).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Düzenle: Kuzey Rüzgârı' }));

    const kindSelect = screen.getByLabelText(/^Tür$/) as HTMLSelectElement;
    const keyInput = screen.getByLabelText(/Öğe anahtarı/) as HTMLInputElement;
    expect(kindSelect.disabled).toBe(true);
    expect(keyInput.disabled).toBe(true);

    fireEvent.change(screen.getByLabelText(/Başlık/), { target: { value: 'Kuzey Rüzgârı (Güncel)' } });
    fireEvent.change(screen.getByLabelText(/^Puan \(1–10\)$/), { target: { value: '10' } });
    fireEvent.click(screen.getByRole('checkbox', { name: /spoiler içeriyor/i }));
    fireEvent.click(screen.getByRole('radio', { name: /Herkese açık/ }));
    fireEvent.click(screen.getByRole('button', { name: 'Kaydet' }));

    await waitFor(() => {
      const put = calls.find((c) => c.method === 'PUT' && c.url === '/v1/reviews/show/tmdb%3A100');
      expect(put?.body).toEqual({
        title: 'Kuzey Rüzgârı (Güncel)',
        rating: 10,
        body: 'Final bölümünde büyük ters köşe vardı.',
        spoiler: false,
        visibility: 'public',
      });
    }, T);

    expect(await screen.findByText('Kuzey Rüzgârı (Güncel)', {}, T)).toBeTruthy();
  });

  it('spoiler işaretli metin varsayılan olarak gizlidir, tıklayınca açılır ve tekrar gizlenir', async () => {
    setupFetch(OWNER_SESSION);
    mount();

    expect(await screen.findByText('Kuzey Rüzgârı', {}, T)).toBeTruthy();
    expect(screen.queryByText('Final bölümünde büyük ters köşe vardı.')).toBeNull();

    const revealBtn = screen.getByRole('button', { name: /Spoiler içerir — görmek için tıkla: Kuzey Rüzgârı/ });
    expect(revealBtn.getAttribute('aria-expanded')).toBe('false');
    fireEvent.click(revealBtn);

    expect(screen.getByText('Final bölümünde büyük ters köşe vardı.')).toBeTruthy();
    const hideBtn = screen.getByRole('button', { name: /Spoilerı gizle: Kuzey Rüzgârı/ });
    expect(hideBtn.getAttribute('aria-expanded')).toBe('true');
    fireEvent.click(hideBtn);

    expect(screen.queryByText('Final bölümünde büyük ters köşe vardı.')).toBeNull();
  });

  it('onaylı silme çalışır; Escape ile iptal edilir', async () => {
    const calls = setupFetch(OWNER_SESSION);
    mount();

    expect(await screen.findByText('Portal 2', {}, T)).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Sil: Portal 2' }));
    expect(screen.getByRole('group', { name: 'Silme onayı: Portal 2' })).toBeTruthy();

    fireEvent.keyDown(document, { key: 'Escape' });
    expect(screen.queryByRole('group', { name: 'Silme onayı: Portal 2' })).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Sil: Portal 2' }));
    expect(calls.some((c) => c.method === 'DELETE')).toBe(false);

    fireEvent.click(screen.getByRole('button', { name: 'Sil: Portal 2' }));
    fireEvent.click(within(screen.getByRole('group', { name: 'Silme onayı: Portal 2' })).getByRole('button', { name: 'Vazgeç' }));
    expect(screen.queryByRole('group', { name: 'Silme onayı: Portal 2' })).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Sil: Portal 2' }));

    fireEvent.click(screen.getByRole('button', { name: 'Sil: Portal 2' }));
    fireEvent.click(screen.getByRole('button', { name: 'Silmeyi onayla: Portal 2' }));

    await waitFor(() => {
      expect(calls.some((c) => c.method === 'DELETE' && c.url === '/v1/reviews/game/steam%3A620')).toBe(true);
    }, T);
    await waitFor(() => expect(screen.queryByText('Portal 2')).toBeNull(), T);
  });

  it('açık düzenleyici varken Escape yalnız silme onayını kapatır ve odak düzenle/sil düğmelerine döner', async () => {
    setupFetch(OWNER_SESSION);
    mount();

    expect(await screen.findByText('Kuzey Rüzgârı', {}, T)).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Düzenle: Kuzey Rüzgârı' }));
    const titleInput = screen.getByLabelText(/Başlık/) as HTMLInputElement;
    fireEvent.change(titleInput, { target: { value: 'Kaydedilmemiş taslak' } });

    fireEvent.click(screen.getByRole('button', { name: 'Sil: Portal 2' }));
    expect(screen.getByRole('group', { name: 'Silme onayı: Portal 2' })).toBeTruthy();

    fireEvent.keyDown(document, { key: 'Escape' });
    expect(screen.queryByRole('group', { name: 'Silme onayı: Portal 2' })).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Sil: Portal 2' }));
    expect((screen.getByLabelText(/Başlık/) as HTMLInputElement).value).toBe('Kaydedilmemiş taslak');

    fireEvent.keyDown(document, { key: 'Escape' });
    expect(screen.queryByRole('heading', { name: 'İncelemeyi düzenle' })).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Düzenle: Kuzey Rüzgârı' }));
  });

  it('tür filtresi, görünürlük filtresi, sıralama ve sayfalama API ile hizalı çalışır', async () => {
    const calls = setupFetch(OWNER_SESSION, SAMPLE_REVIEWS, {
      nextCursor: 'page-2',
      secondPage: [
        {
          kind: 'movie',
          item_key: 'tmdb:300',
          title: 'Son Sayfa Filmi',
          rating: 7,
          body: 'İkinci sayfa öğesi.',
          spoiler: false,
          visibility: 'public',
          created_at: '2026-10-01T10:00:00Z',
          updated_at: '2026-10-02T10:00:00Z',
        },
      ],
    });
    mount();

    expect(await screen.findByText('Kuzey Rüzgârı', {}, T)).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Daha fazla yükle' }));
    expect(await screen.findByText('Son Sayfa Filmi', {}, T)).toBeTruthy();
    expect(calls.some((c) => c.url.includes('cursor=page-2'))).toBe(true);

    const kindGroup = screen.getByRole('group', { name: 'Tür filtresi' });
    fireEvent.click(within(kindGroup).getByRole('button', { name: 'Oyun' }));
    await waitFor(() => {
      expect(calls.some((c) => c.url.includes('kind=game'))).toBe(true);
      expect(screen.queryByText('Gece Treni')).toBeNull();
    }, T);

    fireEvent.click(within(kindGroup).getByRole('button', { name: 'Tümü' }));
    const visGroup = screen.getByRole('group', { name: 'Görünürlük filtresi' });
    fireEvent.click(within(visGroup).getByRole('button', { name: 'Özel' }));
    await waitFor(() => {
      expect(calls.some((c) => c.url.includes('visibility=private'))).toBe(true);
    }, T);

    fireEvent.change(screen.getByLabelText('İnceleme sıralaması'), { target: { value: 'rating' } });
    await waitFor(() => {
      expect(calls.some((c) => c.url.includes('sort=rating'))).toBe(true);
    }, T);
  });

  it.each([
    ['view', VIEW_SESSION],
    ['local', LOCAL_SESSION],
  ])('kısıtlı/salt-okunur (%s) görünümde yazma kontrolleri ve private filtresi gizlenir', async (_label, session) => {
    const calls = setupFetch(session);
    mount();

    expect(await screen.findByText('Gece Treni', {}, T)).toBeTruthy();
    expect(screen.queryByText('Kuzey Rüzgârı')).toBeNull();
    expect(screen.queryByRole('button', { name: 'Yeni inceleme' })).toBeNull();
    expect(screen.queryByRole('group', { name: 'Görünürlük filtresi' })).toBeNull();
    expect(screen.queryByRole('button', { name: /Düzenle:/ })).toBeNull();
    expect(screen.queryByRole('button', { name: /Sil:/ })).toBeNull();
    expect(calls.every((c) => !c.url.includes('visibility=private'))).toBe(true);
  });

  it('liste yükleme hatasında ErrorState ve yeniden dene gösterir', async () => {
    let fail = true;
    setupFetch(OWNER_SESSION, SAMPLE_REVIEWS, {
      onList: () => (fail ? jsonRes({ code: 'SERVICE_UNAVAILABLE', detail: 'locked' }, 503) : undefined),
    });
    mount();

    const alert = await screen.findByRole('alert', {}, T);
    fail = false;
    fireEvent.click(within(alert).getByRole('button', { name: 'Yeniden dene' }));
    expect(await screen.findByText('Gece Treni', {}, T)).toBeTruthy();
  });

  it('İngilizce dilde tüm başlık, filtre, düzenleyici ve spoiler metinleri çevrilir', async () => {
    setLang('en');
    setupFetch(OWNER_SESSION);
    const { container } = mount();

    expect(await screen.findByRole('heading', { name: 'Reviews' }, T)).toBeTruthy();
    expect(screen.getByRole('group', { name: 'Kind filter' })).toBeTruthy();
    expect(screen.getByRole('group', { name: 'Visibility filter' })).toBeTruthy();
    expect(screen.getByRole('option', { name: 'Highest rated' })).toBeTruthy();
    expect(screen.getByRole('button', { name: /Contains spoiler — click to reveal: Kuzey Rüzgârı/ })).toBeTruthy();

    fireEvent.click(screen.getByRole('button', { name: 'New review' }));
    expect(screen.getByRole('heading', { name: 'New review' })).toBeTruthy();
    expect((screen.getByRole('radio', { name: /Private/ }) as HTMLInputElement).checked).toBe(true);

    // Sıfır satır içi stil / harici CDN / data URL denetimi (Lucide SVG xmlns hariç)
    expect(container.querySelectorAll('[style]').length).toBe(0);
    expect(container.querySelectorAll('script, style, link, img').length).toBe(0);
    const withoutSvgNs = container.innerHTML.replaceAll('xmlns="http://www.w3.org/2000/svg"', '');
    expect(withoutSvgNs).not.toMatch(/https?:\/\/|data:|blob:/);
  });
});
