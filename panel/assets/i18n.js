// Panel arayüz dili. Metinler `L('Türkçe', 'English')` ile yazılır; dil modül yüklenirken bir kez okunur.
// Tercih uygulamayla (app/) ortaktır: aynı origin'deki `kapi.lang` anahtarı. Dil değişince sayfa yeniden yüklenir,
// böylece modül düzeyindeki tablolar da yeni dilde kurulur. Depolama yoksa (ör. testler) Türkçe.
const KEY = 'kapi.lang';
const LEGACY = 'kapi-app.lang';

function read() {
  try {
    const value = globalThis.localStorage?.getItem(KEY) ?? globalThis.localStorage?.getItem(LEGACY);
    if (value === 'tr' || value === 'en') return value;
  } catch { /* depolama kapalı olabilir */ }
  return 'tr';
}

export const lang = read();
export const L = (tr, en) => (lang === 'en' ? en : tr);
/** `Intl` / `toLocale…` için yerel ayar. */
export const locale = () => (lang === 'en' ? 'en-US' : 'tr-TR');

export function setLang(value) {
  if ((value !== 'tr' && value !== 'en') || value === lang) return false;
  try {
    globalThis.localStorage.setItem(KEY, value);
    return true;
  } catch {
    return false;
  }
}

if (globalThis.document?.documentElement) globalThis.document.documentElement.lang = lang;
