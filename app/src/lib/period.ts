// Dönem anahtarları (ISTATISTIK-API.md): `2026`, `2026-11`, `2026-W47`, `2026-11-19`.
// Hesaplar saf takvim aritmetiğidir (UTC gece yarısı = o takvim günü); saat dilimi sunucuda uygulanır.

import { byLang, isEn, L, lang } from './i18n';

export type PeriodKind = 'day' | 'week' | 'month' | 'year';

export const PERIOD_KINDS: readonly PeriodKind[] = ['day', 'week', 'month', 'year'];

export interface ParsedPeriod {
  kind: PeriodKind;
  key: string;
  /** Başlangıç günü (dahil), UTC gece yarısı. */
  start: Date;
  /** Bitiş günü (hariç), UTC gece yarısı. */
  end: Date;
}

const DAY_MS = 86_400_000;
const MIN_DATE = Date.UTC(1970, 0, 1);
const MAX_YEAR = 9998;

const pad = (n: number, w = 2) => String(n).padStart(w, '0');
const utc = (y: number, m: number, d: number) => new Date(Date.UTC(y, m - 1, d));
const addDays = (d: Date, n: number) => new Date(d.getTime() + n * DAY_MS);

/** ISO-8601: Pazartesi = 1 … Pazar = 7. */
function isoWeekday(d: Date): number {
  const w = d.getUTCDay();
  return w === 0 ? 7 : w;
}

/** Tarihin ISO hafta yılı ve numarası. */
export function isoWeekOf(d: Date): { year: number; week: number } {
  const thursday = addDays(d, 4 - isoWeekday(d));
  const year = thursday.getUTCFullYear();
  const jan1 = Date.UTC(year, 0, 1);
  return { year, week: Math.floor((thursday.getTime() - jan1) / DAY_MS / 7) + 1 };
}

/** Yılın ISO hafta sayısı (52 ya da 53). */
export function isoWeeksInYear(year: number): number {
  return isoWeekOf(utc(year, 12, 28)).week;
}

/** ISO haftasının Pazartesi'si. */
export function isoWeekStart(year: number, week: number): Date {
  const jan4 = utc(year, 1, 4);
  const week1Monday = addDays(jan4, 1 - isoWeekday(jan4));
  return addDays(week1Monday, (week - 1) * 7);
}

export function formatDayKey(d: Date): string {
  return `${pad(d.getUTCFullYear(), 4)}-${pad(d.getUTCMonth() + 1)}-${pad(d.getUTCDate())}`;
}

/** `YYYY-MM-DD` → UTC gece yarısı; geçersiz takvim günü için null. */
export function parseDayKey(key: string): Date | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(key);
  if (!m) return null;
  const [y, mo, d] = [Number(m[1]), Number(m[2]), Number(m[3])];
  const date = utc(y, mo, d);
  if (date.getUTCFullYear() !== y || date.getUTCMonth() !== mo - 1 || date.getUTCDate() !== d) return null;
  return date;
}

export function parsePeriod(key: string | null | undefined): ParsedPeriod | null {
  if (!key) return null;
  let kind: PeriodKind;
  let start: Date;
  let end: Date;
  let m: RegExpExecArray | null;
  if ((m = /^(\d{4})$/.exec(key))) {
    const y = Number(m[1]);
    kind = 'year';
    start = utc(y, 1, 1);
    end = utc(y + 1, 1, 1);
  } else if ((m = /^(\d{4})-(\d{2})$/.exec(key))) {
    const [y, mo] = [Number(m[1]), Number(m[2])];
    if (mo < 1 || mo > 12) return null;
    kind = 'month';
    start = utc(y, mo, 1);
    end = utc(y, mo + 1, 1);
  } else if ((m = /^(\d{4})-W(\d{2})$/.exec(key))) {
    const [y, w] = [Number(m[1]), Number(m[2])];
    if (w < 1 || w > isoWeeksInYear(y)) return null;
    kind = 'week';
    start = isoWeekStart(y, w);
    end = addDays(start, 7);
  } else if ((start = parseDayKey(key) as Date)) {
    kind = 'day';
    end = addDays(start, 1);
  } else {
    return null;
  }
  if (start.getTime() < MIN_DATE || start.getUTCFullYear() > MAX_YEAR) return null;
  return { kind, key, start, end };
}

/** Verilen takvim gününü içeren dönemin anahtarı. */
export function periodKeyFor(kind: PeriodKind, d: Date): string {
  switch (kind) {
    case 'year':
      return pad(d.getUTCFullYear(), 4);
    case 'month':
      return `${pad(d.getUTCFullYear(), 4)}-${pad(d.getUTCMonth() + 1)}`;
    case 'week': {
      const { year, week } = isoWeekOf(d);
      return `${pad(year, 4)}-W${pad(week)}`;
    }
    case 'day':
      return formatDayKey(d);
  }
}

/** Tarayıcının yerel takvim günü (UTC gece yarısı olarak). */
export function localToday(now: Date = new Date()): Date {
  return utc(now.getFullYear(), now.getMonth() + 1, now.getDate());
}

export function currentPeriodKey(kind: PeriodKind, now: Date = new Date()): string {
  return periodKeyFor(kind, localToday(now));
}

/** Önceki (-1) ya da sonraki (+1) dönem; sınırın dışında null. */
export function shiftPeriod(key: string, n: number): string | null {
  const p = parsePeriod(key);
  if (!p) return null;
  let anchor: Date;
  switch (p.kind) {
    case 'year':
      anchor = utc(p.start.getUTCFullYear() + n, 1, 1);
      break;
    case 'month':
      anchor = utc(p.start.getUTCFullYear(), p.start.getUTCMonth() + 1 + n, 1);
      break;
    case 'week':
      anchor = addDays(p.start, 7 * n);
      break;
    case 'day':
      anchor = addDays(p.start, n);
      break;
  }
  const next = periodKeyFor(p.kind, anchor);
  return parsePeriod(next) ? next : null;
}

/** Sonraki dönem bugünden sonra mı başlıyor? */
export function isFuturePeriod(key: string, now: Date = new Date()): boolean {
  const p = parsePeriod(key);
  return !!p && p.start.getTime() > localToday(now).getTime();
}

/** Dönem bugünü içeriyor mu? */
export function isCurrentPeriod(key: string, now: Date = new Date()): boolean {
  const p = parsePeriod(key);
  if (!p) return false;
  const t = localToday(now).getTime();
  return p.start.getTime() <= t && t < p.end.getTime();
}

/** Dönem türünü değiştirir; bugünü içeriyorsa bugüne, yoksa başlangıç gününe tutunur. */
export function convertPeriod(key: string, kind: PeriodKind, now: Date = new Date()): string {
  const p = parsePeriod(key);
  if (!p) return currentPeriodKey(kind, now);
  if (p.kind === kind) return key;
  const anchor = isCurrentPeriod(key, now) ? localToday(now) : p.kind === 'week' ? addDays(p.start, 3) : p.start;
  return periodKeyFor(kind, anchor);
}

/** Dönemdeki gün sayısı. */
export function periodDays(key: string): number {
  const p = parsePeriod(key);
  return p ? Math.round((p.end.getTime() - p.start.getTime()) / DAY_MS) : 0;
}

const MONTHS = {
  tr: ['Ocak', 'Şubat', 'Mart', 'Nisan', 'Mayıs', 'Haziran', 'Temmuz', 'Ağustos', 'Eylül', 'Ekim', 'Kasım', 'Aralık'],
  en: ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December'],
};
const MONTHS_SHORT = {
  tr: ['Oca', 'Şub', 'Mar', 'Nis', 'May', 'Haz', 'Tem', 'Ağu', 'Eyl', 'Eki', 'Kas', 'Ara'],
  en: ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'],
};
/** Pazar = 0 (getUTCDay sırası). */
const WEEKDAYS = {
  tr: ['Pazar', 'Pazartesi', 'Salı', 'Çarşamba', 'Perşembe', 'Cuma', 'Cumartesi'],
  en: ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday'],
};
const WD_SHORT_MON_FIRST = {
  tr: ['Pzt', 'Sal', 'Çar', 'Per', 'Cum', 'Cmt', 'Paz'],
  en: ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'],
};

/** Pazartesiden başlayan kısa gün adları ("Pzt" / "Mon"); her çağrıda geçerli dilde. */
export const weekdaysShortMonFirst = (): readonly string[] => WD_SHORT_MON_FIRST[lang()];
/** Pazartesiden başlayan tam gün adları. */
export const weekdaysMonFirst = (): readonly string[] => [...WEEKDAYS[lang()].slice(1), WEEKDAYS[lang()][0]!];

export const monthName = (monthIndex0: number) => MONTHS[lang()][monthIndex0] ?? '';
export const monthShort = (monthIndex0: number) => MONTHS_SHORT[lang()][monthIndex0] ?? '';
const weekdayName = (d: Date) => WEEKDAYS[lang()][d.getUTCDay()] ?? '';

/** Yılsız gün: TR "19 Kasım", EN "November 19"; `withWeekday` ile TR "19 Kasım Perşembe", EN "Thursday, November 19". */
export function dayMonthLabel(d: Date, withWeekday = false): string {
  if (isEn()) {
    const base = `${monthName(d.getUTCMonth())} ${d.getUTCDate()}`;
    return withWeekday ? `${weekdayName(d)}, ${base}` : base;
  }
  const base = `${d.getUTCDate()} ${monthName(d.getUTCMonth())}`;
  return withWeekday ? `${base} ${weekdayName(d)}` : base;
}

/** TR "19 Kasım 2026 Perşembe", EN "Thursday, November 19, 2026". */
export function dayLabel(d: Date, withWeekday = false): string {
  if (isEn()) {
    const base = `${monthName(d.getUTCMonth())} ${d.getUTCDate()}, ${d.getUTCFullYear()}`;
    return withWeekday ? `${weekdayName(d)}, ${base}` : base;
  }
  const base = `${d.getUTCDate()} ${monthName(d.getUTCMonth())} ${d.getUTCFullYear()}`;
  return withWeekday ? `${base} ${weekdayName(d)}` : base;
}

const shortDay = (d: Date) => (isEn() ? `${monthShort(d.getUTCMonth())} ${d.getUTCDate()}` : `${d.getUTCDate()} ${monthShort(d.getUTCMonth())}`);

/** "47. hafta" / "Week 47". */
export const weekName = (week: number) => L(`${week}. hafta`, `Week ${week}`);

/** İnsan okunur dönem etiketi. */
export function periodLabel(key: string): string {
  const p = parsePeriod(key);
  if (!p) return key;
  switch (p.kind) {
    case 'year':
      return String(p.start.getUTCFullYear());
    case 'month':
      return `${monthName(p.start.getUTCMonth())} ${p.start.getUTCFullYear()}`;
    case 'day':
      return dayLabel(p.start, true);
    case 'week': {
      const last = addDays(p.end, -1);
      const week = Number(key.slice(-2));
      const range = isEn() ? `${shortDay(p.start)} – ${shortDay(last)}, ${last.getUTCFullYear()}` : `${shortDay(p.start)} – ${shortDay(last)} ${last.getUTCFullYear()}`;
      return `${weekName(week)} · ${range}`;
    }
  }
}

/** Dar ekran için kısa etiket: "Kas 2026", "47. hf", "21 Kas", "2026" (EN "Nov 2026", "W47", "Nov 21"). */
export function periodShortLabel(key: string): string {
  const p = parsePeriod(key);
  if (!p) return key;
  switch (p.kind) {
    case 'year':
      return String(p.start.getUTCFullYear());
    case 'month':
      return `${monthShort(p.start.getUTCMonth())} ${p.start.getUTCFullYear()}`;
    case 'day':
      return shortDay(p.start);
    case 'week':
      return L(`${Number(key.slice(-2))}. hf`, `W${Number(key.slice(-2))}`);
  }
}

export const KIND_LABEL: Record<PeriodKind, string> = byLang({ day: ['Gün', 'Day'], week: ['Hafta', 'Week'], month: ['Ay', 'Month'], year: ['Yıl', 'Year'] });

/** "önceki hafta" gibi karşılaştırma etiketi. */
export const COMPARE_LABEL: Record<PeriodKind, string> = byLang({
  day: ['önceki güne göre', 'vs previous day'],
  week: ['önceki haftaya göre', 'vs previous week'],
  month: ['önceki aya göre', 'vs previous month'],
  year: ['önceki yıla göre', 'vs previous year'],
});

/** Süren dönem önceki dönemin yalnız aynı uzunluktaki başıyla karşılaştırılırken (`comparison.partial`) etiket. */
const COMPARE_LABEL_PARTIAL: Record<PeriodKind, string> = byLang({
  day: ['dünün aynı saatlerine göre', 'vs the same hours yesterday'],
  week: ['geçen haftanın aynı günlerine göre', 'vs the same days last week'],
  month: ['geçen ayın aynı günlerine göre', 'vs the same days last month'],
  year: ['geçen yılın aynı günlerine göre', 'vs the same days last year'],
});

/** Karşılaştırma etiketi: `partial` doğruysa "aynı günlerine/saatlerine", değilse `COMPARE_LABEL`. */
export const compareLabelFor = (kind: PeriodKind, partial?: boolean | null): string => (partial ? COMPARE_LABEL_PARTIAL[kind] : COMPARE_LABEL[kind]);

/** Aralıktaki günleri `YYYY-MM-DD` olarak sıralar (start dahil, end hariç). */
export function eachDay(start: Date, end: Date): string[] {
  const out: string[] = [];
  for (let t = start.getTime(); t < end.getTime(); t += DAY_MS) out.push(formatDayKey(new Date(t)));
  return out;
}

export { addDays, isoWeekday };
