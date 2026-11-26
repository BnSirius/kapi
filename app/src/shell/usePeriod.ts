import { useCallback, useEffect, useMemo } from 'react';
import { useLocation, useSearchParams } from 'react-router';
import { findNav } from './nav';
import {
  COMPARE_LABEL, convertPeriod, currentPeriodKey, PERIOD_KINDS, isCurrentPeriod, isFuturePeriod, parsePeriod, periodLabel, shiftPeriod,
  type ParsedPeriod, type PeriodKind,
} from '../lib/period';

export interface PeriodState {
  /** Geçerli dönem anahtarı (`2026-11`). URL'de yok ya da bozuksa içinde bulunulan ay. */
  key: string;
  kind: PeriodKind;
  parsed: ParsedPeriod;
  label: string;
  /** Karşılaştırma açık mı (varsayılan açık; `?compare=0` kapatır). */
  compare: boolean;
  compareLabel: string;
  isCurrent: boolean;
  /** Bir sonraki dönem gelecekte mi (ileri düğmesi kapanır)? */
  canNext: boolean;
  canPrev: boolean;
  /** Bu sayfada seçilebilen dönem türleri (nav.ts `kinds`). */
  kinds: readonly PeriodKind[];
  /** `useStatsSummary` vb. kancalara doğrudan geçirilir. */
  params: { period: string; compare: boolean };
  setKind: (kind: PeriodKind) => void;
  setKey: (key: string) => void;
  shift: (n: -1 | 1) => void;
  today: () => void;
  setCompare: (on: boolean) => void;
}

/** Dönem seçimi URL'de yaşar: `?period=2026-11&compare=0`. Diğer sorgu parametreleri korunur. */
export function usePeriod(): PeriodState {
  const [params, setParams] = useSearchParams();
  const { pathname } = useLocation();
  const kinds = findNav(pathname)?.kinds ?? PERIOD_KINDS;
  // Sayfanın türü yoksa ayı, o da yoksa en geniş türü tercih et (Yıl özeti → yıl).
  const home: PeriodKind = kinds.includes('month') ? 'month' : kinds[kinds.length - 1]!;
  const raw = params.get('period');
  const fromUrl = parsePeriod(raw);
  // URL'deki dönem bu sayfanın türlerinden değilse çevrilir (2026 → genel bakışta Kasım 2026; 2026-11 → yıl özetinde 2026).
  const parsed = fromUrl && kinds.includes(fromUrl.kind) ? fromUrl : parsePeriod(fromUrl ? convertPeriod(fromUrl.key, home) : currentPeriodKey(home))!;
  const compareParam = params.get('compare');
  const compare = compareParam !== '0' && compareParam !== 'false';

  const write = useCallback(
    (mut: (p: URLSearchParams) => void) =>
      setParams((prev) => {
        const next = new URLSearchParams(prev);
        mut(next);
        return next;
      }, { replace: true }),
    [setParams],
  );

  const key = parsed.key;
  // Çevrilen dönemi URL'ye de yaz: menüden başka sayfaya geçince aynı dönem görünsün.
  const converted = !!fromUrl && fromUrl.key !== key;
  useEffect(() => {
    if (converted) write((p) => p.set('period', key));
  }, [converted, key, write]);
  return useMemo<PeriodState>(() => {
    const next = shiftPeriod(key, 1);
    return {
      key,
      kind: parsed.kind,
      parsed,
      label: periodLabel(key),
      compare,
      compareLabel: COMPARE_LABEL[parsed.kind],
      isCurrent: isCurrentPeriod(key),
      canNext: !!next && !isFuturePeriod(next),
      canPrev: shiftPeriod(key, -1) !== null,
      kinds,
      params: { period: key, compare },
      setKind: (kind) => write((p) => p.set('period', convertPeriod(key, kind))),
      setKey: (k) => write((p) => p.set('period', k)),
      shift: (n) => {
        const target = shiftPeriod(key, n);
        if (target) write((p) => p.set('period', target));
      },
      today: () => write((p) => p.set('period', currentPeriodKey(parsed.kind))),
      setCompare: (on) => write((p) => (on ? p.delete('compare') : p.set('compare', '0'))),
    };
  }, [key, parsed, compare, write, kinds]);
}
