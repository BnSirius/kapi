// Wrapped paylaşım görseli: tarayıcıda canvas ile 1080×1920 (hikâye) ya da 1080×1080 (kare) PNG.
// Görsele yalnız kartlarda görünen özet girer (`ShareSummary`); cihaz adı, hostname vb. hiç yoktur.
// Kapaklar aynı origin'deki görsel proxy'den gelir (CSP `img-src 'self'`); yine de canvas "tainted" olursa
// (toBlob SecurityError) görsel görselsiz yedekle yeniden çizilir.
import { eventImageUrl } from '../../api/endpoints';
import { initialOf } from '../../components/Poster';
import { ACCENTS, readAccent } from '../../lib/accent';
import type { SourceKey } from '../../lib/sources';
import type { ShareSummary } from './model';
import { L } from '../../lib/i18n';

export type ShareFormat = 'story' | 'square';
export const SHARE_SIZE: Record<ShareFormat, { w: number; h: number }> = {
  story: { w: 1080, h: 1920 },
  square: { w: 1080, h: 1080 },
};

/** Koyu tema kaynak renkleri (tokens.css ile aynı); görsel her temada koyu zeminlidir. */
export const SOURCE_COLOR: Record<SourceKey, string> = {
  music: '#f0506e', watch: '#a98bfa', games: '#25b9e8', books: '#f5b13a', usage: '#38d39f', work: '#fb8b3d',
};
const BG = '#07080b';
const TEXT = '#eef0f5';
const TEXT_2 = '#b2b9c8';
const TEXT_3 = '#7d8496';
const FONT = "'Inter Variable', Inter, system-ui, sans-serif";

export type ShareOp =
  | { t: 'bg'; w: number; h: number; glows: Array<{ x: number; y: number; r: number; color: string }> }
  | { t: 'text'; text: string; x: number; y: number; size: number; weight: number; color: string; align?: 'left' | 'right' | 'center'; maxWidth: number }
  | { t: 'dot'; x: number; y: number; r: number; color: string }
  | { t: 'image'; eventId?: string; x: number; y: number; w: number; h: number; radius: number; color: string; initial: string };

const RATIO_H: Record<string, number> = { '1:1': 1, '2:3': 1.5, '16:9': 9 / 16 };

export function accentColor(): string {
  return (ACCENTS.find((a) => a.id === readAccent()) ?? ACCENTS[0]!).dark;
}

/** Saf yerleşim: hangi metin ve görsel nereye çizilecek. Metinler yalnız `summary`den gelir. */
export function layoutShare(s: ShareSummary, format: ShareFormat, accent: string = accentColor()): ShareOp[] {
  const { w, h } = SHARE_SIZE[format];
  const story = format === 'story';
  const pad = 88;
  const inner = w - pad * 2;
  const ops: ShareOp[] = [];
  const colors = s.stats.map((x) => SOURCE_COLOR[x.source]);
  ops.push({
    t: 'bg', w, h,
    glows: [
      { x: w * 0.85, y: h * 0.08, r: w * 0.9, color: accent },
      { x: w * 0.05, y: h * 0.62, r: w * 0.8, color: colors[0] ?? accent },
      { x: w * 0.9, y: h * 0.98, r: w * 0.7, color: colors[1] ?? accent },
    ],
  });
  ops.push({ t: 'text', text: 'kapi', x: pad, y: story ? 150 : 118, size: story ? 52 : 44, weight: 800, color: TEXT, maxWidth: 400 });
  ops.push({ t: 'text', text: L('YILIN ÖZETİ', 'YEAR IN REVIEW'), x: w - pad, y: story ? 150 : 118, size: story ? 30 : 26, weight: 700, color: accent, align: 'right', maxWidth: 560 });
  const yearY = story ? 520 : 330;
  ops.push({ t: 'text', text: String(s.year), x: pad - 8, y: yearY, size: story ? 300 : 210, weight: 800, color: TEXT, maxWidth: inner + 16 });
  let y = yearY + (story ? 80 : 62);
  const lineH = story ? 58 : 42;
  if (s.partialNote) {
    ops.push({ t: 'text', text: s.partialNote, x: pad, y, size: story ? 36 : 30, weight: 600, color: TEXT_2, maxWidth: inner });
    y += lineH;
  }
  // Dinleyici tipi (kimlik kartı): etiket + ad, müzik renginde.
  if (s.persona) {
    ops.push({ t: 'text', text: s.persona.label, x: pad, y, size: story ? 32 : 26, weight: 600, color: TEXT_2, maxWidth: story ? 310 : 235 });
    ops.push({ t: 'text', text: s.persona.name, x: story ? pad + 330 : pad + 250, y, size: story ? 44 : 34, weight: 800, color: SOURCE_COLOR.music, maxWidth: inner - (story ? 330 : 250) });
    y += lineH;
  }
  const insights = s.insights.slice(0, 3);
  // Sayılar
  if (story) {
    y += 62;
    // Ek kart özetleri varsa sayı aralığı ve kapak bloğu biraz sıkışır (çakışmaz: son sayı ≤ 1240, özetler ≤ 1400, kapaklar ≥ 1452).
    const pitch = insights.length > 0 ? 104 : 124;
    for (const st of s.stats.slice(0, 5)) {
      const color = SOURCE_COLOR[st.source];
      ops.push({ t: 'dot', x: pad + 12, y: y - 24, r: 12, color });
      ops.push({ t: 'text', text: st.value, x: pad + 48, y, size: 70, weight: 800, color, maxWidth: inner - 48 });
      ops.push({ t: 'text', text: st.unit, x: pad + 48, y: y + 46, size: 32, weight: 600, color: TEXT_2, maxWidth: inner - 48 });
      y += pitch;
    }
    if (insights.length > 0) y += -pitch + 46 + 56;
    for (const ins of insights) {
      ops.push({ t: 'text', text: ins.label, x: pad, y, size: 24, weight: 600, color: TEXT_3, maxWidth: 330 });
      ops.push({ t: 'text', text: ins.value, x: pad + 350, y, size: 30, weight: 700, color: TEXT, maxWidth: inner - 350 });
      y += 48;
    }
  } else {
    y += 48;
    const colW = inner / 2;
    s.stats.slice(0, 4).forEach((st, i) => {
      const x = pad + (i % 2) * colW;
      const yy = y + Math.floor(i / 2) * 130;
      const color = SOURCE_COLOR[st.source];
      ops.push({ t: 'text', text: st.value, x, y: yy, size: 58, weight: 800, color, maxWidth: colW - 24 });
      ops.push({ t: 'text', text: st.unit, x, y: yy + 42, size: 28, weight: 600, color: TEXT_2, maxWidth: colW - 24 });
    });
    // Ek kart özetleri: 2 satırlık sayı bloğunun altı ile kapak bloğu (h - 250) arasına sığar (son satır ≤ 806).
    let iy = y + (Math.ceil(Math.min(4, s.stats.length) / 2) - 1) * 130 + 42 + 42;
    for (const ins of insights) {
      ops.push({ t: 'text', text: ins.label, x: pad, y: iy, size: 20, weight: 600, color: TEXT_3, maxWidth: 300 });
      ops.push({ t: 'text', text: ins.value, x: pad + 320, y: iy, size: 26, weight: 700, color: TEXT, maxWidth: inner - 320 });
      iy += 34;
    }
  }
  // Yılın en çokları (kapaklı)
  const tops = s.tops.slice(0, 3);
  if (tops.length > 0) {
    if (story) {
      // En çok 5 sayı 1320 px'te biter; üç satırlık kapak bloğu 1350'den başlar (çakışmaz).
      const size = insights.length > 0 ? 110 : 140;
      const gap = insights.length > 0 ? 24 : 30;
      let ty = h - 90 - tops.length * (size + gap) + gap;
      for (const top of tops) {
        // 140 px kutuya oranıyla sığar: kare 140×140, poster 93×140, geniş 140×79 (ortalanır).
        const r = RATIO_H[top.ratio] ?? 1;
        const iw = r > 1 ? Math.round(size / r) : size;
        const ih = r > 1 ? size : Math.round(size * r);
        ops.push({ t: 'image', eventId: top.eventId, x: pad + (size - iw) / 2, y: ty + (size - ih) / 2, w: iw, h: ih, radius: 18, color: SOURCE_COLOR[top.source], initial: initialOf(top.name) });
        ops.push({ t: 'text', text: top.label.toLocaleUpperCase(L('tr-TR', 'en-US')), x: pad + size + 36, y: ty + 58, size: 26, weight: 700, color: SOURCE_COLOR[top.source], maxWidth: inner - size - 36 });
        ops.push({ t: 'text', text: top.name, x: pad + size + 36, y: ty + 102, size: 40, weight: 700, color: TEXT, maxWidth: inner - size - 36 });
        ty += size + gap;
      }
    } else {
      const gap = 28;
      const cw = (inner - gap * 2) / 3;
      const ty = h - 250;
      tops.forEach((top, i) => {
        const x = pad + i * (cw + gap);
        ops.push({ t: 'image', eventId: top.eventId, x, y: ty, w: 96, h: 96, radius: 14, color: SOURCE_COLOR[top.source], initial: initialOf(top.name) });
        ops.push({ t: 'text', text: top.label.toLocaleUpperCase(L('tr-TR', 'en-US')), x, y: ty + 136, size: 20, weight: 700, color: SOURCE_COLOR[top.source], maxWidth: cw });
        ops.push({ t: 'text', text: top.name, x, y: ty + 172, size: 30, weight: 700, color: TEXT, maxWidth: cw });
      });
    }
  }
  ops.push({ t: 'text', text: L('kapi ile kendi verinden', 'made from your own data with kapi'), x: w - pad, y: h - 44, size: story ? 24 : 20, weight: 500, color: TEXT_3, align: 'right', maxWidth: inner });
  return ops;
}

// ---- çizim ---------------------------------------------------------------------------------------

type Ctx = Pick<CanvasRenderingContext2D,
  'fillStyle' | 'font' | 'textAlign' | 'textBaseline' | 'globalAlpha' | 'fillRect' | 'fillText' | 'measureText' | 'beginPath' | 'arc' | 'fill'
  | 'save' | 'restore' | 'clip' | 'drawImage' | 'createRadialGradient' | 'createLinearGradient' | 'roundRect' | 'rect'>;

/** `maxWidth`e sığmayan metni üç noktayla kısaltır. */
export function fitText(ctx: Pick<CanvasRenderingContext2D, 'measureText'>, text: string, maxWidth: number): string {
  if (ctx.measureText(text).width <= maxWidth) return text;
  const chars = Array.from(text);
  let lo = 0;
  let hi = chars.length;
  while (lo < hi) {
    const mid = Math.ceil((lo + hi) / 2);
    if (ctx.measureText(chars.slice(0, mid).join('').trimEnd() + '…').width <= maxWidth) lo = mid;
    else hi = mid - 1;
  }
  return chars.slice(0, lo).join('').trimEnd() + '…';
}

function roundedPath(ctx: Ctx, x: number, y: number, w: number, h: number, r: number) {
  ctx.beginPath();
  if (typeof ctx.roundRect === 'function') ctx.roundRect(x, y, w, h, r);
  else ctx.rect(x, y, w, h);
}

/** Görüntüyü kutuyu dolduracak biçimde (object-fit: cover) kırpar. */
function drawCover(ctx: Ctx, img: CanvasImageSource & { width: number; height: number }, x: number, y: number, w: number, h: number) {
  const iw = img.width || w;
  const ih = img.height || h;
  const scale = Math.max(w / iw, h / ih);
  const sw = w / scale;
  const sh = h / scale;
  ctx.drawImage(img, (iw - sw) / 2, (ih - sh) / 2, sw, sh, x, y, w, h);
}

export type LoadedImage = CanvasImageSource & { width: number; height: number };

export function paintShare(ctx: Ctx, ops: ShareOp[], images: ReadonlyMap<string, LoadedImage>): void {
  for (const op of ops) {
    if (op.t === 'bg') {
      ctx.fillStyle = BG;
      ctx.fillRect(0, 0, op.w, op.h);
      for (const g of op.glows) {
        const grad = ctx.createRadialGradient(g.x, g.y, 0, g.x, g.y, g.r);
        grad.addColorStop(0, `${g.color}55`);
        grad.addColorStop(1, `${g.color}00`);
        ctx.fillStyle = grad;
        ctx.fillRect(0, 0, op.w, op.h);
      }
    } else if (op.t === 'text') {
      ctx.font = `${op.weight} ${op.size}px ${FONT}`;
      ctx.fillStyle = op.color;
      ctx.textAlign = op.align ?? 'left';
      ctx.textBaseline = 'alphabetic';
      ctx.fillText(fitText(ctx, op.text, op.maxWidth), op.x, op.y);
    } else if (op.t === 'dot') {
      ctx.fillStyle = op.color;
      ctx.beginPath();
      ctx.arc(op.x, op.y, op.r, 0, Math.PI * 2);
      ctx.fill();
    } else {
      ctx.save();
      roundedPath(ctx, op.x, op.y, op.w, op.h, op.radius);
      ctx.clip();
      const img = op.eventId ? images.get(op.eventId) : undefined;
      if (img) {
        drawCover(ctx, img, op.x, op.y, op.w, op.h);
      } else {
        // Görselsiz yedek: kaynak renginde degrade + baş harf (uygulamadaki Poster yedeği gibi).
        const grad = ctx.createLinearGradient(op.x, op.y, op.x + op.w, op.y + op.h);
        grad.addColorStop(0, `${op.color}cc`);
        grad.addColorStop(1, `${op.color}33`);
        ctx.fillStyle = grad;
        ctx.fillRect(op.x, op.y, op.w, op.h);
        ctx.font = `800 ${Math.round(Math.min(op.w, op.h) * 0.46)}px ${FONT}`;
        ctx.fillStyle = 'rgba(255,255,255,0.9)';
        ctx.textAlign = 'center';
        ctx.textBaseline = 'middle';
        ctx.fillText(op.initial, op.x + op.w / 2, op.y + op.h / 2);
      }
      ctx.restore();
    }
  }
}

// ---- tarayıcı bağımlılıkları (testte değiştirilir) ------------------------------------------------

export interface ShareDeps {
  createCanvas(w: number, h: number): HTMLCanvasElement;
  loadImage(eventId: string): Promise<LoadedImage | null>;
}

const IMAGE_TIMEOUT_MS = 4000;

export const browserDeps: ShareDeps = {
  createCanvas(w, h) {
    const c = document.createElement('canvas');
    c.width = w;
    c.height = h;
    return c;
  },
  loadImage(eventId) {
    return new Promise((resolve) => {
      const img = new Image();
      const timer = setTimeout(() => resolve(null), IMAGE_TIMEOUT_MS);
      img.decoding = 'async';
      img.onload = () => { clearTimeout(timer); resolve(img); };
      img.onerror = () => { clearTimeout(timer); resolve(null); };
      img.src = eventImageUrl(eventId);
    });
  },
};

async function fontsReady(): Promise<void> {
  try {
    const fonts = (document as Document & { fonts?: FontFaceSet }).fonts;
    if (fonts) await Promise.all([fonts.load(`800 100px ${FONT}`), fonts.load(`600 40px ${FONT}`)]);
  } catch {
    /* yazı tipi yüklenemezse sistem yazısıyla çizilir */
  }
}

export async function loadShareImages(ops: ShareOp[], deps: ShareDeps): Promise<Map<string, LoadedImage>> {
  const ids = [...new Set(ops.flatMap((o) => (o.t === 'image' && o.eventId ? [o.eventId] : [])))];
  const out = new Map<string, LoadedImage>();
  await Promise.all(ids.map(async (id) => {
    const img = await deps.loadImage(id).catch(() => null);
    if (img) out.set(id, img);
  }));
  return out;
}

function toBlob(canvas: HTMLCanvasElement): Promise<Blob> {
  return new Promise((resolve, reject) => {
    try {
      canvas.toBlob((b) => (b ? resolve(b) : reject(new Error('PNG üretilemedi'))), 'image/png');
    } catch (e) {
      reject(e);
    }
  });
}

const isTainted = (e: unknown) => e instanceof Error && e.name === 'SecurityError';

/** Görünen canvas'a (önizleme) ya da yeni bir canvas'a çizer. */
export function drawShare(canvas: HTMLCanvasElement, ops: ShareOp[], images: ReadonlyMap<string, LoadedImage>): void {
  const ctx = canvas.getContext('2d');
  if (!ctx) throw new Error('Canvas desteklenmiyor');
  paintShare(ctx, ops, images);
}

export interface ShareImage { blob: Blob; width: number; height: number; withImages: boolean }

/**
 * PNG üretir. Kapaklı çizim "tainted" canvas yüzünden okunamazsa (SecurityError) aynı yerleşim görselsiz
 * yedekle yeniden çizilir; `withImages: false` döner.
 */
export async function renderShareImage(s: ShareSummary, format: ShareFormat, deps: ShareDeps = browserDeps): Promise<ShareImage> {
  const { w, h } = SHARE_SIZE[format];
  const ops = layoutShare(s, format);
  await fontsReady();
  const images = await loadShareImages(ops, deps);
  const attempt = async (imgs: ReadonlyMap<string, LoadedImage>) => {
    const canvas = deps.createCanvas(w, h);
    drawShare(canvas, ops, imgs);
    return toBlob(canvas);
  };
  try {
    return { blob: await attempt(images), width: w, height: h, withImages: images.size > 0 };
  } catch (e) {
    if (!isTainted(e) || images.size === 0) throw e;
    return { blob: await attempt(new Map()), width: w, height: h, withImages: false };
  }
}

export const shareFileName = (year: number, format: ShareFormat) => `kapi-${year}-${format === 'story' ? '1080x1920' : '1080x1080'}.png`;

/** Blob'u indirir (`<a download>`); adres kısa süre sonra bırakılır. */
export function downloadBlob(blob: Blob, name: string): void {
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = name;
  a.rel = 'noopener';
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
}

/** Web Share API dosya paylaşımını destekliyor mu? */
export function canShareFiles(): boolean {
  if (typeof navigator === 'undefined' || typeof navigator.share !== 'function' || typeof navigator.canShare !== 'function') return false;
  try {
    return navigator.canShare({ files: [new File([new Uint8Array(1)], 'x.png', { type: 'image/png' })] });
  } catch {
    return false;
  }
}

/** Paylaşır; kullanıcı vazgeçerse (AbortError) false döner. */
export async function shareBlob(blob: Blob, name: string, title: string): Promise<boolean> {
  const file = new File([blob], name, { type: 'image/png' });
  try {
    await navigator.share({ files: [file], title });
    return true;
  } catch (e) {
    if (e instanceof Error && e.name === 'AbortError') return false;
    throw e;
  }
}
