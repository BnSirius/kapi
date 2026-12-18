// Kurtarma anahtarı onayı (S4 b): kullanıcı anahtarın son birkaç karakterini yazar. Yalnız saf işlevler; anahtar hiçbir
// yere yazılmaz, günlüğe düşmez.

/** Yazdırılan son karakter sayısı (S4: 4–6). */
export const CONFIRM_CHARS = 6;

/** Baş/son boşluk atılır, Unicode tireler "-" sayılır, büyük harfe çevrilir (iç boşluk ve tire korunur: ekranda göründüğü gibi). */
const dashed = (s: string): string => s.trim().replace(/[\u2010-\u2015\u2212]/g, '-').toUpperCase();

/** Girilen metin, anahtarın ekranda görünen son `CONFIRM_CHARS` karakteriyle (tire dahil, büyük/küçük harf önemsiz) aynı mı? */
export function confirmsKey(key: string, typed: string, count: number = CONFIRM_CHARS): boolean {
  const k = dashed(key);
  return k.length >= count && dashed(typed).length === count && k.slice(-count) === dashed(typed);
}

/** İndirilen metin dosyasının adı. */
export const RECOVERY_FILE_NAME = 'kapi-kurtarma-anahtari.txt';

/** İndirilen dosyanın içeriği: kısa açıklama + anahtar. */
export const recoveryFileText = (key: string): string =>
  `kapi kurtarma anahtarı\n\nParolanı unutursan verine dönmenin tek yolu bu anahtardır. Güvenli bir yerde sakla; kimseyle paylaşma.\n\n${key}\n`;
