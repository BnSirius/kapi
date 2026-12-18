import { useEffect, useRef, useState } from 'react';

export interface CountUpProps {
  /** Hedef değer; null/NaN ise animasyon yok, `format(value)` olduğu gibi gösterilir. */
  value: number | null | undefined;
  /** Her karede ara değeri biçimler ("38 sa 12 dk", "1.204"). */
  format: (n: number | null | undefined) => string;
  /** Süre (ms). */
  duration?: number;
}

const easeOut = (t: number) => 1 - Math.pow(1 - t, 3);

function reducedMotion(): boolean {
  return typeof matchMedia === 'function' && matchMedia('(prefers-reduced-motion: reduce)').matches;
}

/**
 * Sayıyı ilk görünüşte 0'dan, sonraki değişimlerde önceki değerden hedefe doğru sayar.
 * Ekran okuyucu ve testler yalnız son değeri görür (görünen ara değerler aria-hidden).
 */
export function CountUp({ value, format, duration = 900 }: CountUpProps) {
  const target = typeof value === 'number' && Number.isFinite(value) ? value : null;
  const from = useRef(0);
  const [shown, setShown] = useState<number | null>(() => (target === null || reducedMotion() ? target : 0));

  useEffect(() => {
    // Arka plandaki sekmede kare gelmez; sayı 0'da beklemesin, doğrudan hedefi göster.
    const hidden = typeof document !== 'undefined' && document.visibilityState === 'hidden';
    if (target === null || hidden || reducedMotion() || typeof requestAnimationFrame !== 'function') {
      setShown(target);
      if (target !== null) from.current = target;
      return;
    }
    const start = from.current;
    if (start === target) {
      setShown(target);
      return;
    }
    let raf = 0;
    let t0: number | null = null;
    const tick = (now: number) => {
      if (t0 === null) t0 = now;
      const k = Math.min(1, (now - t0) / duration);
      const next = start + (target - start) * easeOut(k);
      setShown(k >= 1 ? target : next);
      if (k < 1) raf = requestAnimationFrame(tick);
      else from.current = target;
    };
    raf = requestAnimationFrame(tick);
    // Kare gelmezse (küçültülmüş pencere, kısılmış sekme) sayı yarıda kalmasın.
    const settle = setTimeout(() => {
      cancelAnimationFrame(raf);
      from.current = target;
      setShown(target);
    }, duration + 250);
    return () => {
      clearTimeout(settle);
      cancelAnimationFrame(raf);
      from.current = target;
    };
  }, [target, duration]);

  const final = format(target);
  if (target === null) return <>{final}</>;
  // Bitince tek metin: ekran okuyucu ve getByText aynı değeri bir kez görür.
  if (shown === target) return <span className="k-countup">{final}</span>;
  const frame = shown === null ? final : format(Number.isInteger(target) ? Math.round(shown) : shown);
  // Ara metin hedeften farklı genişlikte ("9 dk" → "56 sa 20 dk"); hedef metin görünmez olarak yer tutar,
  // ara değer onun üstüne biner. Böylece animasyon boyunca çevredeki cümle/kart yeniden dizilmez.
  return (
    <span className="k-countup k-countup--run">
      <span className="k-vh">{final}</span>
      <span aria-hidden="true" className="k-countup__ghost" data-text={final} />
      <span aria-hidden="true" className="k-countup__frame">{frame}</span>
    </span>
  );
}
