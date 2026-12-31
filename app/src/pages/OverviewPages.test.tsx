import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { MemoryRouter, Route, Routes, useLocation } from 'react-router';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { StatsSeriesRow } from '../api/types';
import { setLang } from '../lib/i18n';
import { parsePeriod } from '../lib/period';
import { installMock } from './_overviewMock';
import { Discover, isTmdbMissing } from './Discover';
import { heatRange, nowViews, Overview, rhythmHeading, rhythmRange } from './Overview';
import { MediaDetailPage } from './MediaDetailPage';
import { computePeaks, Summaries } from './Summaries';
import { ApiError } from '../api/errors';

function Where() {
  const l = useLocation();
  return <output data-testid="where">{l.pathname + l.search}</output>;
}
function mount(ui: React.ReactElement, url: string) {
  return render(<MemoryRouter initialEntries={[url]}>{ui}<Where /></MemoryRouter>);
}
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});
const T = { timeout: 5000 };

describe('Genel bakış', () => {
  it('canlı kart, birleşik vitrin, dört kaynak ve üç ritim görünümü', async () => {
    installMock({ gorsel: '0' });
    vi.stubGlobal('ResizeObserver', class {
      constructor(private callback: (entries: { contentRect: { width: number; height: number } }[]) => void) {}
      observe() { this.callback([{ contentRect: { width: 560, height: 190 } }]); }
      disconnect() {}
    });
    const { container } = mount(<Overview />, '/?period=2026-11');
    await screen.findByText('Şimdi dinleniyor', {}, T);
    await screen.findByRole('heading', { name: 'Devam Et ve Son Medyalar' }, T);
    expect(container.querySelector('.ov-now__progress')).toBeTruthy();
    expect(container.querySelector('.ov-period-hero')).toBeNull();
    expect(container.querySelectorAll('.ov-poster-card')).toHaveLength(5);
    expect(screen.getByRole('link', { name: /2026 yıl özeti/ }).getAttribute('href')).toBe('/ozetler?period=2026');
    expect(container.querySelectorAll('.ov-totals a')).toHaveLength(4);
    expect(screen.getAllByText(/▲|▼|= %0|yeni/).length).toBeGreaterThan(0);
    expect(await screen.findByRole('img', { name: /Aylık Aktivite Ritmi/ }, T)).toBeTruthy();
    await waitFor(() => expect(container.querySelectorAll('.k-chart .recharts-area-curve')).toHaveLength(4), T);
    expect(Array.from(container.querySelectorAll('.k-chart linearGradient stop:first-child'), stop => stop.getAttribute('stop-color')))
      .toEqual(['#f0506e', '#a98bfa', '#25b9e8', '#38d39f']);
    expect(await screen.findByText('Dönemin Öne Çıkanları', {}, T)).toBeTruthy();
    expect(screen.queryByRole('alert')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Isı haritası' }));
    await screen.findByRole('heading', { name: 'Son 12 ay gün gün' }, T);
    fireEvent.click(screen.getByRole('button', { name: 'Saatlik' }));
    await screen.findByRole('img', { name: 'Haftanın günü ve saate göre yoğunluk' }, T);
    // Görselsiz veri: poster yedeği (baş harf), img yok
    expect(container.querySelector('.ov-rank img')).toBeNull();
    expect(container.querySelector('.ov-rank .k-poster__initial')).not.toBeNull();
  });

  it('canlı kayıt yoksa dönem vitrini ve son incelemeler gösterilir', async () => {
    installMock();
    const inner = globalThis.fetch;
    const requests: string[] = [];
    vi.stubGlobal('fetch', (input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
      if (url.includes('/v1/now')) return Promise.resolve(Response.json({ listening: null, watching: null, game: null, app: null }));
      if (url.includes('/v1/reviews')) {
        requests.push(url);
        return Promise.resolve(Response.json({ items: [
          { title: 'Kıyıda', kind: 'movie', item_key: '1', rating: 8, body: 'Sakin bir anlatım.' },
          { title: 'Sis', kind: 'game', item_key: '2', rating: null, body: 'Gizli son', spoiler: true },
        ] }));
      }
      return inner(input, init);
    });
    const { container } = mount(<Overview />, '/?period=2026-11');
    await screen.findByText('Son İncelemeler ve Notlar', {}, T);
    expect(requests[0]).toContain('limit=4');
    expect(requests[0]).toContain('sort=updated');
    expect(container.querySelector('.ov-period-hero .ov-sentence')?.textContent).toMatch(/^Kasım 2026'da /);
    expect(screen.getByText('8/10').closest('a')?.getAttribute('href')).toBe('/incelemeler');
    expect(screen.getByText('Sakin bir anlatım.')).toBeTruthy();
    expect(screen.queryByText('Gizli son')).toBeNull();
  });

  it('karşılaştırma etiketi: süren dönemde (comparison.partial) "aynı günlerine", geçmiş dönemde eski metin', async () => {
    vi.useFakeTimers({ toFake: ['Date'], now: new Date(2026, 10, 21, 15, 0) });
    try {
      installMock();
      mount(<Overview />, '/?period=2026-11');
      await screen.findByRole('heading', { name: 'Devam Et ve Son Medyalar' }, T);
      expect(screen.getAllByText('geçen ayın aynı günlerine göre').length).toBeGreaterThan(0);
      expect(screen.queryByText('önceki aya göre')).toBeNull();
      cleanup();
      installMock();
      mount(<Overview />, '/?period=2026-10');
      await screen.findByRole('heading', { name: 'Devam Et ve Son Medyalar' }, T);
      expect(screen.getAllByText('önceki aya göre').length).toBeGreaterThan(0);
      expect(screen.queryByText('geçen ayın aynı günlerine göre')).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it('görsel kimliği varsa poster /v1/image/events/{id} ister', async () => {
    installMock();
    const { container } = mount(<Overview />, '/?period=2026-11');
    await screen.findByRole('heading', { name: 'Devam Et ve Son Medyalar' }, T);
    expect(container.querySelector('.ov-rank img')?.getAttribute('src')).toMatch(/^\/v1\/image\/events\//);
  });

  it('tür değiştirici albüm/sanatçı seçimini değiştirir; yıl dönemi aya çevrilir (yıl Yıl özeti sayfasındadır)', async () => {
    installMock();
    mount(<Overview />, '/?period=2025');
    await screen.findByRole('heading', { name: 'Devam Et ve Son Medyalar' }, T);
    fireEvent.click(screen.getByRole('button', { name: 'Müzik' }));
    fireEvent.click(screen.getByRole('button', { name: 'Sanatçılar' }));
    expect(screen.getByRole('button', { name: 'Sanatçılar' }).getAttribute('aria-pressed')).toBe('true');
    // Geçmiş yıl → o yılın ilk ayı; URL de güncellenir.
    await waitFor(() => expect(screen.getByTestId('where').textContent).toBe('/?period=2025-01'));
    expect(screen.getByText('Ocak 2025', { selector: '.ov-sentence__eyebrow' })).toBeTruthy();
  });

  it('boş: dönem için zarif boş durum, canlı hero yok', async () => {
    installMock({ senaryo: 'bos' });
    mount(<Overview />, '/?period=2026-11');
    expect(await screen.findByText('Bu dönemde kayıt yok', {}, T)).toBeTruthy();
    expect(screen.queryByText('Şimdi dinleniyor')).toBeNull();
    // Hangi kaynakların açık olduğu uygulama oturumundan okunamaz: iki durum da söylenir, Kaynaklar sayfasına bağlantı verilir.
    expect(screen.getByText(/Henüz kaynak bağlamadıysan/)).toBeTruthy();
    expect(screen.getByText(/ilk veriler birkaç dakika içinde gelir/)).toBeTruthy();
    expect(screen.getByRole('link', { name: /Kaynakları bağla/ }).getAttribute('href')).toBe('/panel/#/kaynaklar');
  });

  it('hata: ErrorState ve tekrar dene', async () => {
    installMock({ senaryo: 'hata' });
    mount(<Overview />, '/?period=2026-11');
    const alerts = await screen.findAllByRole('alert', {}, T);
    expect(within(alerts[0]!).getByRole('button', { name: 'Yeniden dene' })).toBeTruthy();
    // Özet başarısızsa alt paneller yüklenmez.
    await new Promise((r) => setTimeout(r, 300));
    expect(screen.getAllByRole('alert')).toHaveLength(1);
    expect(screen.getAllByText('Bu dönemin özeti hazırlanamadı. Yeniden dene; sürerse panelde Kaynaklar’a bak.')).toHaveLength(1);
  });

  it('şimdi: image_event ile hero backdrop ve poster /v1/image/events/{id} ister; rozet küçük görsel taşır', async () => {
    installMock();
    const { container } = mount(<Overview />, '/?period=2026-11');
    await screen.findByText('Şimdi dinleniyor', {}, T);
    expect(container.querySelector('.ov-now .k-hero__img')?.getAttribute('src')).toMatch(/^\/v1\/image\/events\/m\d\d$/);
    expect(container.querySelector('.ov-now__art img')?.getAttribute('src')).toMatch(/^\/v1\/image\/events\//);
    expect(container.querySelector('.ov-now__glyph')).toBeNull();
    expect(container.querySelectorAll('.ov-chip__art').length).toBeGreaterThan(0);
  });

  it('şimdi: görsel kimliği yoksa baş harf kutusu yerine ışımalı yedek, kompakt hero', async () => {
    installMock({ gorsel: '0' });
    const { container } = mount(<Overview />, '/?period=2026-11');
    await screen.findByText('Şimdi dinleniyor', {}, T);
    expect(container.querySelector('.ov-now__art')).toBeNull();
    expect(container.querySelector('.ov-now .k-poster__initial')).toBeNull();
    expect(container.querySelector('.ov-now__glyph svg')).not.toBeNull();
    expect(container.querySelector('.ov-now')?.getAttribute('data-size')).toBe('md');
    expect(container.querySelector('.ov-now__layout')?.getAttribute('data-art')).toBe('none');
  });

  it('kısmi: yalnız uygulama dolu → hero uygulama gösterir', async () => {
    installMock({ senaryo: 'kismi' });
    mount(<Overview />, '/?period=2026-11');
    expect(await screen.findByText('Şimdi aktif', {}, T)).toBeTruthy();
  });

  it('vitrin kartları: dizi (scope=show), film/oyun/kitap (scope=event) ayrıntı sayfasını açar; müzik kartları açmaz', async () => {
    installMock();
    const seen: string[] = [];
    const inner = globalThis.fetch;
    vi.stubGlobal('fetch', (input: RequestInfo | URL, init?: RequestInit) => {
      seen.push(typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url);
      return inner(input, init);
    });
    const { container } = render(
      <MemoryRouter initialEntries={['/?period=2026-11']}>
        <Routes>
          <Route path="/" element={<Overview />} />
          <Route path="/medya/:eventId" element={<MediaDetailPage />} />
        </Routes>
        <Where />
      </MemoryRouter>,
    );
    await screen.findByRole('heading', { name: 'Devam Et ve Son Medyalar' }, T);

    // Müzik kartlarında tetikleyici düğme yok
    expect(container.querySelector('.ov-rank[data-source="music"] .ov-rank__btn')).toBeNull();

    // Dizi -> /medya/:id?scope=show (modal açmadan doğrudan tam sayfaya yönlendirir)
    const showBtn = container.querySelector('.ov-rank[data-source="watch"] .ov-rank__btn') as HTMLButtonElement;
    expect(showBtn).toBeTruthy();
    expect(showBtn.closest('h3')).toBeTruthy();
    expect(showBtn.querySelector('div, h3, p')).toBeNull();
    fireEvent.click(showBtn);
    await screen.findByRole('button', { name: 'Geri' }, T);
    expect(screen.getByTestId('where').textContent).toMatch(/^\/medya\/.+\?scope=show$/);
    expect(screen.queryByRole('dialog')).toBeNull();
    await waitFor(() => expect(seen.some((u) => u.includes('/v1/media/events/') && u.includes('/detail?scope=show'))).toBe(true), T);
    fireEvent.click(screen.getByRole('button', { name: 'Geri' }));
    await screen.findByRole('heading', { name: 'Devam Et ve Son Medyalar' }, T);

    // Film -> /medya/:id?scope=event
    seen.length = 0;
    fireEvent.click(screen.getByRole('button', { name: 'İzleme' }));
    fireEvent.click(screen.getByRole('button', { name: 'Filmler' }));
    const movieBtn = await waitFor(() => {
      const b = container.querySelector('.ov-rank[data-source="watch"] .ov-rank__btn') as HTMLButtonElement | null;
      expect(b).not.toBeNull();
      return b!;
    }, T);
    fireEvent.click(movieBtn);
    await screen.findByRole('button', { name: 'Geri' }, T);
    expect(screen.getByTestId('where').textContent).toMatch(/^\/medya\/.+\?scope=event$/);
    expect(screen.queryByRole('dialog')).toBeNull();
    await waitFor(() => expect(seen.some((u) => u.includes('/v1/media/events/') && u.includes('/detail?scope=event'))).toBe(true), T);
    fireEvent.click(screen.getByRole('button', { name: 'Geri' }));
    await screen.findByRole('heading', { name: 'Devam Et ve Son Medyalar' }, T);

    // Oyun -> /medya/:id?scope=event
    seen.length = 0;
    const gameBtn = container.querySelector('.ov-rank[data-source="games"] .ov-rank__btn') as HTMLButtonElement;
    expect(gameBtn).toBeTruthy();
    fireEvent.click(gameBtn);
    await screen.findByRole('button', { name: 'Geri' }, T);
    expect(screen.getByTestId('where').textContent).toMatch(/^\/medya\/.+\?scope=event$/);
    expect(screen.queryByRole('dialog')).toBeNull();
    await waitFor(() => expect(seen.some((u) => u.includes('/v1/media/events/') && u.includes('/detail?scope=event'))).toBe(true), T);
    fireEvent.click(screen.getByRole('button', { name: 'Geri' }));
    await screen.findByRole('heading', { name: 'Devam Et ve Son Medyalar' }, T);

    // Kitap -> /medya/:id?scope=event
    seen.length = 0;
    const bookBtn = container.querySelector('.ov-rank[data-source="books"] .ov-rank__btn') as HTMLButtonElement;
    expect(bookBtn).toBeTruthy();
    fireEvent.click(bookBtn);
    await screen.findByRole('button', { name: 'Geri' }, T);
    expect(screen.getByTestId('where').textContent).toMatch(/^\/medya\/.+\?scope=event$/);
    expect(screen.queryByRole('dialog')).toBeNull();
    await waitFor(() => expect(seen.some((u) => u.includes('/v1/media/events/') && u.includes('/detail?scope=event'))).toBe(true), T);
  });

  it('görsel kimliği yokken vitrin kartlarında ayrıntı düğmesi gösterilmez', async () => {
    installMock({ gorsel: '0' });
    const { container } = mount(<Overview />, '/?period=2026-11');
    await screen.findByRole('heading', { name: 'Devam Et ve Son Medyalar' }, T);
    expect(container.querySelector('.ov-rank__btn')).toBeNull();
  });
});

describe('Genel bakış yardımcıları', () => {
  it('nowViews öncelik sırası', () => {
    expect(nowViews(undefined)).toEqual([]);
    const v = nowViews({
      app: { name: 'Editör', since: '2026-11-21T10:00:00Z' }, game: { name: 'Oyun', since: '2026-11-21T10:00:00Z' },
      listening: { album: 'A', artist: 'B', since: '2026-11-21T10:00:00Z', title: 'Parça' }, updated_at: '2026-11-21T10:00:00Z', watching: null,
    });
    expect(v.map((x) => x.source)).toEqual(['music', 'games', 'usage']);
    expect(v[0]).toMatchObject({ title: 'Parça', sub: 'B · A' });
    expect(v[0]!.eventId).toBeUndefined();
  });
  it('nowViews image_event kimliklerini taşır', () => {
    const t = '2026-11-21T10:00:00Z';
    const v = nowViews({
      app: null, game: { name: 'Oyun', since: t, image_event: 'g01' },
      listening: { album: null, artist: 'B', since: t, title: 'Parça', image_event: 'm01' }, updated_at: t,
      watching: { episode: null, episode_number: null, expires_at: null, season: null, show: null, since: t, started_at: null, title: 'Film', type: 'movie', image_event: 'w01' },
    });
    expect(v.map((x) => x.eventId)).toEqual(['m01', 'w01', 'g01']);
  });
  it('saatlik seri 400 kovayı aşmaz; ısı haritası ≤ 400 gün', () => {
    const today = new Date(Date.UTC(2026, 10, 21));
    for (const key of ['2026', '2026-11', '2026-W47', '2026-11-19']) {
      const r = rhythmRange(parsePeriod(key)!, today)!;
      expect((r.end.getTime() - r.start.getTime()) / 3_600_000).toBeLessThanOrEqual(400);
      const h = heatRange(parsePeriod(key)!, today);
      expect((h.to.getTime() - h.from.getTime()) / 86_400_000 + 1).toBeLessThanOrEqual(400);
    }
    expect(rhythmRange(parsePeriod('2027-01')!, today)).toBeNull();
  });
  it('ritim başlığı "Aralık 2026: son N gün" biçimindedir; N gerçek gün sayısıdır (en çok 16)', () => {
    const r = rhythmRange(parsePeriod('2026-11')!, new Date(Date.UTC(2026, 10, 28)))!;
    expect(rhythmHeading('Kasım 2026', r)).toBe('Kasım 2026: son 16 gün');
    const early = rhythmRange(parsePeriod('2026-12')!, new Date(Date.UTC(2026, 11, 9)))!;
    expect(rhythmHeading('Aralık 2026', early)).toMatch(/^Aralık 2026: son \d+ gün$/);
    setLang('en');
    expect(rhythmHeading('December 2026', r)).toBe('December 2026: last 16 days');
    setLang('tr');
  });
});

describe('Keşif', () => {
  it('dolu: devam, takvim (gün gruplu), öneriler, benzerler', async () => {
    installMock();
    const { container } = mount(<Discover />, '/kesif');
    expect(await screen.findByRole('heading', { name: 'İzlemeye devam et' }, T)).toBeTruthy();
    await waitFor(() => expect(container.querySelectorAll('.dc-continue').length).toBeGreaterThan(0), T);
    expect(container.querySelector('.dc-steps')).not.toBeNull();
    expect(await screen.findByRole('heading', { name: 'Yaklaşanlar' }, T)).toBeTruthy();
    await waitFor(() => expect(container.querySelectorAll('.dc-day').length).toBeGreaterThan(0), T);
    expect(await screen.findByRole('heading', { name: 'Sana önerilenler' }, T)).toBeTruthy();
    expect(await screen.findByRole('heading', { name: /gibi$/ }, T)).toBeTruthy();
    expect(screen.queryByText(/TMDB gerekiyor/)).toBeNull();
  });

  it('afişler: devam/takvim image_event ile olay ucundan, öneriler keşif ucundan istenir; poster_path boşsa görselsiz', async () => {
    installMock();
    const { container } = mount(<Discover />, '/kesif');
    await screen.findByRole('heading', { name: /gibi$/ }, T);
    await waitFor(() => {
      const srcs = Array.from(container.querySelectorAll('img.k-poster__img')).map((i) => i.getAttribute('src'));
      expect(srcs.some((s) => /^\/v1\/image\/events\/s\d+$/.test(s ?? ''))).toBe(true);
      expect(srcs.some((s) => /^\/v1\/image\/discover\/(movie|show)\/\d+$/.test(s ?? ''))).toBe(true);
    }, T);
    // mock: 6. önerinin poster_path'i null -> o kartta görsel yok
    const cards = Array.from(container.querySelectorAll('.dc-title'));
    expect(cards.length).toBeGreaterThanOrEqual(6);
    expect(cards[5]!.querySelector('img')).toBeNull();
    expect(cards[0]!.querySelector('img')).not.toBeNull();
  });

  it('gorsel=0: image_event yok ve poster_path boş; hiçbir keşif görseli istenmez', async () => {
    installMock({ gorsel: '0' });
    const { container } = mount(<Discover />, '/kesif');
    await screen.findByRole('heading', { name: /gibi$/ }, T);
    await waitFor(() => expect(container.querySelectorAll('.dc-continue').length).toBeGreaterThan(0), T);
    expect(container.querySelectorAll('img.k-poster__img').length).toBe(0);
  });

  it('boş: her bölüm zarif boş durum gösterir', async () => {
    installMock({ senaryo: 'bos' });
    mount(<Discover />, '/kesif');
    expect(await screen.findByText('Devam edecek dizi yok', {}, T)).toBeTruthy();
    expect(await screen.findByText('Önümüzdeki günlerde takvimde bir şey yok', {}, T)).toBeTruthy();
    expect(await screen.findByText('Takip ettiğin bir şey yok', {}, T)).toBeTruthy();
  });

  it('hata: continue 502 hata durumu; diğerleri 409 TMDB_NOT_CONFIGURED notu + /panel/ bağlantısı', async () => {
    installMock({ senaryo: 'hata' });
    mount(<Discover />, '/kesif');
    expect((await screen.findAllByRole('alert', {}, T)).length).toBeGreaterThan(0);
    await waitFor(() => expect(screen.getAllByText(/TMDB gerekiyor/).length).toBeGreaterThanOrEqual(2), T);
    expect(screen.getAllByText(/TMDB henüz bağlı değil.*Yönetim paneli/).length).toBeGreaterThanOrEqual(2);
    const link = screen.getAllByRole('link', { name: /TMDB’yi bağla/ })[0]!;
    expect(link.getAttribute('href')).toBe('/panel/#/kaynaklar');
  });

  it('aynı nedenle düşen bölümler tek uyarı gösterir', async () => {
    installMock();
    vi.stubGlobal('fetch', () => Promise.resolve(new Response(JSON.stringify({ code: 'UPSTREAM', detail: 'x' }), { status: 502, headers: { 'content-type': 'application/json' } })));
    mount(<Discover />, '/kesif');
    const alerts = await screen.findAllByRole('alert', {}, T);
    await new Promise((r) => setTimeout(r, 300));
    expect(screen.getAllByRole('alert')).toHaveLength(1);
    expect(within(alerts[0]!).getByRole('button', { name: 'Yeniden dene' })).toBeTruthy();
  });

  it('takvim: film çıkışı bölüm satırından ayrı gösterilir; takipteki film listede de görünür', async () => {
    installMock();
    const { container } = mount(<Discover />, '/kesif');
    await waitFor(() => expect(container.querySelectorAll('.dc-ep--movie').length).toBe(1), T);
    const movie = container.querySelector('.dc-ep--movie')!;
    expect(movie.getAttribute('data-kind')).toBe('movie');
    expect(within(movie as HTMLElement).getByText('Mercan Sokağı')).toBeTruthy();
    expect(movie.querySelector('.dc-ep__badge')?.textContent).toBe('Film');
    expect(movie.querySelector('img')?.getAttribute('src')).toBe('/v1/image/discover/movie/9001');
    expect(container.querySelectorAll('.dc-ep[data-kind="episode"]').length).toBeGreaterThan(0);
    // takip listesi: aynı film, "film" rozetiyle
    expect(await screen.findByRole('heading', { name: 'Takip listesi' }, T)).toBeTruthy();
    const row = await waitFor(() => {
      const r = container.querySelector('.dc-ep--follow');
      expect(r).not.toBeNull();
      return r as HTMLElement;
    }, T);
    expect(within(row).getByText('Mercan Sokağı')).toBeTruthy();
    expect(row.querySelector('.dc-ep__badge')?.textContent).toBe('Film');
  });

  it('takip et: öneri kartında düğme PUT yollar, "Takipte" olur ve takip listesine düşer', async () => {
    installMock();
    const seen: string[] = [];
    const inner = globalThis.fetch;
    vi.stubGlobal('fetch', (input: RequestInfo | URL, init?: RequestInit) => {
      seen.push(`${init?.method ?? 'GET'} ${typeof input === 'string' ? input : String(input)}`);
      return inner(input, init);
    });
    const { container } = mount(<Discover />, '/kesif');
    const title = await waitFor(() => {
      const h = container.querySelector('.dc-title .dc-follow__btn[aria-pressed="false"]');
      expect(h).not.toBeNull();
      return h as HTMLButtonElement;
    }, T);
    const name = title.getAttribute('aria-label')!;
    expect(name).toMatch(/^Takip et: /);
    fireEvent.click(title);
    await waitFor(() => expect(seen.some((s) => /^PUT \/v1\/discover\/follows\/(movie|show)\/\d+$/.test(s))).toBe(true), T);
    await waitFor(() => expect(screen.getAllByRole('button', { name: name.replace('Takip et', 'Takibi bırak') }).length).toBeGreaterThan(0), T);
    const pressed = container.querySelector('.dc-title .dc-follow[data-on="true"] .dc-follow__btn')!;
    expect(pressed.getAttribute('aria-pressed')).toBe('true');
    expect(pressed.textContent).toBe('Takipte');
    // liste yenilendi: iki kayıt (başlangıçtaki film + yeni)
    await waitFor(() => expect(container.querySelectorAll('.dc-ep--follow').length).toBe(2), T);
  });

  it('takibi bırak: takvim satırı ve liste kaydı kalkar; bırakılan dizi takvime dönmez', async () => {
    installMock();
    const { container } = mount(<Discover />, '/kesif');
    await waitFor(() => expect(container.querySelectorAll('.dc-ep--movie').length).toBe(1), T);
    const before = container.querySelectorAll('.dc-ep[data-kind="episode"]').length;
    const drop = within(container.querySelector('.dc-ep--movie') as HTMLElement).getByRole('button', { name: /^Takibi bırak: Mercan/ });
    fireEvent.click(drop);
    await waitFor(() => expect(container.querySelectorAll('.dc-ep--movie').length).toBe(0), T);
    expect(await screen.findByText('Takip ettiğin bir şey yok', {}, T)).toBeTruthy();
    // geçmişten gelen bir bölüm satırını bırak
    const ep = container.querySelector('.dc-ep[data-kind="episode"]') as HTMLElement;
    fireEvent.click(within(ep).getByRole('button', { name: /^Takibi bırak: / }));
    await waitFor(() => expect(container.querySelectorAll('.dc-ep[data-kind="episode"]').length).toBe(before - 1), T);
  });

  it('yazma reddedilirse (403) düğme hatayı gösterir ve durumu değiştirmez', async () => {
    installMock();
    const inner = globalThis.fetch;
    vi.stubGlobal('fetch', (input: RequestInfo | URL, init?: RequestInit) =>
      init?.method === 'PUT' ? Promise.resolve(new Response(JSON.stringify({ code: 'FORBIDDEN', detail: 'x' }), { status: 403, headers: { 'content-type': 'application/json' } })) : inner(input, init));
    const { container } = mount(<Discover />, '/kesif');
    const btn = await waitFor(() => {
      const b = container.querySelector('.dc-title .dc-follow__btn[aria-pressed="false"]');
      expect(b).not.toBeNull();
      return b as HTMLButtonElement;
    }, T);
    fireEvent.click(btn);
    const alert = await screen.findByText('Takip listesini yalnız sahip oturumu değiştirebilir.', {}, T);
    expect(alert.getAttribute('role')).toBe('alert');
    expect(btn.getAttribute('aria-pressed')).toBe('false');
    expect(btn.disabled).toBe(false);
  });

  it('isTmdbMissing yalnız 409 TMDB_NOT_CONFIGURED', () => {
    expect(isTmdbMissing(new ApiError(409, { code: 'TMDB_NOT_CONFIGURED', detail: 'x' }))).toBe(true);
    expect(isTmdbMissing(new ApiError(409, { code: 'BASKA', detail: 'x' }))).toBe(false);
    expect(isTmdbMissing(new Error('x'))).toBe(false);
  });
});

describe('Özetler', () => {
  it('yıl özeti: yıl kapağı, yıl cümlesi, en çoklar, değişim, en yoğun zamanlar, seri, Wrapped', async () => {
    installMock();
    const { container } = mount(<Summaries />, '/ozetler?period=2026');
    expect(await screen.findByRole('heading', { name: 'Yılın en çokları' }, T)).toBeTruthy();
    expect(container.querySelector('.sm-cover__year')?.textContent).toBe('2026');
    expect(container.querySelector('.sm-cover .ov-sentence')?.textContent).toMatch(/^2026'da .*müzik dinledin/);
    expect(screen.getByRole('link', { name: '2026 sunumunu aç' })).toBeTruthy();
    expect(container.querySelectorAll('.sm-top').length).toBeGreaterThanOrEqual(4);
    expect(screen.getByRole('heading', { name: 'Geçen döneme göre' })).toBeTruthy();
    expect(screen.getByRole('heading', { name: 'Ay ay yılın' })).toBeTruthy();
    expect(await screen.findByText('yıl için saat dökümü yok', {}, T)).toBeTruthy();
  });

  it('ay ya da gün seçiliyse o yıla çevrilir (ay özeti Genel bakış\'tadır)', async () => {
    installMock();
    const { container } = mount(<Summaries />, '/ozetler?period=2026-11-19');
    await waitFor(() => expect(screen.getByTestId('where').textContent).toBe('/ozetler?period=2026'));
    await waitFor(() => expect(container.querySelector('.sm-cover__year')?.textContent).toBe('2026'), T);
  });

  it('boş ve hata', async () => {
    installMock({ senaryo: 'bos' });
    const a = mount(<Summaries />, '/ozetler?period=2026');
    expect(await screen.findByText('Bu dönemde özet çıkarılacak veri yok', {}, T)).toBeTruthy();
    a.unmount();
    installMock({ senaryo: 'hata' });
    mount(<Summaries />, '/ozetler?period=2026');
    expect((await screen.findAllByRole('alert', {}, T)).length).toBeGreaterThan(0);
  });

  it('computePeaks en yoğun gün, hafta günü ve saati bulur', () => {
    const row = (date: string, hour: number | null, listen: number): StatsSeriesRow => ({
      counts: {}, date, end: '', key: hour === null ? date : `${date}T${String(hour).padStart(2, '0')}`, seconds: { listen }, start: '',
    });
    const days = [row('2026-11-16', null, 100), row('2026-11-17', null, 900), row('2026-11-18', null, 50)];
    const hours = [row('2026-11-17', 21, 800), row('2026-11-17', 9, 100), row('2026-11-16', 21, 100)];
    const p = computePeaks(days, hours);
    expect(p.day).toEqual({ date: '2026-11-17', value: 900 });
    expect(p.weekdays[1]).toBe(900);
    expect(p.hour).toBe(21);
    expect(computePeaks(days, null).hour).toBeNull();
  });
});
