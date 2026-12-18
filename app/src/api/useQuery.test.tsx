import { act, cleanup, renderHook, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { timing } from './client';
import { useNow } from './hooks';
import { ApiError } from './errors';
import { clearQueryCache, useQuery } from './useQuery';

afterEach(() => {
  cleanup();
  clearQueryCache();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  Object.defineProperty(document, 'hidden', { value: false, configurable: true });
});

describe('useQuery', () => {
  it('yükleniyor → veri', async () => {
    const fetcher = vi.fn().mockResolvedValue({ n: 1 });
    const { result } = renderHook(() => useQuery('k1', fetcher));
    expect(result.current.loading).toBe(true);
    await waitFor(() => expect(result.current.data).toEqual({ n: 1 }));
    expect(result.current.loading).toBe(false);
  });

  it('hatayı döndürür', async () => {
    const fetcher = vi.fn().mockRejectedValue(new ApiError(502, { code: 'DISCOVER_UPSTREAM', detail: 'x' }));
    const { result } = renderHook(() => useQuery('k2', fetcher));
    await waitFor(() => expect(result.current.error).toBeInstanceOf(ApiError));
    expect(result.current.loading).toBe(false);
  });

  it('taze önbellekten tekrar istek atmaz', async () => {
    const fetcher = vi.fn().mockResolvedValue('a');
    const first = renderHook(() => useQuery('k3', fetcher));
    await waitFor(() => expect(first.result.current.data).toBe('a'));
    first.unmount();
    const second = renderHook(() => useQuery('k3', fetcher));
    expect(second.result.current.data).toBe('a');
    await act(async () => undefined);
    expect(fetcher).toHaveBeenCalledTimes(1);
  });

  it('anahtar değişince uçuştaki isteği iptal eder', async () => {
    const signals: AbortSignal[] = [];
    const fetcher = vi.fn((signal: AbortSignal) => {
      signals.push(signal);
      return new Promise<string>(() => undefined);
    });
    const { rerender } = renderHook(({ k }) => useQuery(k, fetcher), { initialProps: { k: 'a' } });
    rerender({ k: 'b' });
    expect(signals[0]!.aborted).toBe(true);
    expect(signals[1]!.aborted).toBe(false);
  });

  it('anahtar null ise çalışmaz', () => {
    const fetcher = vi.fn();
    const { result } = renderHook(() => useQuery(null, fetcher));
    expect(fetcher).not.toHaveBeenCalled();
    expect(result.current.loading).toBe(false);
  });

  it('refetch zorla yeniler', async () => {
    const fetcher = vi.fn().mockResolvedValueOnce(1).mockResolvedValueOnce(2);
    const { result } = renderHook(() => useQuery('k4', fetcher));
    await waitFor(() => expect(result.current.data).toBe(1));
    act(() => result.current.refetch());
    await waitFor(() => expect(result.current.data).toBe(2));
  });
});

const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });

describe('useNow', () => {
  beforeEach(() => {
    Object.assign(timing, { concurrency: 3 });
  });

  it('15 sn aralıkla yoklar, sekme gizliyken durur', async () => {
    vi.useFakeTimers();
    const fetchMock = vi.fn(() => Promise.resolve(new Response(JSON.stringify({ app: null, game: null, listening: null, watching: null, updated_at: '2026-11-21T10:00:00Z' }), { status: 200 })));
    vi.stubGlobal('fetch', fetchMock);
    renderHook(() => useNow());
    await advance(0);
    expect(fetchMock).toHaveBeenCalledTimes(1);
    await advance(15_000);
    expect(fetchMock).toHaveBeenCalledTimes(2);

    Object.defineProperty(document, 'hidden', { value: true, configurable: true });
    document.dispatchEvent(new Event('visibilitychange'));
    await advance(60_000);
    expect(fetchMock).toHaveBeenCalledTimes(2);

    Object.defineProperty(document, 'hidden', { value: false, configurable: true });
    document.dispatchEvent(new Event('visibilitychange'));
    await advance(0);
    expect(fetchMock).toHaveBeenCalledTimes(3);
  });
});
