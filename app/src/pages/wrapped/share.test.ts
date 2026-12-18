// Paylaşım görseli: yerleşim (saf), boyutlar ve "tainted" canvas'ta görselsiz yedek. Canvas sahte bağlamla çizilir.
import { describe, expect, it, vi } from 'vitest';
import type { ShareSummary } from './model';
import { fitText, layoutShare, renderShareImage, SHARE_SIZE, shareFileName, type LoadedImage, type ShareDeps } from './share';

const summary: ShareSummary = {
  year: 2025,
  partialNote: null,
  persona: { label: 'Dinleyici tipin', name: 'Sadık' },
  insights: [],
  stats: [
    { source: 'music', value: '12.249', unit: 'dinleme' },
    { source: 'watch', value: '310', unit: 'izleme' },
    { source: 'games', value: '≈ 120 sa', unit: 'oyun' },
  ],
  tops: [
    { source: 'music', label: 'Yılın sanatçısı', name: 'Sarı Bulut Kolektifi', eventId: 'm08', ratio: '1:1' },
    { source: 'watch', label: 'Yılın dizisi', name: 'Dizi Bir', eventId: 's01', ratio: '2:3' },
    { source: 'games', label: 'Yılın oyunu', name: 'Oyun Bir', ratio: '16:9' },
  ],
};

/** Çağrıları kaydeden sahte 2B bağlam; metin genişliği karakter başına 10 px. */
function fakeCanvas(w: number, h: number, opts: { taintWithImages?: boolean } = {}) {
  const texts: string[] = [];
  let drewImage = false;
  const grad = { addColorStop() {} };
  const ctx = {
    fillStyle: '', font: '', textAlign: 'left', textBaseline: 'alphabetic', globalAlpha: 1,
    fillRect() {}, beginPath() {}, arc() {}, fill() {}, save() {}, restore() {}, clip() {}, rect() {}, roundRect() {},
    fillText(t: string) { texts.push(t); },
    measureText(t: string) { return { width: Array.from(t).length * 10 }; },
    drawImage() { drewImage = true; },
    createRadialGradient: () => grad, createLinearGradient: () => grad,
  };
  const canvas = {
    width: w, height: h,
    getContext: () => ctx,
    toBlob(cb: (b: Blob | null) => void) {
      if (opts.taintWithImages && drewImage) {
        const e = new Error('tainted');
        e.name = 'SecurityError';
        throw e;
      }
      cb(new Blob([`png ${w}x${h}`], { type: 'image/png' }));
    },
  };
  return { canvas: canvas as unknown as HTMLCanvasElement, texts, drew: () => drewImage };
}

function deps(opts: { taintWithImages?: boolean; images?: boolean } = {}) {
  const made: Array<ReturnType<typeof fakeCanvas>> = [];
  const d: ShareDeps = {
    createCanvas(w, h) {
      const c = fakeCanvas(w, h, opts);
      made.push(c);
      return c.canvas;
    },
    loadImage: vi.fn(async () => (opts.images === false ? null : ({ width: 300, height: 300 } as unknown as LoadedImage))),
  };
  return { d, made };
}

describe('paylaşım görseli', () => {
  it('boyutlar 1080×1920 ve 1080×1080; dosya adı boyutu taşır', async () => {
    expect(SHARE_SIZE.story).toEqual({ w: 1080, h: 1920 });
    expect(SHARE_SIZE.square).toEqual({ w: 1080, h: 1080 });
    for (const format of ['story', 'square'] as const) {
      const { d, made } = deps();
      const img = await renderShareImage(summary, format, d);
      expect([img.width, img.height]).toEqual([SHARE_SIZE[format].w, SHARE_SIZE[format].h]);
      expect([made[0]!.canvas.width, made[0]!.canvas.height]).toEqual([img.width, img.height]);
      expect(img.blob.type).toBe('image/png');
      expect(img.withImages).toBe(true);
    }
    expect(shareFileName(2025, 'story')).toBe('kapi-2025-1080x1920.png');
    expect(shareFileName(2025, 'square')).toBe('kapi-2025-1080x1080.png');
  });

  it('yerleşim yalnız özetteki metinleri yazar ve her şey tuvalin içinde kalır', () => {
    for (const format of ['story', 'square'] as const) {
      const { w, h } = SHARE_SIZE[format];
      const ops = layoutShare(summary, format, '#2dd4bf');
      const allowed = new Set([
        'kapi', 'YILIN ÖZETİ', '2025', 'kapi ile kendi verinden', 'Dinleyici tipin', 'Sadık',
        ...summary.stats.flatMap((s) => [s.value, s.unit]),
        ...summary.tops.flatMap((t) => [t.name, t.label.toLocaleUpperCase('tr-TR')]),
      ]);
      for (const op of ops) {
        if (op.t === 'text') {
          expect(allowed.has(op.text), op.text).toBe(true);
          expect(op.y).toBeGreaterThan(0);
          expect(op.y).toBeLessThanOrEqual(h);
        }
        if (op.t === 'image') {
          expect(op.x + op.w).toBeLessThanOrEqual(w);
          expect(op.y + op.h).toBeLessThanOrEqual(h);
        }
      }
      // Görselsiz satır (oyun) yedek baş harf taşır; kimliği yoktur.
      expect(ops.filter((o) => o.t === 'image').map((o) => (o.t === 'image' ? o.eventId : null))).toEqual(['m08', 's01', undefined]);
    }
  });

  it('hikâyede beş sayı ve üç kapak çakışmaz', () => {
    const five: ShareSummary = { ...summary, partialNote: 'Yıl sürüyor: 25 Kasım\'a kadar', stats: [...summary.stats, { source: 'books', value: '12', unit: 'kitap bitirdin' }, { source: 'usage', value: '900 sa', unit: 'uygulamalarda' }] };
    const ops = layoutShare(five, 'story', '#2dd4bf');
    const statY = Math.max(...ops.filter((o) => o.t === 'text' && five.stats.some((s) => s.unit === o.text)).map((o) => (o.t === 'text' ? o.y : 0)));
    const imgY = Math.min(...ops.filter((o) => o.t === 'image').map((o) => (o.t === 'image' ? o.y : Infinity)));
    expect(statY).toBeLessThan(imgY);
  });

  it('canvas "tainted" olursa (SecurityError) görselsiz yedekle yeniden çizilir', async () => {
    const { d, made } = deps({ taintWithImages: true });
    const img = await renderShareImage(summary, 'story', d);
    expect(img.withImages).toBe(false);
    expect(made).toHaveLength(2);
    expect(made[0]!.drew()).toBe(true);
    expect(made[1]!.drew()).toBe(false);
    expect(made[1]!.texts).toContain('Sarı Bulut Kolektifi');
  });

  it('kapak yüklenemezse görselsiz çizilir; başka hata yukarı iletilir', async () => {
    const { d, made } = deps({ images: false });
    const img = await renderShareImage(summary, 'square', d);
    expect(img.withImages).toBe(false);
    expect(made[0]!.drew()).toBe(false);
    const broken: ShareDeps = { createCanvas: () => ({ getContext: () => null }) as unknown as HTMLCanvasElement, loadImage: async () => null };
    await expect(renderShareImage(summary, 'story', broken)).rejects.toThrow(/Canvas/);
  });

  it('uzun metin üç noktayla kısaltılır', () => {
    const ctx = { measureText: (t: string) => ({ width: Array.from(t).length * 10 }) as TextMetrics };
    expect(fitText(ctx, 'kısa', 100)).toBe('kısa');
    const cut = fitText(ctx, 'Çok uzun bir sanatçı adı burada', 120);
    expect(cut.endsWith('…')).toBe(true);
    expect(Array.from(cut).length * 10).toBeLessThanOrEqual(120);
  });

  it('ek kart özetleri PNG yerleşiminde yer alır ve sayılar ile kapaklarla çakışmaz', () => {
    const insights = [
      { label: 'En yoğun zaman dilimi', value: 'Akşam (18–24)' },
      { label: 'Müzik', value: '12 Mayıs Pazartesi · 80 dinleme' },
      { label: 'Müzik: en çok geçen tür', value: 'Rock · %41' },
    ];
    const five: ShareSummary = { ...summary, partialNote: "Yıl sürüyor: 25 Kasım'a kadar", insights, stats: [...summary.stats, { source: 'books', value: '12', unit: 'kitap bitirdin' }, { source: 'usage', value: '900 sa', unit: 'uygulamalarda' }] };
    for (const format of ['story', 'square'] as const) {
      const { h } = SHARE_SIZE[format];
      const ops = layoutShare(five, format, '#2dd4bf');
      const texts = ops.filter((o) => o.t === 'text');
      for (const i of insights) {
        expect(texts.some((o) => o.t === 'text' && o.text === i.label), i.label).toBe(true);
        expect(texts.some((o) => o.t === 'text' && o.text === i.value), i.value).toBe(true);
      }
      const insY = texts.filter((o) => o.t === 'text' && insights.some((i) => i.value === o.text)).map((o) => (o.t === 'text' ? o.y : 0));
      const unitY = texts.filter((o) => o.t === 'text' && five.stats.some((st) => st.unit === o.text)).map((o) => (o.t === 'text' ? o.y : 0));
      const imgY = Math.min(...ops.filter((o) => o.t === 'image').map((o) => (o.t === 'image' ? o.y : Infinity)));
      expect(Math.min(...insY)).toBeGreaterThan(Math.max(...unitY));
      expect(Math.max(...insY) + 10).toBeLessThanOrEqual(imgY);
      expect(Math.max(...insY)).toBeLessThanOrEqual(h);
    }
  });
});
