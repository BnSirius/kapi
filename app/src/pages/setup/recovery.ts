// Kurtarma anahtarı onayı (S4 b): kullanıcı anahtarın son birkaç karakterini yazar. Yalnız saf işlevler; anahtar hiçbir
// yere yazılmaz, günlüğe düşmez.

/** Yazdırılan son karakter sayısı (S4: 4–6). */
export const CONFIRM_CHARS = 6;

/** Harf ve rakam dışını atar, büyük harfe çevirir (ayraç, boşluk, küçük harf farkı hata sayılmaz). */
export const normalizeKey = (s: string): string => s.replace(/[^A-Za-z0-9]/g, '').toUpperCase();

/** Girilen metin anahtarın son `CONFIRM_CHARS` karakteriyle eşleşiyor mu? */
export function confirmsKey(key: string, typed: string, count: number = CONFIRM_CHARS): boolean {
  const k = normalizeKey(key);
  const t = normalizeKey(typed);
  return k.length >= count && t.length === count && k.endsWith(t);
}

/** İndirilen metin dosyasının adı. */
export const RECOVERY_FILE_NAME = 'kapi-kurtarma-anahtari.txt';

/** İndirilen dosyanın içeriği: kısa açıklama + anahtar. */
export const recoveryFileText = (key: string): string =>
  `kapi kurtarma anahtarı\n\nParolanı unutursan verine dönmenin tek yolu bu anahtardır. Güvenli bir yerde sakla; kimseyle paylaşma.\n\n${key}\n`;
