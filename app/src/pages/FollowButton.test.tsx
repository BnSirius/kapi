import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { FollowButton, resetFollowOverrides } from './FollowButton';

const ok = (body: unknown) => Promise.resolve(new Response(JSON.stringify(body), { status: 200, headers: { 'content-type': 'application/json' } }));
const T = { timeout: 3000 };

afterEach(() => {
  cleanup();
  resetFollowOverrides();
  vi.unstubAllGlobals();
});

describe('FollowButton', () => {
  it('toggle: takip et → PUT (başlık yedekle), takipte → DELETE; aynı başlığın iki düğmesi birlikte güncellenir', async () => {
    const calls: Array<[string, string | undefined, unknown]> = [];
    vi.stubGlobal('fetch', (url: string, init?: RequestInit) => {
      calls.push([init?.method ?? 'GET', url, init?.body]);
      return ok({ followed: init?.method === 'PUT', kind: 'show', tmdb_id: 5 });
    });
    const changed = vi.fn();
    render(
      <>
        <FollowButton kind="show" tmdbId={5} title="Dizi Beş" followed={false} onChanged={changed} />
        <FollowButton kind="show" tmdbId={5} title="Dizi Beş" followed={false} />
        <FollowButton kind="movie" tmdbId={5} title="Film Beş" followed={false} />
      </>,
    );
    const [first, second, movie] = screen.getAllByRole('button') as HTMLButtonElement[];
    expect(first!.getAttribute('aria-label')).toBe('Takip et: Dizi Beş');
    expect(first!.getAttribute('aria-pressed')).toBe('false');
    fireEvent.click(first!);
    await waitFor(() => expect(second!.getAttribute('aria-pressed')).toBe('true'), T);
    expect(calls[0]).toEqual(['PUT', '/v1/discover/follows/show/5', '{"title":"Dizi Beş"}']);
    expect(second!.getAttribute('aria-label')).toBe('Takibi bırak: Dizi Beş');
    expect(movie!.getAttribute('aria-pressed')).toBe('false'); // film ile dizi ayrı kimlik alanları
    expect(changed).toHaveBeenCalledTimes(1);
    fireEvent.click(second!);
    await waitFor(() => expect(first!.getAttribute('aria-pressed')).toBe('false'), T);
    expect(calls[1]![0]).toBe('DELETE');
    expect(calls[1]![1]).toBe('/v1/discover/follows/show/5');
  });

  it('drop: yalnız bırakma düğmesi; basılı durumu yoktur', async () => {
    const fetchMock = vi.fn(() => ok({ followed: false, kind: 'movie', tmdb_id: 9 }));
    vi.stubGlobal('fetch', fetchMock);
    const changed = vi.fn();
    render(<FollowButton kind="movie" tmdbId={9} title="Film" followed mode="drop" onChanged={changed} />);
    const btn = screen.getByRole('button', { name: 'Takibi bırak: Film' });
    expect(btn.hasAttribute('aria-pressed')).toBe(false);
    fireEvent.click(btn);
    await waitFor(() => expect(changed).toHaveBeenCalled(), T);
    expect((fetchMock.mock.calls[0] as unknown as [string, RequestInit])[1].method).toBe('DELETE');
  });

  it('409: liste dolu iletisi; durum değişmez', async () => {
    vi.stubGlobal('fetch', () => Promise.resolve(new Response(JSON.stringify({ code: 'CONFLICT', detail: 'x' }), { status: 409, headers: { 'content-type': 'application/json' } })));
    render(<FollowButton kind="show" tmdbId={1} title="Dizi" followed={false} />);
    fireEvent.click(screen.getByRole('button'));
    expect(await screen.findByText(/Takip listesi dolu/, {}, T)).toBeTruthy();
    expect(screen.getByRole('button').getAttribute('aria-pressed')).toBe('false');
  });
});
