import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { MemoryRouter, useLocation } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import { setAccent } from '../lib/accent';
import { readLang, setLang } from '../lib/i18n';
import { setTheme } from '../lib/theme';
import { NAV } from './nav';

function Where() {
  const l = useLocation();
  return <output data-testid="where">{l.pathname + l.search}</output>;
}

function mount(url: string) {
  return render(
    <MemoryRouter basename="/app" initialEntries={[url]}>
      <App />
      <Where />
    </MemoryRouter>,
  );
}

beforeEach(() => {
  vi.stubGlobal('matchMedia', (q: string) => ({ matches: false, media: q, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {}, onchange: null, dispatchEvent: () => false }));
});
afterEach(() => {
  cleanup();
  setLang('tr');
  vi.unstubAllGlobals();
});

function stubPhone() {
  vi.stubGlobal('matchMedia', (q: string) => ({ matches: q.includes('max-width: 860px'), media: q, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {}, onchange: null, dispatchEvent: () => false }));
}

describe('Üst çubuk (telefon)', () => {
  it('dönem türü ve ‹ › tek satırda; Karşılaştır ve Bugün ⋯ menüsünde', () => {
    stubPhone();
    mount('/app/?period=2026-10');
    expect(screen.getByRole('group', { name: 'Dönem türü' })).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Önceki dönem' })).toBeTruthy();
    expect(screen.queryByRole('checkbox', { name: 'Karşılaştır' })).toBeNull();
    expect(screen.queryByRole('button', { name: 'Bugün' })).toBeNull();
    const more = screen.getByRole('button', { name: 'Dönem seçenekleri' });
    expect(more.getAttribute('aria-expanded')).toBe('false');
    fireEvent.click(more);
    expect(more.getAttribute('aria-expanded')).toBe('true');
    fireEvent.click(screen.getByRole('checkbox', { name: 'Karşılaştır' }));
    expect(screen.getByTestId('where').textContent).toMatch(/compare=0/);
    fireEvent.click(screen.getByRole('button', { name: 'Bugün' }));
    expect(screen.getByTestId('where').textContent).toMatch(/period=\d{4}-\d\d(&|$)/);
    expect(screen.queryByRole('checkbox', { name: 'Karşılaştır' })).toBeNull();
  });

  it('Escape menüyü kapatır', () => {
    stubPhone();
    mount('/app/?period=2026-10');
    fireEvent.click(screen.getByRole('button', { name: 'Dönem seçenekleri' }));
    fireEvent.keyDown(document, { key: 'Escape' });
    expect(screen.queryByRole('checkbox', { name: 'Karşılaştır' })).toBeNull();
  });

  it('aşağı kaydırınca gizlenir, yukarı kaydırınca geri gelir', async () => {
    stubPhone();
    vi.stubGlobal('requestAnimationFrame', (cb: FrameRequestCallback) => setTimeout(() => cb(0), 0) as unknown as number);
    vi.stubGlobal('cancelAnimationFrame', (id: number) => clearTimeout(id));
    mount('/app/?period=2026-10');
    const bar = document.querySelector('.k-topbar') as HTMLElement;
    const scrollTo = (y: number) => {
      Object.defineProperty(window, 'scrollY', { value: y, configurable: true });
      fireEvent.scroll(window);
    };
    expect(bar.getAttribute('data-hidden')).toBe('false');
    scrollTo(300);
    await waitFor(() => expect(bar.getAttribute('data-hidden')).toBe('true'));
    scrollTo(200);
    await waitFor(() => expect(bar.getAttribute('data-hidden')).toBe('false'));
    scrollTo(0);
  });
});

describe('Kabuk', () => {
  it('menü bütün sayfaları ve yönetim paneli bağlantısını içerir', async () => {
    mount('/app/muzik');
    const nav = screen.getByRole('navigation', { name: 'Ana menü' });
    for (const n of NAV) expect(within(nav).getByRole('link', { name: n.label })).toBeTruthy();
    expect(screen.getByRole('link', { name: 'Kaynakları bağla ve ayarla, yönetim paneli' }).getAttribute('href')).toBe('/panel/');
    expect(screen.getByRole('heading', { level: 1 }).textContent).toBe('Müzik');
    await waitFor(() => expect(document.querySelector('.k-sec[data-source="music"]')).toBeTruthy());
  });

  it('aktif sayfa aria-current alır, menü gezintisi dönem parametresini korur', () => {
    mount('/app/izleme?period=2026-W47&senaryo=202');
    const nav = screen.getByRole('navigation', { name: 'Ana menü' });
    expect(within(nav).getByRole('link', { name: 'İzleme' }).getAttribute('aria-current')).toBe('page');
    fireEvent.click(within(nav).getByRole('link', { name: 'Oyunlar' }));
    expect(screen.getByTestId('where').textContent).toBe('/oyunlar?period=2026-W47&senaryo=202');
  });

  it('dönem seçici URL ile çalışır: tür, ileri/geri, karşılaştırma', () => {
    mount('/app/?period=2026-11');
    const group = screen.getByRole('group', { name: 'Dönem türü' });
    expect(within(group).getByRole('button', { name: 'Ay' }).getAttribute('aria-pressed')).toBe('true');
    fireEvent.click(screen.getByRole('button', { name: 'Önceki dönem' }));
    expect(screen.getByTestId('where').textContent).toBe('/?period=2026-10');
    fireEvent.click(within(group).getByRole('button', { name: 'Hafta' }));
    expect(screen.getByTestId('where').textContent).toMatch(/^\/\?period=2026-W\d\d$/);
    fireEvent.click(screen.getByRole('checkbox', { name: 'Karşılaştır' }));
    expect(screen.getByTestId('where').textContent).toMatch(/compare=0/);
    fireEvent.click(screen.getByRole('checkbox', { name: 'Karşılaştır' }));
    expect(screen.getByTestId('where').textContent).not.toMatch(/compare/);
  });

  it('geçersiz dönem anahtarında içinde bulunulan aya düşer', () => {
    mount('/app/?period=2026-99');
    const group = screen.getByRole('group', { name: 'Dönem türü' });
    expect(within(group).getByRole('button', { name: 'Ay' }).getAttribute('aria-pressed')).toBe('true');
  });

  it('Keşif sayfasında dönem seçici yoktur', () => {
    mount('/app/kesif');
    expect(screen.queryByRole('group', { name: 'Dönem türü' })).toBeNull();
  });

  it('telefon "Daha" menüsü kalan sayfaları açar', () => {
    mount('/app/');
    fireEvent.click(screen.getByRole('button', { name: 'Daha' }));
    const dlg = screen.getByRole('dialog');
    expect(within(dlg).getByRole('link', { name: 'Kitaplar' })).toBeTruthy();
    expect(within(dlg).getByRole('link', { name: 'Yıl özeti' })).toBeTruthy();
    fireEvent.click(within(dlg).getByRole('link', { name: 'Kullanım' }));
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('üst çubuktaki kaydırmalı anahtar karanlık ve aydınlık arasında geçer', () => {
    mount('/app/');
    const bar = document.querySelector<HTMLElement>('.k-topbar')!;
    const sw = () => within(bar).getByRole('switch', { name: 'Karanlık mod' }) as HTMLInputElement;
    // Kayıtlı seçim yok, sistem açık değil: karanlık görünür.
    expect(sw().checked).toBe(true);
    fireEvent.click(sw());
    expect(document.documentElement.getAttribute('data-theme')).toBe('light');
    expect(sw().checked).toBe(false);
    fireEvent.click(sw());
    expect(document.documentElement.getAttribute('data-theme')).toBe('dark');
    expect(sw().checked).toBe(true);
    setTheme('system');
  });

  it('aksan seçici paleti açar; seçim kökteki değişkenleri yazar ve saklanır, turkuaz varsayılandır', () => {
    mount('/app/');
    const bar = document.querySelector<HTMLElement>('.k-topbar')!;
    const root = document.documentElement;
    const btn = within(bar).getByRole('button', { name: 'Aksan rengi: Turkuaz' });
    expect(root.style.getPropertyValue('--accent-dark')).toBe('');
    fireEvent.click(btn);
    const group = within(bar).getByRole('radiogroup', { name: 'Aksan rengi' });
    const radios = within(group).getAllByRole('radio');
    expect(radios.map((r) => r.getAttribute('aria-label'))[0]).toBe('Turkuaz');
    expect(radios).toHaveLength(9);
    expect(within(group).getByRole('radio', { name: 'Turkuaz' }).getAttribute('aria-checked')).toBe('true');
    fireEvent.click(within(group).getByRole('radio', { name: 'Kırmızı' }));
    expect(root.style.getPropertyValue('--accent-dark')).toBe('#fd7e67');
    expect(root.style.getPropertyValue('--accent-light')).toBe('#ea0607');
    expect(localStorage.getItem('kapi.accent')).toBe('kirmizi');
    expect(within(group).getByRole('radio', { name: 'Kırmızı' }).getAttribute('aria-checked')).toBe('true');
    expect(within(bar).getByRole('button', { name: 'Aksan rengi: Kırmızı' })).toBeTruthy();
    fireEvent.keyDown(document, { key: 'Escape' });
    expect(within(bar).queryByRole('radiogroup')).toBeNull();
    // Turkuaza dönmek değişkenleri ve kaydı siler.
    setAccent('turkuaz');
    expect(root.style.getPropertyValue('--accent-dark')).toBe('');
    expect(localStorage.getItem('kapi.accent')).toBeNull();
    setAccent('olmayan');
    expect(root.style.getPropertyValue('--accent-dark')).toBe('');
  });

  it('dil seçici İngilizceye geçer, tercih saklanır ve arayüz İngilizce kurulur', () => {
    mount('/app/');
    const langs = within(document.querySelector<HTMLElement>('.k-topbar')!).getByRole('group', { name: 'Dil' });
    expect(within(langs).getByRole('button', { name: 'Türkçe' }).getAttribute('aria-pressed')).toBe('true');
    fireEvent.click(within(langs).getByRole('button', { name: 'English' }));
    expect(document.documentElement.lang).toBe('en');
    expect(readLang()).toBe('en');
    cleanup();
    mount('/app/?period=2026-10');
    const menu = screen.getByRole('navigation', { name: 'Main menu' });
    expect(within(menu).getByRole('link', { name: 'Overview' })).toBeTruthy();
    expect(within(menu).getByRole('link', { name: 'Music' })).toBeTruthy();
    expect(screen.getByRole('group', { name: 'Period type' })).toBeTruthy();
    expect(screen.getByText('October 2026')).toBeTruthy();
  });

  it('altbilgide yapımcı yazar', () => {
    mount('/app/');
    const footer = screen.getByRole('contentinfo');
    expect(footer.textContent).toContain('BnSirius tarafından');
    expect(footer.textContent).toContain('ile yapıldı');
    const link = within(footer).getByRole('link', { name: 'BnSirius' });
    expect(link.getAttribute('href')).toBe('https://bnsirius.com');
    expect(link.getAttribute('rel')).toContain('noopener');
    // Gizli imza ekran okuyucuya okunmaz.
    expect(footer.querySelector('.k-heart__secret')?.getAttribute('aria-hidden')).toBe('true');
  });

  it('bilinmeyen yol 404 sayfası gösterir', () => {
    mount('/app/yok');
    expect(screen.getByText('Sayfa bulunamadı')).toBeTruthy();
  });

  it('üst çubuk arama butonu ve Ctrl+K kısayolu /ara sayfasına götürür', async () => {
    mount('/app/');
    const bar = document.querySelector<HTMLElement>('.k-topbar')!;
    const searchBtn = within(bar).getByRole('link', { name: 'Ara (Ctrl+K)' });
    expect(searchBtn.getAttribute('href')).toBe('/app/ara');
    fireEvent.keyDown(window, { key: 'k', ctrlKey: true });
    await waitFor(() => expect(screen.getByTestId('where').textContent).toBe('/ara'));
  });
});
