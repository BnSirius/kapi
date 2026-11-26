import { useSyncExternalStore } from 'react';

export type ThemeChoice = 'system' | 'light' | 'dark';
const KEY = 'kapi-app.theme';

export function readTheme(): ThemeChoice {
  try {
    const v = localStorage.getItem(KEY);
    if (v === 'light' || v === 'dark') return v;
  } catch {
    /* depolama kapalı olabilir */
  }
  return 'system';
}

/** `data-theme` özniteliğini yazar; 'system' özniteliği kaldırır (CSS sistem tercihini izler). */
export function applyTheme(choice: ThemeChoice): void {
  const root = document.documentElement;
  if (choice === 'system') root.removeAttribute('data-theme');
  else root.setAttribute('data-theme', choice);
}

let current: ThemeChoice = readTheme();
const listeners = new Set<() => void>();

export function setTheme(choice: ThemeChoice): void {
  current = choice;
  try {
    if (choice === 'system') localStorage.removeItem(KEY);
    else localStorage.setItem(KEY, choice);
  } catch {
    /* yok say */
  }
  applyTheme(choice);
  listeners.forEach((l) => l());
}

export function cycleTheme(): void {
  setTheme(current === 'system' ? 'light' : current === 'light' ? 'dark' : 'system');
}

/** Uygulama açılırken bir kez çağrılır. */
export function initTheme(): void {
  current = readTheme();
  applyTheme(current);
}

const subscribe = (l: () => void) => {
  listeners.add(l);
  return () => listeners.delete(l);
};

export function useTheme(): { theme: ThemeChoice; cycle: () => void; set: (t: ThemeChoice) => void } {
  const theme = useSyncExternalStore(subscribe, () => current, () => 'system' as ThemeChoice);
  return { theme, cycle: cycleTheme, set: setTheme };
}
