// 7.4d onarım ekranı (`/app/kurulum/onarim`): kasası olup cihaz anahtarı kayıtsız masaüstü. Küçük yapay API (gerçek servis yok).
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MotionGlobalConfig } from 'motion/react';
import { MemoryRouter } from 'react-router';
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { App } from '../../App';
import { clearQueryCache } from '../../api/useQuery';

const T = { timeout: 5000 };
type Handler = (method: string, url: string, body: unknown) => { status: number; body?: unknown };
let calls: string[] = [];

function api(handler: Handler) {
  calls = [];
  clearQueryCache();
  vi.stubGlobal('matchMedia', (q: string) => ({ matches: false, media: q, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {}, onchange: null, dispatchEvent: () => false }));
  vi.stubGlobal('fetch', async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
    const method = String(init?.method ?? 'GET').toUpperCase();
    calls.push(`${method} ${url}`);
    const r = handler(method, url, typeof init?.body === 'string' ? JSON.parse(init.body) : undefined);
    return new Response(r.status === 204 ? null : JSON.stringify(r.body ?? {}), { status: r.status, headers: { 'Content-Type': 'application/json' } });
  });
}
const mount = () => render(<MemoryRouter basename="/app" initialEntries={['/app/kurulum/onarim']}><App /></MemoryRouter>);
const err = (status: number, code: string) => ({ status, body: { code, detail: 'x' } });

beforeAll(() => { MotionGlobalConfig.skipAnimations = true; });
afterAll(() => { MotionGlobalConfig.skipAnimations = false; });
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

describe('cihaz anahtarı onarımı', () => {
  it('parolasız yerel oturum (403): önce parolayla giriş, sonra anahtar kaydedilir', async () => {
    let loggedIn = false;
    let enrolled = false;
    api((m, u, body) => {
      if (u === '/v1/device/key' && m === 'GET') return loggedIn ? { status: 200, body: { enrolled, keyring_available: true } } : err(403, 'PASSWORD_REQUIRED');
      if (u === '/v1/panel/login') return (body as { password: string }).password === 'dogru-parola-12' ? ((loggedIn = true), { status: 204 }) : err(401, 'UNAUTHORIZED');
      if (u === '/v1/device/key' && m === 'POST') return ((enrolled = true), { status: 200, body: { enrolled: true } });
      return err(404, 'NOT_FOUND');
    });
    mount();
    await screen.findByRole('heading', { name: 'Parolanla giriş yap' }, T);
    fireEvent.change(screen.getByLabelText('Kasa parolası'), { target: { value: 'yanlis-parola' } });
    fireEvent.click(screen.getByRole('button', { name: 'Giriş yap' }));
    expect((await screen.findByRole('alert', undefined, T)).textContent).toBe('Parola yanlış.');
    fireEvent.change(screen.getByLabelText('Kasa parolası'), { target: { value: 'dogru-parola-12' } });
    fireEvent.click(screen.getByRole('button', { name: 'Giriş yap' }));
    await screen.findByRole('heading', { name: 'Kasa kendiliğinden açılsın' }, T);
    fireEvent.click(screen.getByRole('button', { name: 'Cihaz anahtarını kaydet' }));
    await screen.findByRole('heading', { name: 'Hazır' }, T);
    expect(calls).toContain('POST /v1/device/key');
    expect(screen.getByRole('link', { name: 'Uygulamaya git' }).getAttribute('href')).toBe('/app/');
  });

  it('anahtar zinciri hatası (409 DEVICE_KEYRING_UNAVAILABLE) anlatılır ve yeniden denenebilir', async () => {
    api((m, u) => {
      if (u === '/v1/device/key' && m === 'GET') return { status: 200, body: { enrolled: false, keyring_available: false } };
      if (u === '/v1/device/key' && m === 'POST') return err(409, 'DEVICE_KEYRING_UNAVAILABLE');
      return err(404, 'NOT_FOUND');
    });
    mount();
    await screen.findByRole('heading', { name: 'Kasa kendiliğinden açılsın' }, T);
    expect(screen.getByText('Anahtar zinciri bulunamadı')).toBeTruthy();
    expect(screen.getByDisplayValue('sudo pacman -S gnome-keyring libsecret')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Cihaz anahtarını kaydet' }));
    expect((await screen.findByText(/Anahtar zinciri bulunamadı ya da yazılamadı/, undefined, T)).textContent).toMatch(/her seferinde parola|her açılışta parola/);
    await waitFor(() => expect((screen.getByRole('button', { name: 'Cihaz anahtarını kaydet' }) as HTMLButtonElement).disabled).toBe(false));
  });

  it('zaten kayıtlıysa bunu söyler ve kaydet düğmesi çıkmaz', async () => {
    api((m, u) => (u === '/v1/device/key' && m === 'GET' ? { status: 200, body: { enrolled: true, keyring_available: true } } : err(404, 'NOT_FOUND')));
    mount();
    await screen.findByRole('heading', { name: 'Cihaz anahtarı zaten kayıtlı' }, T);
    expect(screen.queryByRole('button', { name: 'Cihaz anahtarını kaydet' })).toBeNull();
  });

  it('504 DEVICE_KEYRING_TIMEOUT: kilidini aç ve yeniden dene', async () => {
    api((m, u) => {
      if (u === '/v1/device/key' && m === 'GET') return { status: 200, body: { enrolled: false, keyring_available: true } };
      if (u === '/v1/device/key' && m === 'POST') return err(504, 'DEVICE_KEYRING_TIMEOUT');
      return err(404, 'NOT_FOUND');
    });
    mount();
    await screen.findByRole('heading', { name: 'Kasa kendiliğinden açılsın' }, T);
    fireEvent.click(screen.getByRole('button', { name: 'Cihaz anahtarını kaydet' }));
    expect((await screen.findByText(/Anahtar zinciri yanıt vermedi/, undefined, T)).textContent).toMatch(/Kilidini aç/);
  });
});
