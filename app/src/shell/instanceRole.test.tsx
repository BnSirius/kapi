// Ö12-1: sunucu rolünde VDS sayfası menüden (kenar çubuğu, mobil alt çubuk) kalkar ve /app/vds ana sayfaya yönlenir.
// Harness mock'u (TAMAMEN YAPAY veri) fetch yerine konur; `rol` parametresi `GET /v1/panel/session` `instance_role` döner.
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { MemoryRouter, useLocation } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import { clearQueryCache } from '../api/useQuery';
import { setLang } from '../lib/i18n';
import { installMock } from '../pages/_overviewMock';

vi.setConfig({ testTimeout: 20_000 });
const T = { timeout: 5000 };

function Where() {
  return <output data-testid="where">{useLocation().pathname}</output>;
}
function mount(url: string) {
  return render(<MemoryRouter basename="/app" initialEntries={[url]}><App /><Where /></MemoryRouter>);
}
function phone(on: boolean) {
  vi.stubGlobal('matchMedia', (q: string) => ({ matches: on && q.includes('max-width: 860px'), media: q, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {}, onchange: null, dispatchEvent: () => false }));
}

beforeEach(() => { clearQueryCache(); phone(false); });
afterEach(() => { cleanup(); vi.unstubAllGlobals(); setLang('tr'); });

describe('Örnek rolü: VDS sayfası', () => {
  it('server: menüde VDS yok, /vds ana sayfaya yönlenir', async () => {
    installMock({ gecikme: '0', rol: 'server' });
    mount('/app/vds');
    await waitFor(() => expect(screen.getByTestId('where').textContent).toBe('/'), T);
    expect(screen.queryByRole('link', { name: 'VDS' })).toBeNull();
    expect(screen.getByRole('link', { name: 'Keşif' })).toBeTruthy();
  });

  it('server (telefon): Daha menüsünde de VDS yok', async () => {
    phone(true);
    installMock({ gecikme: '0', rol: 'server' });
    mount('/app/');
    await waitFor(() => expect(screen.getByRole('button', { name: 'Daha' })).toBeTruthy(), T);
    fireEvent.click(screen.getByRole('button', { name: 'Daha' }));
    const sheet = within(screen.getByRole('dialog', { name: 'Daha fazla' }));
    expect(sheet.getByRole('link', { name: 'Keşif' })).toBeTruthy();
    await waitFor(() => expect(screen.getByTestId('where').textContent).toBe('/'), T);
    await new Promise((r) => setTimeout(r, 300)); // rol yanıtı gelsin
    expect(sheet.queryByRole('link', { name: 'VDS' })).toBeNull();
  });

  it('desktop: menüde VDS var ve /vds açılır', async () => {
    installMock({ gecikme: '0', rol: 'desktop' });
    mount('/app/vds');
    await waitFor(() => expect(screen.getAllByRole('link', { name: 'VDS' }).length).toBeGreaterThan(0), T);
    expect(screen.getByTestId('where').textContent).toBe('/vds');
  });

  it('rol alanı yoksa (uç hata verirse) masaüstü davranışı: VDS görünür', async () => {
    installMock({ gecikme: '0' });
    const inner = globalThis.fetch;
    vi.stubGlobal('fetch', (i: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof i === 'string' ? i : i instanceof URL ? i.href : i.url;
      return url === '/v1/panel/session' ? Promise.resolve(new Response('{}', { status: 500 })) : inner(i, init);
    });
    mount('/app/vds');
    await waitFor(() => expect(screen.getAllByRole('link', { name: 'VDS' }).length).toBeGreaterThan(0), T);
    expect(screen.getByTestId('where').textContent).toBe('/vds');
  });
});
