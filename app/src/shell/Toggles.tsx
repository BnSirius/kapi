import { Check, Moon, Sun } from 'lucide-react';
import { useEffect, useId, useRef, useState, type CSSProperties } from 'react';
import { ACCENTS, useAccent } from '../lib/accent';
import { L, LANGS, useLang, type Lang } from '../lib/i18n';
import { useTheme } from '../lib/theme';
import { useMediaQuery } from './useMediaQuery';

/**
 * Kaydırmalı karanlık / aydınlık anahtarı. Kayıtlı seçim yoksa sistem temasını gösterir
 * (tokens.css: sistem açık değilse koyu); ilk dokunuş seçimi kalıcı yapar.
 */
export function ThemeSwitch() {
  const { theme, set } = useTheme();
  const systemLight = useMediaQuery('(prefers-color-scheme: light)');
  const dark = theme === 'dark' || (theme === 'system' && !systemLight);
  const label = L('Karanlık mod', 'Dark mode');
  return (
    <label className="k-themeswitch" title={dark ? L('Aydınlık moda geç', 'Switch to light mode') : L('Karanlık moda geç', 'Switch to dark mode')}>
      <input type="checkbox" role="switch" checked={dark} aria-label={label} onChange={(e) => set(e.target.checked ? 'dark' : 'light')} />
      <span className="k-themeswitch__track" aria-hidden="true">
        <Sun className="k-themeswitch__icon k-themeswitch__icon--sun" size={13} />
        <Moon className="k-themeswitch__icon k-themeswitch__icon--moon" size={13} />
        <span className="k-themeswitch__thumb">{dark ? <Moon size={13} /> : <Sun size={13} />}</span>
      </span>
    </label>
  );
}

const LANG_NAME: Record<Lang, string> = { tr: 'Türkçe', en: 'English' };

/** TR / EN seçici (kapsül). Seçim tarayıcıda saklanır; arayüz yeni dilde yeniden kurulur. */
export function LangSwitch() {
  const { lang, set } = useLang();
  return (
    <div className="k-seg k-langswitch" role="group" aria-label={L('Dil', 'Language')}>
      {LANGS.map((l) => (
        <button key={l} type="button" className="k-seg__btn" lang={l} aria-pressed={l === lang} title={LANG_NAME[l]} aria-label={LANG_NAME[l]} onClick={() => set(l)}>
          {l.toUpperCase()}
        </button>
      ))}
    </div>
  );
}

/**
 * Aksan rengi seçici: geçerli rengi gösteren yuvarlak düğme ve açılan palet. Seçim anında uygulanır,
 * panelle ortak saklanır. Kare örnekler her temada o temanın tonunu gösterir.
 */
export function AccentPicker() {
  const { accent, set } = useAccent();
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  const id = useId();
  const current = ACCENTS.find((a) => a.id === accent) ?? ACCENTS[0];
  useEffect(() => {
    if (!open) return;
    const onDown = (e: Event) => {
      if (ref.current && !ref.current.contains(e.target as Node)) setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setOpen(false);
    };
    document.addEventListener('pointerdown', onDown);
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('pointerdown', onDown);
      document.removeEventListener('keydown', onKey);
    };
  }, [open]);
  const label = L('Aksan rengi', 'Accent colour');
  return (
    <div className="k-accent" ref={ref}>
      <button
        type="button"
        className="k-accent__btn"
        aria-label={`${label}: ${current.name()}`}
        title={label}
        aria-haspopup="true"
        aria-expanded={open}
        aria-controls={open ? id : undefined}
        onClick={() => setOpen(!open)}
      >
        <span className="k-accent__dot" aria-hidden="true" />
      </button>
      {open && (
        <div className="k-popover k-accent__menu" id={id}>
          <p className="k-accent__title">{label}</p>
          <div className="k-accent__grid" role="radiogroup" aria-label={label}>
            {ACCENTS.map((a) => (
              <button
                key={a.id}
                type="button"
                role="radio"
                aria-checked={a.id === accent}
                aria-label={a.name()}
                title={a.name()}
                className="k-accent__sw"
                style={{ '--sw-d': a.dark, '--sw-l': a.light, '--sw-di': a.darkInk, '--sw-li': a.lightInk } as CSSProperties}
                onClick={() => set(a.id)}
              >
                {a.id === accent && <Check size={14} strokeWidth={3} aria-hidden="true" />}
              </button>
            ))}
          </div>
          <p className="k-accent__name" aria-live="polite">{current.name()}</p>
        </div>
      )}
    </div>
  );
}
