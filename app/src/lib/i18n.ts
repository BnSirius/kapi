import { useSyncExternalStore } from 'react';

/**
 * Arayüz dili. Metinler bileşende `L('Türkçe', 'English')` ile yazılır; dil değişince kök
 * yeniden kurulur (`main.tsx`'te `key={lang}`), böylece modül düzeyindeki tablolar da (getter ya da
 * `byLang` vekili üzerinden) yeni dili okur. Tercih tarayıcıda saklanır; yoksa Türkçe.
 */
export type Lang = 'tr' | 'en';
export const LANGS: readonly Lang[] = ['tr', 'en'];
/** Yönetim paneliyle ortak (aynı origin): birinde seçilen dil ötekinde de geçerli. */
const KEY = 'kapi.lang';
const LEGACY = 'kapi-app.lang';

export function readLang(): Lang {
  try {
    const v = localStorage.getItem(KEY) ?? localStorage.getItem(LEGACY);
    if (v === 'tr' || v === 'en') return v;
  } catch {
    /* depolama kapalı olabilir */
  }
  return 'tr';
}

let current: Lang = readLang();
const listeners = new Set<() => void>();

export const lang = (): Lang => current;
export const isEn = (): boolean => current === 'en';
/** `Intl` biçimleyicilerinin yerel ayarı. */
export const locale = (): string => (current === 'en' ? 'en-US' : 'tr-TR');

/** Geçerli dildeki metni seçer. */
export function L(tr: string, en: string): string {
  return current === 'en' ? en : tr;
}

/** İngilizce tekil/çoğul: `plural(1, 'movie', 'movies')`. Türkçede ad sayıyla çoğullanmaz. */
export function plural(n: number, one: string, many: string): string {
  return Math.abs(n) === 1 ? one : many;
}

/** Sayı + birim: TR "5 film", EN "5 movies". `n` biçimlenmiş metinle birlikte verilebilir. */
export function withUnit(n: number, shown: string, tr: string, enOne: string, enMany: string): string {
  return current === 'en' ? `${shown} ${plural(n, enOne, enMany)}` : `${shown} ${tr}`;
}

/**
 * Her erişimde geçerli dili okuyan sabit tablo: `byLang({ day: ['Gün', 'Day'] }).day`.
 * Modül düzeyinde tanımlanabilir; değer okunduğu anda çözülür.
 */
export function byLang<K extends string>(table: Record<K, readonly [string, string]>): Record<K, string> {
  return new Proxy({} as Record<K, string>, {
    get: (_t, k) => {
      const pair = table[k as K];
      return pair ? pair[current === 'en' ? 1 : 0] : undefined;
    },
    has: (_t, k) => k in table,
    ownKeys: () => Reflect.ownKeys(table),
    getOwnPropertyDescriptor: (_t, k) => (k in table ? { enumerable: true, configurable: true, value: table[k as K][current === 'en' ? 1 : 0] } : undefined),
  });
}

/** `<html lang>` özniteliğini yazar. */
export function applyLang(l: Lang = current): void {
  if (typeof document !== 'undefined') document.documentElement.lang = l;
}

export function setLang(l: Lang): void {
  if (l === current) return;
  current = l;
  try {
    localStorage.setItem(KEY, l);
  } catch {
    /* yok say */
  }
  applyLang(l);
  listeners.forEach((fn) => fn());
}

/** Uygulama açılırken bir kez çağrılır. */
export function initLang(): void {
  current = readLang();
  applyLang(current);
}

const subscribe = (fn: () => void) => {
  listeners.add(fn);
  return () => listeners.delete(fn);
};

export function useLang(): { lang: Lang; set: (l: Lang) => void } {
  const l = useSyncExternalStore(subscribe, () => current, () => 'tr' as Lang);
  return { lang: l, set: setLang };
}
