// VDS sayfasının hata ve durum metinleri. Sunucunun `detail` metni gösterilmez; ham JSON hiç gösterilmez.
// `PUSH_*` / `COPY_*` / `WAIT_*` durum kodları HTTP hata kodu değil, `GET /v1/vds` alanlarıdır (spec/openapi/error-codes.json'da yoktur);
// bu yüzden `api/errorText.ts` yerine burada durur.
import { codeText } from '../../api/errorText';
import { describeError, isApiError, isPasswordRequired } from '../../api/errors';
import type { SyncRelay } from '../../api/setup';
import { formatDecimal, formatNumber } from '../../lib/format';
import { L } from '../../lib/i18n';

const STATUS_TEXTS: Record<string, () => string> = {
  PUSH_URL: () => L('VDS adresi kabul edilmedi.', 'Your server address was not accepted.'),
  PUSH_NETWORK: () => L('VDS’ye ulaşılamıyor. İnternetini ve VDS adresini kontrol et.', 'Cannot reach your server. Check your internet and your server address.'),
  PUSH_TIMEOUT: () => L('VDS zamanında yanıt vermedi; kapi yeniden dener.', 'Your server did not answer in time; kapi will retry.'),
  PUSH_5XX: () => L('VDS şu an hata veriyor; kapi yeniden dener.', 'Your server is returning an error right now; kapi will retry.'),
  PUSH_429: () => L('VDS çok sık istek aldığını söylüyor; kapi biraz bekleyip yeniden dener.', 'Your server says it got too many requests; kapi will wait and retry.'),
  PUSH_401: () => L('VDS bu bilgisayarı tanımadı ya da erişimi iptal edilmiş. İki bilgisayarın saatini de kontrol et; gerekirse yeniden bağlan.', 'Your server did not recognise this computer, or its access was revoked. Check both clocks; reconnect if needed.'),
  PUSH_403: () => L('VDS bu bilgisayarın erişimini iptal etmiş. Yeniden bağlanman gerekir.', 'Your server revoked this computer’s access. You need to connect again.'),
  PUSH_AUTH: () => L('VDS bu bilgisayarın kimliğini doğrulayamadı. Saatleri kontrol et; gerekirse yeniden bağlan.', 'Your server could not verify this computer. Check the clocks; reconnect if needed.'),
  PUSH_404: () => L('VDS’de eşleşme bulunamadı. Adres doğru mu? Yeniden bağlanman gerekebilir.', 'No pairing was found on your server. Is the address right? You may need to connect again.'),
  PUSH_409: () => L('VDS ile kayıtlar uyuşmuyor; kapi düzeltmeye çalışır.', 'The records do not match your server; kapi will try to sort it out.'),
  PUSH_426: () => L('VDS’in sürümü bu bilgisayarla uyumlu değil. VDS’i güncelle.', 'Your server version is not compatible with this computer. Update your server.'),
  PUSH_413: () => L('Bir paket VDS için çok büyük çıktı.', 'A package was too large for your server.'),
  PUSH_400: () => L('VDS gönderilen veriyi kabul etmedi.', 'Your server did not accept the data that was sent.'),
  PUSH_HTTP: () => L('VDS beklenmeyen bir yanıt verdi.', 'Your server gave an unexpected answer.'),
  PUSH_REPLY: () => L('VDS’in yanıtı anlaşılamadı.', 'Your server’s answer could not be understood.'),
  PUSH_BAD_REPLY: () => L('VDS’in yanıtı anlaşılamadı.', 'Your server’s answer could not be understood.'),
  PUSH_BAD_ACK: () => L('VDS’in onayı beklenenle tutmadı; kapi yeniden dener.', 'Your server’s confirmation did not match; kapi will retry.'),
  PUSH_GAP: () => L('Gönderilen paketlerde bir boşluk var; kapi toparlamaya çalışır.', 'There is a gap in the sent packages; kapi will try to recover.'),
  PUSH_SERVER_UNKNOWN: () => L('VDS’in hangi cihaz olduğu belli değil. Bağlantıyı yeniden kur.', 'It is not clear which device your server is. Set the connection up again.'),
  PUSH_CONTROL_INVALID: () => L('VDS’ten gelen grup kaydı doğrulanamadı.', 'The group record from your server could not be verified.'),
  PUSH_CONTROL_FORK: () => L('Grup kayıtları birbiriyle çelişiyor; güvenle sürdürülemiyor.', 'The group records conflict; it cannot continue safely.'),
  PUSH_CAPSULE: () => L('VDS’ten gelen anahtar paketi kurulamadı.', 'The key package from your server could not be installed.'),
  WAIT_CONTROL: () => L('VDS’ten grup bilgisi bekleniyor.', 'Waiting for group information from your server.'),
  WAIT_KEY: () => L('VDS’ten anahtar bekleniyor.', 'Waiting for a key from your server.'),
  WAIT_HANDOFF: () => L('Devir bekleniyor.', 'Waiting for a handoff.'),
  COPY_SERVER_UNKNOWN: () => L('VDS’in hangi cihaz olduğu belli değil; kopya indirilemiyor.', 'It is not clear which device your server is; the copy cannot be downloaded.'),
  COPY_AUTH: () => L('VDS bu bilgisayarın kimliğini doğrulayamadı; kopya inemiyor. Saatleri kontrol et.', 'Your server could not verify this computer; the copy cannot download. Check the clocks.'),
  COPY_BAD_REPLY: () => L('VDS’in yanıtı anlaşılamadı; kopya yeniden denenir.', 'Your server’s answer could not be understood; the copy will retry.'),
  COPY_GAP: () => L('İnen veride bir boşluk var; kopya durdu.', 'There is a gap in the downloaded data; the copy stopped.'),
  COPY_BAD_BUNDLE: () => L('VDS’ten gelen bir paket bozuk çıktı; kopya durdu.', 'A package from your server was corrupted; the copy stopped.'),
  COPY_REJECTED: () => L('Bu bilgisayar VDS’ten gelen bir paketi kabul etmedi; kopya durdu.', 'This computer rejected a package from your server; the copy stopped.'),
  COPY_STORE: () => L('Kopya bu bilgisayarın kasasına yazılamadı. Disk dolu olabilir.', 'The copy could not be written to this computer’s vault. The disk may be full.'),
  COPY_RELAY_GAP: () => L('Başka bir bilgisayarın eski verisi VDS’te yok; o kısım inmeyecek.', 'Older data from another computer is not on your server; that part will not download.'),
};

/** `GET /v1/vds` içindeki `push_error` / `copy.error` kodunun açıklaması (bilinmeyen kod için genel metin). */
export function statusCodeText(code: string): string {
  const fn = STATUS_TEXTS[code];
  return fn ? fn() : L('Bir sorun var; ayrıntı için kapi’nin kayıtlarına bak.', 'There is a problem; see kapi’s logs for details.');
}

/** Bir API hatasını kullanıcıya göstermek için: kod → sade metin, hiçbir zaman ham JSON ya da sunucu metni değil. */
export function vdsErrorText(e: unknown): string {
  if (isPasswordRequired(e)) return L('Bu işlem için parolanı girmen gerekiyor.', 'You need to enter your password for this.');
  if (!isApiError(e)) return describeError(e);
  if (STATUS_TEXTS[e.code]) return STATUS_TEXTS[e.code]!();
  if (codeText(e.code) || [0, 401, 403, 404, 409, 422, 429, 502, 503].includes(e.status)) return describeError(e);
  if (e.status === 400) return L('Yazdığın bilgilerden biri kabul edilmedi. Alanları kontrol et.', 'One of the entries was not accepted. Check the fields.');
  return L(`Bir şeyler ters gitti (hata ${e.status}). Biraz sonra yeniden dene.`, `Something went wrong (error ${e.status}). Try again in a moment.`);
}

/** K59 `join-step` `failed` kodları ve `join` hataları için bağlantı koduyla katılmaya özgü metin (yeniden dene önerir). */
export function joinFailText(code: string | undefined): string {
  switch (code) {
    case 'PAIR_REJECTED':
      return L('VDS sahibi bu bilgisayarı reddetti. Yanlış cihaz olmadığından emin olup VDS panelinden yeni bir bağlantı kodu al ve yeniden dene.', 'The owner of your server rejected this computer. Make sure it was the right device, get a new connection code from your server’s panel and try again.');
    case 'PAIR_UNKNOWN':
      return L('VDS bu bağlantı kodunu tanımıyor; kodun süresi dolmuş ya da yenisi alınmış olabilir. VDS panelinden yeni bir kod al ve yeniden dene.', 'Your server does not recognise this connection code; it may have expired or been replaced. Get a new code from your server’s panel and try again.');
    case 'PAIR_EXPIRED':
      return L('Bağlantı kodunun süresi doldu (kod kısa süre geçerli). VDS panelinden yeni bir kod al ve yeniden dene.', 'The connection code expired (codes are short-lived). Get a new code from your server’s panel and try again.');
    default:
      return L('Bağlantı kurulamadı. VDS panelinden yeni bir bağlantı kodu al ve yeniden dene.', 'The connection could not be made. Get a new connection code from your server’s panel and try again.');
  }
}

/** `POST /v1/sync/join` (bağlantı koduyla) hatası: bayat kod, ulaşılamayan VDS, bozuk kod. */
export function joinStartErrorText(e: unknown): string {
  if (isApiError(e)) {
    if (e.status === 503 && e.code === 'VDS_UNAVAILABLE') return L('VDS’ye ulaşılamıyor. İnternetini kontrol edip kodu yeniden gönder.', 'Cannot reach your server. Check your internet and send the code again.');
    if (e.code === 'PAIR_UNKNOWN') return joinFailText('PAIR_UNKNOWN');
    if (e.code === 'FIELD_INVALID') return L('Bu bağlantı kodu geçersiz görünüyor. Kodu VDS panelinden eksiksiz kopyaladığından emin ol.', 'This connection code looks invalid. Make sure you copied it completely from your server’s panel.');
  }
  return vdsErrorText(e);
}

/** K47: bayt sayısı → "1,2 GB" (yerel ondalık; 1024 tabanlı). */
export function bytesText(n: number): string {
  if (n < 1024) return L(`${formatNumber(n)} bayt`, `${formatNumber(n)} bytes`);
  if (n < 1024 ** 2) return `${formatDecimal(n / 1024)} KB`;
  if (n < 1024 ** 3) return `${formatDecimal(n / 1024 ** 2)} MB`;
  return `${formatDecimal(n / 1024 ** 3)} GB`;
}

/** "Diğer cihazlardan saklanan veri: 1,2 GB (3.400 paket)". */
export function relayStoredText(r: SyncRelay): string {
  return L(`Diğer cihazlardan saklanan veri: ${bytesText(r.bytes)} (${formatNumber(r.packets)} paket)`, `Data stored from other devices: ${bytesText(r.bytes)} (${formatNumber(r.packets)} packets)`);
}

/** Disk doluluğu: kullanılan bayt ve yüzde; disk bilgisi okunamadıysa `null` (çubuk çizilmez). */
export function relayDisk(r: SyncRelay): { used: number; total: number; free: number; percent: number } | null {
  const { disk_total_bytes: total, disk_free_bytes: free } = r;
  if (total === null || free === null || !(total > 0) || free < 0) return null;
  const used = Math.min(total, Math.max(0, total - free));
  return { used, total, free, percent: Math.round((used / total) * 100) };
}

/** VDS ulaşılamazken geri sayım: "12 sn sonra yeniden denenecek (3. deneme)". */
export function retryInText(secs: number, attempt: number): string {
  return secs > 0
    ? L(`${secs} sn sonra yeniden denenecek (${attempt}. deneme).`, `Retrying in ${secs} s (attempt ${attempt}).`)
    : L(`Yeniden deneniyor (${attempt}. deneme)…`, `Retrying (attempt ${attempt})…`);
}

/**
 * Eşleştirmede kullanıcının iki ekranda (bilgisayar uygulaması ve VDS paneli) karşılaştırdığı iki parmak izinin adı.
 * Bu adlar `panel/assets/views/connect-computer.js` içindeki `FINGERPRINT_NAMES` ile birebir aynıdır (test sınar).
 * "Bilgisayarın parmak izi" arka uçta `sign_fingerprint`'tir (= panelin `device_fingerprint`); onay yalnız bunu doğrular.
 */
export const fingerprintNames = {
  device: () => L('Bilgisayarın parmak izi', 'Your computer’s fingerprint'),
  server: () => L('VDS’nin (sunucunun) parmak izi', 'Your server’s fingerprint'),
};
/** Panelin düğme ve bölüm adları (VDS panelinde birebir bu yazılır). */
export const panelNames = {
  section: () => L('Bilgisayarını bağla', 'Connect your computer'),
  create: () => L('Bağlantı kodu oluştur', 'Create a connection code'),
  approve: () => L('Onayla', 'Approve'),
};

/** Parmak izini panelle aynı biçimde yazar: 8'li gruplar, büyük harf (`panel/assets/views/sync-text.js` `groupFingerprint`). */
export function groupFingerprint(hex: string | null | undefined): string {
  if (typeof hex !== 'string') return '—';
  return (hex.replace(/\s+/g, '').match(/.{1,8}/g) ?? []).join(' ').toUpperCase();
}
