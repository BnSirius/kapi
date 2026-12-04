// Salt okunur yerel oturum (masaüstünün parolasız açılışı, KARARLAR §10.7): yapay mock'la, gerçek servis yok.
import { cleanup, render, screen, within } from '@testing-library/react';
import { MemoryRouter } from 'react-router';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import { ApiError, describeError, isPasswordRequired } from '../api/errors';
import { ErrorState } from '../components';
import { installMock } from '../pages/_overviewMock';

const T = { timeout: 5000 };
const mount = (url: string) => render(<MemoryRouter basename="/app" initialEntries={[url]}><App /></MemoryRouter>);

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('salt okunur oturum', () => {
  it('yerel oturumda yönetim paneli "parola gerekir" diye işaretlenir ve parolayla giriş bağlantısı çıkar', async () => {
    installMock({ senaryo: 'yerel', gecikme: '0' });
    mount('/app/?period=2025-11');
    const panel = await screen.findByRole('link', { name: 'Kaynakları bağla ve ayarla, parola gerekir' }, T);
    expect(panel.getAttribute('href')).toBe('/panel/');
    expect(within(panel).getByText('parola gerekir')).toBeTruthy();
    expect(screen.getByRole('link', { name: 'Parolayla giriş' }).getAttribute('href')).toBe('/app/giris');
  });

  it('sahip oturumunda (read_only: false) bağlantı olduğu gibi', async () => {
    installMock({ gecikme: '0' });
    mount('/app/?period=2025-11');
    await screen.findByRole('heading', { name: 'En çok dinlediklerin' }, T);
    expect(screen.getByRole('link', { name: 'Kaynakları bağla ve ayarla, yönetim paneli' })).toBeTruthy();
    expect(screen.queryByText('parola gerekir')).toBeNull();
    expect(screen.queryByRole('link', { name: 'Parolayla giriş' })).toBeNull();
  });

  it('403 PASSWORD_REQUIRED anlaşılır mesaj ve parolayla giriş yönlendirmesi', async () => {
    const mock = installMock({ senaryo: 'yerel', gecikme: '0' });
    const res = await mock.request('/v1/sources');
    expect(res.status).toBe(403);
    const err = new ApiError(res.status, res.body as { code: string; detail: string });
    expect(isPasswordRequired(err)).toBe(true);
    expect(describeError(err)).toMatch(/parola ister.*salt okuma/);
    expect(isPasswordRequired(new ApiError(403, { code: 'FORBIDDEN', detail: 'x' }))).toBe(false);
    render(<ErrorState error={err} onRetry={() => {}} />);
    expect(screen.getByRole('link', { name: 'Parolayla giriş yap' }).getAttribute('href')).toBe('/app/giris');
    expect(screen.queryByRole('button', { name: 'Yeniden dene' })).toBeNull();
  });

  it('okuma uçları yerel oturumda çalışır', async () => {
    const mock = installMock({ senaryo: 'yerel', gecikme: '0' });
    expect((await mock.request('/v1/app/session')).body).toEqual({ authenticated: true, kind: 'local', locked: false, read_only: true });
    expect((await mock.request('/v1/stats/summary?period=2025-11')).status).toBe(200);
    expect((await mock.request('/v1/wrapped/2025')).status).toBe(200);
  });
});
