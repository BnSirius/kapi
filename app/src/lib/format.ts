// Sayı, süre ve tarih biçimleyiciler (geçerli arayüz diline göre: tr-TR / en-US).
import { L, locale } from './i18n';

/** Biçimleyiciler yerel ayara göre bir kez kurulur ve önbellekte tutulur. */
const cache = new Map<string, Intl.NumberFormat | Intl.DateTimeFormat | Intl.RelativeTimeFormat>();
function cached<T extends Intl.NumberFormat | Intl.DateTimeFormat | Intl.RelativeTimeFormat>(name: string, make: (loc: string) => T): T {
  const k = `${locale()}|${name}`;
  let f = cache.get(k) as T | undefined;
  if (!f) cache.set(k, (f = make(locale())));
  return f;
}
const nf = () => cached('n', (l) => new Intl.NumberFormat(l));
const nf1 = () => cached('n1', (l) => new Intl.NumberFormat(l, { maximumFractionDigits: 1 }));
const compact = () => cached('c', (l) => new Intl.NumberFormat(l, { notation: 'compact', maximumFractionDigits: 1 }));
const pct = () => cached('p', (l) => new Intl.NumberFormat(l, { maximumFractionDigits: 0 }));

export const EMPTY = '—';

type Num = number | null | undefined;
const missing = (n: Num): n is null | undefined => n === null || n === undefined || !Number.isFinite(n);

/** 12.345 */
export function formatNumber(n: Num): string {
  return missing(n) ? EMPTY : nf().format(n);
}

/** En çok bir ondalık: 12,4 */
export function formatDecimal(n: Num): string {
  return missing(n) ? EMPTY : nf1().format(n);
}

/** 12,4 B / 3,2 Mn */
export function formatCompact(n: Num): string {
  return missing(n) ? EMPTY : compact().format(n);
}

/** TR "%12", EN "12%". */
const pctText = (v: string) => L(`%${v}`, `${v}%`);

export function formatPercent(n: Num): string {
  return missing(n) ? EMPTY : pctText(pct().format(n));
}

/**
 * Saniyeyi "38 sa 12 dk" biçimine çevirir. Bir dakikadan kısa süre "45 sn", saat altı "12 dk";
 * tam saatlerde dakika yazılmaz ("5 sa"). Bilinmeyen süre (null) "—" olur, 0 "0 dk".
 */
export function formatDuration(seconds: Num, opts: { seconds?: boolean } = {}): string {
  if (missing(seconds)) return EMPTY;
  const total = Math.max(0, Math.round(seconds));
  const [hU, mU, sU] = [L('sa', 'h'), L('dk', 'min'), L('sn', 's')];
  if (total === 0) return `0 ${mU}`;
  if (total < 60) return `${total} ${sU}`;
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h === 0) return opts.seconds && s ? `${m} ${mU} ${s} ${sU}` : `${m} ${mU}`;
  return m === 0 ? `${h} ${hU}` : `${h} ${hU} ${m} ${mU}`;
}

/** Yalnız saat: "38,2 sa" (grafik eksenleri için). */
export function formatHours(seconds: Num): string {
  return missing(seconds) ? EMPTY : `${nf1().format(seconds / 3600)} ${L('sa', 'h')}`;
}

export interface Delta {
  /** Yüzde değişim; önceki 0 ise null. */
  pct: number | null;
  dir: 'up' | 'down' | 'flat' | 'new';
}

/** Önceki döneme göre değişim. Önceki 0 ve şimdi > 0 ise `new`. */
export function computeDelta(current: Num, previous: Num): Delta | null {
  if (missing(current) || missing(previous)) return null;
  if (previous === 0) return current === 0 ? { pct: 0, dir: 'flat' } : { pct: null, dir: 'new' };
  const p = ((current - previous) / previous) * 100;
  const rounded = Math.round(p);
  return { pct: p, dir: rounded === 0 ? 'flat' : p > 0 ? 'up' : 'down' };
}

/** "▲ %12", "▼ %3", "= %0", "yeni" */
export function formatDelta(d: Delta | null): string {
  if (!d) return EMPTY;
  if (d.dir === 'new') return L('yeni', 'new');
  const v = pctText(pct().format(Math.abs(d.pct ?? 0)));
  if (d.dir === 'flat') return `= ${v}`;
  return `${d.dir === 'up' ? '▲' : '▼'} ${v}`;
}

const dtDate = () => cached('dd', (l) => new Intl.DateTimeFormat(l, { day: 'numeric', month: 'long', year: 'numeric' }));
const dtShort = () => cached('ds', (l) => new Intl.DateTimeFormat(l, { day: 'numeric', month: 'short' }));
const dtTime = () => cached('dt', (l) => new Intl.DateTimeFormat(l, { hour: '2-digit', minute: '2-digit' }));

export const formatDate = (d: Date | string) => dtDate().format(typeof d === 'string' ? new Date(d) : d);
export const formatDateShort = (d: Date | string) => dtShort().format(typeof d === 'string' ? new Date(d) : d);
export const formatTime = (d: Date | string) => dtTime().format(typeof d === 'string' ? new Date(d) : d);

/** "3 dk önce" benzeri göreli zaman (şimdiye göre; gelecek için "… sonra"). */
export function formatRelative(from: Date | string, now: Date = new Date()): string {
  const t = typeof from === 'string' ? new Date(from) : from;
  const diff = Math.round((t.getTime() - now.getTime()) / 1000);
  const abs = Math.abs(diff);
  const rtf = cached('rt', (l) => new Intl.RelativeTimeFormat(l, { numeric: 'auto' }));
  if (abs < 45) return rtf.format(0, 'second');
  if (abs < 3600) return rtf.format(Math.round(diff / 60), 'minute');
  if (abs < 86_400) return rtf.format(Math.round(diff / 3600), 'hour');
  return rtf.format(Math.round(diff / 86_400), 'day');
}
