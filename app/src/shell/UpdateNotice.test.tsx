// Sürüm şeridi (7.5c): yapay mock'la (scripts/app-harness/mock.js, &guncelleme=...), gerçek servis ve ağ yok.
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { UpdateNotice } from './UpdateNotice';
import { setLang } from '../lib/i18n';
import { UPDATE_POLL_MS, dismissedVersion, updateErrorText, updateNotice } from '../lib/update';
import { installMock } from '../pages/_overviewMock';
import type { UpdateStatus } from '../api/types';

const T = { timeout: 3000 };

beforeEach(() => {
  try {
    localStorage.clear();
  } catch {
    /* yok say */
  }
});
afterEach(() => {
  cleanup();
  setLang('tr');
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const status = (extra: Partial<UpdateStatus> = {}): UpdateStatus => ({
  checked_at: 1_796_000_000, current: '0.1.0', enabled: true, error: null, hint: { command: 'yay -Syu kapi-bin', apply_supported: false },
  latest: '0.2.0', notes_url: null, package: 'aur', released: '2026-12-01', security: false, update_available: true, ...extra,
});

describe('updateNotice', () => {
  it('yeni sürüm yoksa ya da sürüm metni bozuksa null', () => {
    expect(updateNotice(status({ update_available: false }))).toBeNull();
    expect(updateNotice(status({ latest: null }))).toBeNull();
    expect(updateNotice(status({ latest: '<b>x</b>' }))).toBeNull();
    expect(updateNotice(undefined)).toBeNull();
  });
  it('normal ve güvenlik metinleri; kurulum yolu paket türüne göre', () => {
    expect(updateNotice(status())?.title).toBe('Yeni sürüm var: v0.2.0');
    expect(updateNotice(status({ security: true }))?.title).toBe('Güvenlik güncellemesi var: v0.2.0');
    expect(updateNotice(status())?.how).toMatch(/paket yöneticisiyle.*yay -Syu kapi-bin/);
    expect(updateNotice(status())?.how).toMatch(/AUR paketiyle kurulmuş/);
    expect(updateNotice(status({ package: 'deb' }))?.how).toMatch(/\.deb paketiyle kurulmuş/);
    expect(updateNotice(status({ package: 'tarball', hint: { command: 'kapi update apply', apply_supported: true } }))?.how).toMatch(/kapi update apply/);
    expect(updateNotice(status({ package: 'appimage', hint: { command: null, apply_supported: false } }))?.how).toMatch(/AppImage/);
  });
  it('hata kodları sabit metne döner', () => {
    expect(updateErrorText('signature')).toMatch(/imzası/);
    expect(updateErrorText(null)).toBeNull();
  });
});

describe('sürüm şeridi', () => {
  it('güncelleme yoksa hiçbir şey çıkmaz', async () => {
    installMock({ gecikme: '0' });
    const { container } = render(<UpdateNotice />);
    await new Promise((r) => setTimeout(r, 30));
    expect(container.firstChild).toBeNull();
  });

  it('yeni sürüm: komutla birlikte şerit; kırmızı değil', async () => {
    installMock({ gecikme: '0', guncelleme: 'var' });
    render(<UpdateNotice />);
    const bar = await screen.findByRole('status', {}, T);
    expect(bar.textContent).toMatch(/Yeni sürüm var: v0\.2\.0/);
    expect(bar.textContent).toMatch(/yay -Syu kapi-bin/);
    expect(bar.getAttribute('data-security')).toBe('false');
  });

  it('güvenlik sürümü: alert ve güvenlik işareti', async () => {
    installMock({ gecikme: '0', guncelleme: 'guvenlik' });
    render(<UpdateNotice />);
    const bar = await screen.findByRole('alert', {}, T);
    expect(bar.textContent).toMatch(/Güvenlik güncellemesi var: v0\.2\.0/);
    expect(bar.getAttribute('data-security')).toBe('true');
  });

  it('İngilizce metin', async () => {
    setLang('en');
    installMock({ gecikme: '0', guncelleme: 'var' });
    render(<UpdateNotice />);
    expect((await screen.findByRole('status', {}, T)).textContent).toMatch(/New version available: v0\.2\.0/);
  });

  it('sürüm başına kapatılır, saklanır ve yeniden açılışta gizli kalır', async () => {
    installMock({ gecikme: '0', guncelleme: 'var' });
    const first = render(<UpdateNotice />);
    await screen.findByText(/Yeni sürüm var/, {}, T);
    fireEvent.click(screen.getByRole('button', { name: 'v0.2.0 bildirimini kapat' }));
    expect(screen.queryByText(/Yeni sürüm var/)).toBeNull();
    expect(dismissedVersion()).toBe('0.2.0');
    first.unmount();
    const second = render(<UpdateNotice />);
    await new Promise((r) => setTimeout(r, 30));
    expect(second.container.firstChild).toBeNull();
  });

  it('localStorage erişimi atsa da kapatma çalışır (yalnız o oturumda)', async () => {
    vi.stubGlobal('localStorage', { getItem: () => { throw new Error('kapalı'); }, setItem: () => { throw new Error('kapalı'); } });
    installMock({ gecikme: '0', guncelleme: 'var' });
    render(<UpdateNotice />);
    await screen.findByText(/Yeni sürüm var/, {}, T);
    fireEvent.click(screen.getByRole('button', { name: 'v0.2.0 bildirimini kapat' }));
    expect(screen.queryByText(/Yeni sürüm var/)).toBeNull();
  });

  it('"Şimdi denetle": POST gider; ikinci denetim 429 olunca süre söylenir', async () => {
    const mock = installMock({ gecikme: '0', guncelleme: 'var' });
    const spy = vi.spyOn(mock, 'request');
    render(<UpdateNotice />);
    await screen.findByText(/Yeni sürüm var/, {}, T);
    fireEvent.click(screen.getByRole('button', { name: 'Şimdi denetle' }));
    await waitFor(() => expect(spy.mock.calls.some(([u, i]) => u === '/v1/update/check' && i?.method === 'POST')).toBe(true), T);
    await waitFor(() => expect((screen.getByRole('button', { name: 'Şimdi denetle' }) as HTMLButtonElement).disabled).toBe(false), T);
    fireEvent.click(screen.getByRole('button', { name: 'Şimdi denetle' }));
    expect((await screen.findByText(/Az önce denetlendi\. \d+ saniye sonra yeniden dene/, {}, T))).toBeTruthy();
  });

  it('"Şimdi denetle": denetim hatası sabit metinle gösterilir', async () => {
    installMock({ gecikme: '0', guncelleme: 'hata' });
    render(<UpdateNotice />);
    await screen.findByText(/Yeni sürüm var/, {}, T);
    fireEvent.click(screen.getByRole('button', { name: 'Şimdi denetle' }));
    expect(await screen.findByText(/Sürüm bildirimine ulaşılamadı/, {}, T)).toBeTruthy();
  });

  it('otomatik denetim kapalıyken 409 UPDATE_DISABLED anlaşılır metne döner', async () => {
    const mock = installMock({ gecikme: '0', guncelleme: 'kapali' });
    const res = await mock.request('/v1/update/check', { method: 'POST' });
    expect(res.status).toBe(409);
    expect((res.body as { code: string }).code).toBe('UPDATE_DISABLED');
  });

  it('6 saatte bir yeniden okur', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const mock = installMock({ gecikme: '0', guncelleme: 'yok' });
    const spy = vi.spyOn(mock, 'request');
    render(<UpdateNotice />);
    await vi.advanceTimersByTimeAsync(10);
    const reads = () => spy.mock.calls.filter(([u]) => u === '/v1/update').length;
    expect(reads()).toBe(1);
    await vi.advanceTimersByTimeAsync(UPDATE_POLL_MS + 10);
    expect(reads()).toBe(2);
  });

  it('403 (görünüme bağlı oturum) ya da ağ hatasında şerit görünmez ve hata sızmaz', async () => {
    vi.stubGlobal('fetch', () => Promise.resolve(new Response(JSON.stringify({ code: 'FORBIDDEN', detail: 'x' }), { status: 403 })));
    const { container } = render(<UpdateNotice />);
    await new Promise((r) => setTimeout(r, 30));
    expect(container.firstChild).toBeNull();
    vi.stubGlobal('fetch', () => Promise.reject(new TypeError('ağ yok')));
    const again = render(<UpdateNotice />);
    await new Promise((r) => setTimeout(r, 30));
    expect(again.container.firstChild).toBeNull();
  });
});
