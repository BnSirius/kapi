import { useSyncExternalStore } from 'react';
import { L } from './i18n';

/**
 * Aksan rengi paleti. Turkuaz kapi'nin rengi ve varsayılandır; diğerleri kaynak, hata, artış ve
 * uyarı renklerine algısal (OKLab) olarak en uzak, iki temada da en az 4,6:1 kontrastlı tonlardır.
 * Sıra öneri sırasıdır (en az çakışan önce). Panel aynı tabloyu `panel/assets/theme.js` içinde taşır;
 * `panel/tests/accent.mjs` ikisinin eşit kaldığını denetler.
 */
export interface Accent {
  id: string;
  name: () => string;
  /** Koyu tema: aksan ve üstündeki yazı. */
  dark: string;
  darkInk: string;
  /** Açık tema: aksan ve üstündeki yazı. */
  light: string;
  lightInk: string;
}

export const ACCENTS: readonly Accent[] = [
  { id: 'turkuaz', name: () => L('Turkuaz', 'Turquoise'), dark: '#2dd4bf', darkInk: '#04201c', light: '#0e7f73', lightInk: '#ffffff' },
  { id: 'fusya', name: () => L('Fuşya', 'Fuchsia'), dark: '#fe5dfd', darkInk: '#240a23', light: '#a602c5', lightInk: '#ffffff' },
  { id: 'gumus', name: () => L('Gümüş', 'Silver'), dark: '#adb8ca', darkInk: '#12161d', light: '#6a6c6f', lightInk: '#ffffff' },
  { id: 'kum', name: () => L('Kum', 'Sand'), dark: '#c6ad9a', darkInk: '#1d140d', light: '#745516', lightInk: '#ffffff' },
  { id: 'pembe', name: () => L('Pembe', 'Pink'), dark: '#fe5ec3', darkInk: '#28081c', light: '#bb0588', lightInk: '#ffffff' },
  { id: 'mavi', name: () => L('Mavi', 'Blue'), dark: '#87b1fd', darkInk: '#061431', light: '#0559f3', lightInk: '#ffffff' },
  { id: 'civit', name: () => L('Çivit', 'Indigo'), dark: '#9badff', darkInk: '#0e1231', light: '#372fe8', lightInk: '#ffffff' },
  { id: 'limon', name: () => L('Limon', 'Lime'), dark: '#aec50a', darkInk: '#07080b', light: '#6b7d01', lightInk: '#ffffff' },
  { id: 'kirmizi', name: () => L('Kırmızı', 'Red'), dark: '#fd7e67', darkInk: '#2c0804', light: '#ea0607', lightInk: '#ffffff' },
];

export const DEFAULT_ACCENT = 'turkuaz';
/** Panelle ortak anahtar (aynı origin). */
const KEY = 'kapi.accent';
const VARS = ['--accent-dark', '--accent-dark-ink', '--accent-light', '--accent-light-ink'] as const;

const find = (id: string | null | undefined) => ACCENTS.find((a) => a.id === id);

export function readAccent(): string {
  try {
    const v = localStorage.getItem(KEY);
    if (find(v)) return v as string;
  } catch {
    /* depolama kapalı olabilir */
  }
  return DEFAULT_ACCENT;
}

/** Seçili aksanı kök öğeye CSS değişkeni olarak yazar; varsayılanda değişkenler kalkar (tokens.css değerleri geçerli). */
export function applyAccent(id: string): void {
  const root = document.documentElement;
  const a = find(id);
  if (!a || a.id === DEFAULT_ACCENT) {
    VARS.forEach((v) => root.style.removeProperty(v));
    return;
  }
  root.style.setProperty('--accent-dark', a.dark);
  root.style.setProperty('--accent-dark-ink', a.darkInk);
  root.style.setProperty('--accent-light', a.light);
  root.style.setProperty('--accent-light-ink', a.lightInk);
}

let current = readAccent();
const listeners = new Set<() => void>();

export function setAccent(id: string): void {
  if (!find(id)) return;
  current = id;
  try {
    if (id === DEFAULT_ACCENT) localStorage.removeItem(KEY);
    else localStorage.setItem(KEY, id);
  } catch {
    /* yok say */
  }
  applyAccent(id);
  listeners.forEach((l) => l());
}

/** Uygulama açılırken bir kez çağrılır. */
export function initAccent(): void {
  current = readAccent();
  applyAccent(current);
}

const subscribe = (l: () => void) => {
  listeners.add(l);
  return () => listeners.delete(l);
};

export function useAccent(): { accent: string; set: (id: string) => void } {
  const accent = useSyncExternalStore(subscribe, () => current, () => DEFAULT_ACCENT);
  return { accent, set: setAccent };
}
