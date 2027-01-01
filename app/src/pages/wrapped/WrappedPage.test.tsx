// Wrapped sunum ekranı: harness mock'u (TAMAMEN YAPAY veri) fetch yerine konur; gerçek servise istek yoktur.
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { MotionGlobalConfig } from 'motion/react';
import { MemoryRouter, useLocation } from 'react-router';
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { App } from '../../App';
import { timing } from '../../api/client';
import { installMock } from '../_overviewMock';
import { parseYear } from './WrappedPage';

function Where() {
  const l = useLocation();
  return <output data-testid="where">{l.pathname + l.search}</output>;
}
const mount = (url: string) => render(<MemoryRouter basename="/app" initialEntries={[url]}><App /><Where /></MemoryRouter>);
const T = { timeout: 5000 };
const saved = { ...timing };
const YEAR = new Date().getFullYear();

let urls: string[] = [];
function mock(options: Record<string, string> = {}) {
  const m = installMock({ gecikme: '0', ...options });
  urls = [];
  const inner = globalThis.fetch;
  vi.stubGlobal('fetch', (input: RequestInfo | URL, init?: RequestInit) => {
    urls.push(typeof input === 'string' ? input : input instanceof URL ? input.href : input.url);
    return inner(input, init);
  });
  return m;
}

beforeAll(() => { MotionGlobalConfig.skipAnimations = true; });
afterAll(() => { MotionGlobalConfig.skipAnimations = false; });
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  Object.assign(timing, saved);
});

const card = () => screen.getByRole('group', { name: /^\d+ \/ \d+: / });

describe('Wrapped sunumu', () => {
  it('yıl doğrulaması sunucuyla aynı', () => {
    const now = new Date('2026-11-25T12:00:00Z');
    expect(parseYear('2026', now)).toBe(2026);
    expect(parseYear('1970', now)).toBe(1970);
    expect(parseYear('1969', now)).toBeNull();
    expect(parseYear('2027', now)).toBeNull();
    expect(parseYear('26', now)).toBeNull();
    expect(parseYear('abcd', now)).toBeNull();
  });

  it('dolu yıl: giriş kartı, klavyeyle ileri/geri, Home/End, ilerleme çubuğu', async () => {
    mock();
    mount('/app/wrapped/2025');
    expect(await screen.findByRole('heading', { name: '2025' }, T)).toBeTruthy();
    expect(urls.some((u) => u.startsWith('/v1/wrapped/2025'))).toBe(true);
    expect(card().getAttribute('aria-label')).toMatch(/^1 \/ \d+: Yılın özeti$/);
    expect(screen.getByText('Yılın, kaynak kaynak.')).toBeTruthy();
    const total = Number(/\/ (\d+)/.exec(card().getAttribute('aria-label')!)![1]);
    const stage = card().parentElement!;
    await waitFor(() => expect(document.activeElement).toBe(stage));
    fireEvent.keyDown(stage, { key: 'ArrowRight' });
    await waitFor(() => expect(card().getAttribute('aria-label')).toMatch(/^2 \/ \d+: Müzik$/));
    expect(within(card()).getByText('dinleme')).toBeTruthy();
    // Yılın sanatçısı önce kapalı: ilk ileri hareketi onu açar, kart değişmez.
    expect(within(card()).getByText('Yılın sanatçısı')).toBeTruthy();
    expect(within(card()).getByText('Tahmin et…')).toBeTruthy();
    fireEvent.keyDown(window, { key: ' ' });
    await waitFor(() => expect(within(card()).queryByText('Tahmin et…')).toBeNull());
    expect(card().getAttribute('aria-label')).toMatch(/^2 \//);
    expect(within(card()).getByRole('img', { name: /./ })).toBeTruthy();
    fireEvent.keyDown(window, { key: ' ' });
    await waitFor(() => expect(card().getAttribute('aria-label')).toMatch(/^3 \//));
    fireEvent.keyDown(window, { key: 'ArrowLeft' });
    await waitFor(() => expect(card().getAttribute('aria-label')).toMatch(/^2 \//));
    fireEvent.keyDown(window, { key: 'End' });
    await waitFor(() => expect(card().getAttribute('aria-label')).toMatch(new RegExp(`^${total} / ${total}: Hepsi bir arada$`)));
    expect(screen.getByRole('button', { name: 'Sonraki kart' })).toHaveProperty('disabled', true);
    const tabs = screen.getAllByRole('tab');
    expect(tabs).toHaveLength(total);
    fireEvent.click(tabs[1]!);
    await waitFor(() => expect(card().getAttribute('aria-label')).toMatch(/^2 \//));
    fireEvent.keyDown(window, { key: 'Home' });
    await waitFor(() => expect(card().getAttribute('aria-label')).toMatch(/^1 \//));
    expect(screen.getByRole('button', { name: 'Önceki kart' })).toHaveProperty('disabled', true);
  });

  it('tekerlek ve dokunma ile geçiş; Esc yılın Yıl özeti sayfasına döner', async () => {
    mock({ senaryo: 'dolu' });
    mount('/app/wrapped/2025?senaryo=dolu');
    await screen.findByRole('heading', { name: '2025' }, T);
    const stage = card().parentElement!;
    fireEvent.wheel(stage, { deltaY: 120 });
    await waitFor(() => expect(card().getAttribute('aria-label')).toMatch(/^2 \//));
    fireEvent.wheel(stage, { deltaY: 120 }); // kilit süresi içinde: geçmez
    expect(card().getAttribute('aria-label')).toMatch(/^2 \//);
    // Seçeneklerden yanlış birini seç: kapak açılır, sonuç sırasını söyler.
    const choices = within(within(card()).getByRole('group', { name: 'Seçenekler' })).getAllByRole('button');
    expect(choices.length).toBeGreaterThanOrEqual(2);
    const answer = within(card()).getByText('Yılın sanatçısı').closest('figure')!;
    const wrong = choices[0]!; // doğru cevap hiçbir zaman ilk sırada değil
    const wrongName = wrong.textContent!;
    fireEvent.click(wrong);
    await waitFor(() => expect(within(card()).queryByText('Tahmin et…')).toBeNull());
    expect(within(card()).getByRole('status').textContent).toMatch(new RegExp(`^Değil: ${wrongName} \\d\\. sıradaydı\\.$`));
    expect(answer).toBeTruthy();
    vi.spyOn(stage, 'getBoundingClientRect').mockReturnValue({ left: 0, top: 0, width: 300, height: 600, right: 300, bottom: 600, x: 0, y: 0, toJSON() {} });
    // Sağa dokunma ileri, sola dokunma geri; yatay kaydırma ileri.
    fireEvent.pointerDown(stage, { clientX: 250, clientY: 300, pointerType: 'touch' });
    fireEvent.pointerUp(stage, { clientX: 250, clientY: 300, pointerType: 'touch' });
    await waitFor(() => expect(card().getAttribute('aria-label')).toMatch(/^3 \//));
    fireEvent.pointerDown(stage, { clientX: 40, clientY: 300, pointerType: 'touch' });
    fireEvent.pointerUp(stage, { clientX: 40, clientY: 300, pointerType: 'touch' });
    await waitFor(() => expect(card().getAttribute('aria-label')).toMatch(/^2 \//));
    fireEvent.pointerDown(stage, { clientX: 260, clientY: 300, pointerType: 'touch' });
    fireEvent.pointerUp(stage, { clientX: 120, clientY: 310, pointerType: 'touch' });
    await waitFor(() => expect(card().getAttribute('aria-label')).toMatch(/^3 \//));
    fireEvent.keyDown(window, { key: 'Escape' });
    await waitFor(() => expect(screen.getByTestId('where').textContent).toBe('/ozetler?senaryo=dolu&period=2025'));
  });

  it('içinde bulunulan yıl kısmi: "… kadar" yazar', async () => {
    mock();
    mount(`/app/wrapped/${YEAR}`);
    expect(await screen.findByText(/^Yıl sürüyor: \d{1,2} \S+'[ae] kadar$/, {}, T)).toBeTruthy();
    expect(screen.queryByRole('link', { name: `${YEAR + 1} yılı` })).toBeNull();
    expect(screen.getByRole('link', { name: `${YEAR - 1} yılı` }).getAttribute('href')).toBe(`/app/wrapped/${YEAR - 1}`);
  });

  it('boş yıl kendi ekranını gösterir; görünümün kapattığı bölüm hiç gösterilmez', async () => {
    mock();
    mount('/app/wrapped/2023');
    expect(await screen.findByRole('heading', { name: '2023 için kayıt yok' }, T)).toBeTruthy();
    cleanup();
    mock({ wrapped: 'kisitli' });
    mount('/app/wrapped/2025');
    await screen.findByRole('heading', { name: '2025' }, T);
    const names = screen.getAllByRole('tab').map((t) => t.getAttribute('aria-label'));
    expect(names.some((n) => /Müzik/.test(n!))).toBe(false);
    expect(names.some((n) => /Bilgisayar kullanımı/.test(n!))).toBe(false);
    expect(names.some((n) => /İzleme/.test(n!))).toBe(true);
    expect(screen.queryByText('Müzik')).toBeNull();
  });

  it('202: "hesaplanıyor" ekranı (boş yıl değil), sonra kartlar', async () => {
    Object.assign(timing, { pollInitialMs: 40, pollMaxMs: 40 });
    mock({ senaryo: '202' });
    mount('/app/wrapped/2025');
    expect(await screen.findByRole('heading', { name: '2025 hesaplanıyor' }, T)).toBeTruthy();
    expect(screen.queryByText(/kayıt yok/)).toBeNull();
    expect(await screen.findByRole('heading', { name: '2025' }, T)).toBeTruthy();
    expect(urls.filter((u) => u.startsWith('/v1/summary/jobs/')).length).toBeGreaterThanOrEqual(3);
  });

  it('422: bütçe ekranı, yeniden dene ve yıllık görünüm bağlantısı', async () => {
    mock({ senaryo: 'hata' });
    mount('/app/wrapped/2025?senaryo=hata');
    expect(await screen.findByRole('heading', { name: 'Bu yıl tek seferde hesaplanamadı' }, T)).toBeTruthy();
    expect(screen.getByRole('link', { name: 'Yıllık görünüme git' }).getAttribute('href')).toBe('/app/ozetler?senaryo=hata&period=2025');
    const before = urls.length;
    fireEvent.click(screen.getByRole('button', { name: 'Yeniden dene' }));
    await waitFor(() => expect(urls.length).toBeGreaterThan(before));
  });

  it('geçersiz yıl ve sunucu hatası kendi ekranında', async () => {
    mock();
    mount('/app/wrapped/2099');
    expect(await screen.findByRole('heading', { name: 'Bu yıl için özet yok' }, T)).toBeTruthy();
    expect(urls.some((u) => u.startsWith('/v1/wrapped/'))).toBe(false);
    cleanup();
    vi.unstubAllGlobals();
    installMock();
    vi.stubGlobal('fetch', () => Promise.resolve(new Response(JSON.stringify({ code: 'INTERNAL', detail: 'x' }), { status: 500, headers: { 'content-type': 'application/json' } })));
    mount('/app/wrapped/2025');
    expect(await screen.findByRole('heading', { name: 'Özet alınamadı' }, T)).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Yeniden dene' })).toBeTruthy();
  });

  it('/wrapped içinde bulunulan yıla gider', async () => {
    mock();
    mount('/app/wrapped?senaryo=dolu');
    await waitFor(() => expect(screen.getByTestId('where').textContent).toBe(`/wrapped/${YEAR}?senaryo=dolu`), T);
  });

  it('kapanış kartından paylaşım penceresi: biçim, boyut, gizlilik notu; Esc kapatır', async () => {
    mock();
    const proto = HTMLCanvasElement.prototype;
    const grad = { addColorStop() {} };
    const ctx = new Proxy({}, { get: (_t, k) => (k === 'measureText' ? () => ({ width: 10 }) : k === 'createRadialGradient' || k === 'createLinearGradient' ? () => grad : typeof k === 'string' && /^[a-z]/.test(k) ? () => undefined : undefined), set: () => true });
    vi.spyOn(proto, 'getContext').mockReturnValue(ctx as unknown as CanvasRenderingContext2D);
    mount('/app/wrapped/2025');
    await screen.findByRole('heading', { name: '2025' }, T);
    fireEvent.keyDown(window, { key: 'End' });
    await waitFor(() => expect(card().getAttribute('aria-label')).toMatch(/Hepsi bir arada$/));
    // Üst çubukta ve kapanış kartında iki düğme vardır; kartınkine basılır.
    fireEvent.click(within(card()).getByRole('button', { name: 'Paylaşım görseli' }));
    const dialog = await screen.findByRole('dialog', { name: 'Paylaşım görseli' });
    expect(within(dialog).getByRole('img', { name: 'Önizleme, 1080×1920' })).toBeTruthy();
    expect(within(dialog).getByText(/cihaz adı ya da bilgisayar adı yok/)).toBeTruthy();
    fireEvent.click(within(dialog).getByRole('button', { name: 'Kare 1:1' }));
    expect(within(dialog).getByRole('img', { name: 'Önizleme, 1080×1080' })).toBeTruthy();
    expect(within(dialog).getByRole('button', { name: /İndir/ }).textContent).toMatch(/1080×1080/);
    // Kart gezintisi pencere açıkken durur.
    const label = card().getAttribute('aria-label');
    act(() => { fireEvent.keyDown(window, { key: 'ArrowLeft' }); });
    expect(card().getAttribute('aria-label')).toBe(label);
    fireEvent.keyDown(window, { key: 'Escape' });
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  });
});

/** Kart başlıklarına (ilerleme çubuğu etiketleri) göre karta git. */
async function goTo(eyebrow: string) {
  const tab = screen.getAllByRole('tab').find((t) => new RegExp(`Card \\d+: ${eyebrow}$|\\d+\\. kart: ${eyebrow}$`).test(t.getAttribute('aria-label')!));
  expect(tab, eyebrow).toBeTruthy();
  fireEvent.click(tab!);
  await waitFor(() => expect(card().getAttribute('aria-label')).toMatch(new RegExp(`: ${eyebrow}$`)));
}
const tabNames = () => screen.getAllByRole('tab').map((t) => t.getAttribute('aria-label')!);

describe('üç ek kart (günün bölümleri, en yoğun günler, türler)', () => {
  it('mock veriyle çizilir; kapanıştan önce, aylık ilk 5 yok', async () => {
    mock();
    mount('/app/wrapped/2025');
    await screen.findByRole('heading', { name: '2025' }, T);
    expect(urls.some((u) => u.startsWith('/v1/wrapped/2025/day-parts'))).toBe(true);
    expect(urls.some((u) => u.startsWith('/v1/wrapped/2025/busiest-days'))).toBe(true);
    expect(urls.some((u) => u.startsWith('/v1/wrapped/2025/genres'))).toBe(true);
    expect(urls.some((u) => u.includes('monthly-top'))).toBe(false);
    const names = tabNames();
    expect(names.slice(-4).map((n) => n.replace(/^\d+\. kart: /, ''))).toEqual(['Günün bölümleri', 'En yoğun günler', 'Türler', 'Hepsi bir arada']);

    await goTo('Günün bölümleri');
    expect(within(card()).getByRole('heading', { name: 'Günün hangi saatindesin?' })).toBeTruthy();
    expect(within(card()).getAllByText('Akşam (18–24)', { exact: false }).length).toBeGreaterThan(0);
    expect(within(card()).getByText('En yoğun zaman dilimi')).toBeTruthy();

    await goTo('En yoğun günler');
    expect(within(card()).getByRole('heading', { name: 'Yılın en dolu günleri' })).toBeTruthy();
    expect(within(card()).getAllByText(/dinleme$/).length).toBeGreaterThan(0);

    await goTo('Türler');
    expect(within(card()).getByText('Rock')).toBeTruthy();
    expect(within(card()).getByText("Dinlemelerin %62'sinde tür biliniyor.")).toBeTruthy();
    expect(within(card()).getByText("İzlemelerin %48'inde tür biliniyor.")).toBeTruthy();
  });

  it("available:false (&turler=yok): türler kartı yok, diğer ikisi var", async () => {
    mock({ turler: 'yok' });
    mount('/app/wrapped/2025');
    await screen.findByRole('heading', { name: '2025' }, T);
    const names = tabNames().join('|');
    expect(names).not.toMatch(/Türler/);
    expect(names).toMatch(/Günün bölümleri/);
    expect(names).toMatch(/En yoğun günler/);
  });

  it('bir uç hata verirse yalnız o kart düşer (türler 500, en yoğun günler ağ hatası)', async () => {
    mock({ turler: 'hata' });
    const inner = globalThis.fetch;
    vi.stubGlobal('fetch', (input: RequestInfo | URL, init?: RequestInit) => {
      const u = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
      return /busiest-days/.test(u) ? Promise.reject(new TypeError('ağ')) : inner(input, init);
    });
    mount('/app/wrapped/2025');
    await screen.findByRole('heading', { name: '2025' }, T);
    const names = tabNames().join('|');
    expect(names).not.toMatch(/Türler|En yoğun günler/);
    expect(names).toMatch(/Günün bölümleri/);
    expect(names).toMatch(/Müzik/);
    expect(names).toMatch(/Hepsi bir arada/);
  });

  it('boş yıl: ek uçlar çağrılsa da kart ve kapak yok, boş ekran', async () => {
    mock();
    mount('/app/wrapped/2023');
    expect(await screen.findByRole('heading', { name: '2023 için kayıt yok' }, T)).toBeTruthy();
    expect(screen.queryAllByRole('tab')).toHaveLength(0);
  });

  it('İngilizce ve açık/koyu tema bağımsız: EN metin', async () => {
    mock();
    const { setLang } = await import('../../lib/i18n');
    setLang('en');
    try {
      mount('/app/wrapped/2025');
      await screen.findByRole('heading', { name: '2025' }, T);
      expect(tabNames().slice(-4, -1).map((n) => n.replace(/^Card \d+: /, ''))).toEqual(['Times of day', 'Busiest days', 'Genres']);
      await goTo('Genres');
      expect(within(card()).getByText('Genre is known for 62% of plays.')).toBeTruthy();
    } finally {
      setLang('tr');
    }
  });

  it('PNG özeti ek kart satırlarını taşır', async () => {
    mock();
    const proto = HTMLCanvasElement.prototype;
    const grad = { addColorStop() {} };
    const drawn: string[] = [];
    const ctx = new Proxy({}, { get: (_t, k) => (k === 'measureText' ? () => ({ width: 10 }) : k === 'fillText' ? (t: string) => { drawn.push(t); } : k === 'createRadialGradient' || k === 'createLinearGradient' ? () => grad : typeof k === 'string' && /^[a-z]/.test(k) ? () => undefined : undefined), set: () => true });
    vi.spyOn(proto, 'getContext').mockReturnValue(ctx as unknown as CanvasRenderingContext2D);
    // jsdom görsel yüklemez (4 sn zaman aşımı); kapaklar hemen "yüklenemedi" olsun, yedek renkle çizilir.
    vi.stubGlobal('Image', class { onload: (() => void) | null = null; onerror: (() => void) | null = null; decoding = ''; set src(_v: string) { queueMicrotask(() => this.onerror?.()); } });
    mount('/app/wrapped/2025');
    await screen.findByRole('heading', { name: '2025' }, T);
    fireEvent.keyDown(window, { key: 'End' });
    await waitFor(() => expect(card().getAttribute('aria-label')).toMatch(/Hepsi bir arada$/));
    fireEvent.click(within(card()).getByRole('button', { name: 'Paylaşım görseli' }));
    await screen.findByRole('dialog', { name: 'Paylaşım görseli' });
    await waitFor(() => expect(drawn).toContain('En yoğun zaman dilimi'));
    expect(drawn.some((t) => /· %\d+$/.test(t))).toBe(true);
  });
});

describe('tahmin', () => {
  it('doğru seçenek "Bildin!" der; ileri tuşu seçeneksiz de açar', async () => {
    mock();
    mount('/app/wrapped/2025');
    await screen.findByRole('heading', { name: '2025' }, T);
    fireEvent.keyDown(window, { key: 'ArrowRight' });
    await waitFor(() => expect(card().getAttribute('aria-label')).toMatch(/^2 \//));
    const names = within(within(card()).getByRole('group', { name: 'Seçenekler' })).getAllByRole('button').map((b) => b.textContent);
    // Doğru cevap: açılınca gösterilen ad. Önce ileri tuşu ile seçmeden aç, adı oku.
    fireEvent.keyDown(window, { key: 'ArrowRight' });
    await waitFor(() => expect(within(card()).queryByText('Tahmin et…')).toBeNull());
    const right = within(card()).getByText('Yılın sanatçısı').parentElement!.querySelector('strong')!.textContent!;
    expect(names).toContain(right);
    expect(within(card()).queryByRole('status')).toBeNull();
    cleanup();
    mock();
    mount('/app/wrapped/2025');
    await screen.findByRole('heading', { name: '2025' }, T);
    fireEvent.keyDown(window, { key: 'ArrowRight' });
    await waitFor(() => expect(card().getAttribute('aria-label')).toMatch(/^2 \//));
    fireEvent.click(within(card()).getByRole('button', { name: right }));
    expect(await within(card()).findByRole('status')).toHaveProperty('textContent', 'Bildin!');
  });
});

describe('Yıllık görünümden Wrapped', () => {
  it('yıl seçiliyken dönem seçicide ve yıl özetinde Wrapped bağlantısı; ay seçiliyken yok', async () => {
    mock();
    mount('/app/ozetler?period=2025&senaryo=dolu');
    const links = await screen.findAllByRole('link', { name: /2025/ }, T);
    const hrefs = links.map((l) => l.getAttribute('href'));
    expect(hrefs).toContain('/app/wrapped/2025?senaryo=dolu');
    expect(await screen.findByRole('link', { name: '2025 sunumunu aç' }, T)).toBeTruthy();
    cleanup();
    mock();
    mount('/app/?period=2025-11');
    await screen.findByRole('group', { name: 'Dönem türü' });
    expect(screen.queryByRole('link', { name: /Wrapped/ })).toBeNull();
  });
});
