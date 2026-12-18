// Wrapped sunumuna ve ondan geri giden bağlantılar. Kabukta ve sayfalarda kullanılır; Wrapped parçasını yüklemez.

/** Sorgu dizesinden dönem parametrelerini çıkarır, diğerlerini (harness senaryosu vb.) korur; `extra` ekler. */
export function keptSearch(search: string, extra: Record<string, string> = {}): string {
  const p = new URLSearchParams(search);
  p.delete('period');
  p.delete('compare');
  for (const [k, v] of Object.entries(extra)) p.set(k, v);
  const s = p.toString();
  return s ? `?${s}` : '';
}

/** `/wrapped/2026` (+ korunan sorgu). */
export const wrappedPath = (year: number, search = '') => `/wrapped/${year}${keptSearch(search)}`;

/** Wrapped'tan çıkış: aynı yılın Yıl özeti sayfası. */
export const exitPath = (year: number, search: string) => `/ozetler${keptSearch(search, { period: String(year) })}`;
