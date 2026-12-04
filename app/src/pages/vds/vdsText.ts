// VDS sayfasının hata ve durum metinleri. Sunucunun `detail` metni gösterilmez; ham JSON hiç gösterilmez.
// `PUSH_*` / `COPY_*` / `WAIT_*` durum kodları HTTP hata kodu değil, `GET /v1/vds` alanlarıdır (spec/openapi/error-codes.json'da yoktur);
// bu yüzden `api/errorText.ts` yerine burada durur.
import { codeText } from '../../api/errorText';
import { describeError, isApiError, isPasswordRequired } from '../../api/errors';
import { L } from '../../lib/i18n';

const STATUS_TEXTS: Record<string, () => string> = {
  PUSH_URL: () => L('VDS adresi kabul edilmedi.', 'The VDS address was not accepted.'),
  PUSH_NETWORK: () => L('VDS’ye ulaşılamıyor. İnternetini ve VDS adresini kontrol et.', 'Cannot reach the VDS. Check your internet and the VDS address.'),
  PUSH_TIMEOUT: () => L('VDS zamanında yanıt vermedi; kapi yeniden dener.', 'The VDS did not answer in time; kapi will retry.'),
  PUSH_5XX: () => L('VDS şu an hata veriyor; kapi yeniden dener.', 'The VDS is returning an error right now; kapi will retry.'),
  PUSH_429: () => L('VDS çok sık istek aldığını söylüyor; kapi biraz bekleyip yeniden dener.', 'The VDS says it got too many requests; kapi will wait and retry.'),
  PUSH_401: () => L('VDS bu bilgisayarı tanımadı ya da erişimi iptal edilmiş. İki bilgisayarın saatini de kontrol et; gerekirse yeniden bağlan.', 'The VDS did not recognise this computer, or its access was revoked. Check both clocks; reconnect if needed.'),
  PUSH_403: () => L('VDS bu bilgisayarın erişimini iptal etmiş. Yeniden bağlanman gerekir.', 'The VDS revoked this computer’s access. You need to connect again.'),
  PUSH_AUTH: () => L('VDS bu bilgisayarın kimliğini doğrulayamadı. Saatleri kontrol et; gerekirse yeniden bağlan.', 'The VDS could not verify this computer. Check the clocks; reconnect if needed.'),
  PUSH_404: () => L('VDS’de eşleşme bulunamadı. Adres doğru mu? Yeniden bağlanman gerekebilir.', 'No pairing was found on the VDS. Is the address right? You may need to connect again.'),
  PUSH_409: () => L('VDS ile kayıtlar uyuşmuyor; kapi düzeltmeye çalışır.', 'The records do not match the VDS; kapi will try to sort it out.'),
  PUSH_426: () => L('VDS’in sürümü bu bilgisayarla uyumlu değil. VDS’i güncelle.', 'The VDS version is not compatible with this computer. Update the VDS.'),
  PUSH_413: () => L('Bir paket VDS için çok büyük çıktı.', 'A package was too large for the VDS.'),
  PUSH_400: () => L('VDS gönderilen veriyi kabul etmedi.', 'The VDS did not accept the data that was sent.'),
  PUSH_HTTP: () => L('VDS beklenmeyen bir yanıt verdi.', 'The VDS gave an unexpected answer.'),
  PUSH_REPLY: () => L('VDS’in yanıtı anlaşılamadı.', 'The VDS’s answer could not be understood.'),
  PUSH_BAD_REPLY: () => L('VDS’in yanıtı anlaşılamadı.', 'The VDS’s answer could not be understood.'),
  PUSH_BAD_ACK: () => L('VDS’in onayı beklenenle tutmadı; kapi yeniden dener.', 'The VDS’s confirmation did not match; kapi will retry.'),
  PUSH_GAP: () => L('Gönderilen paketlerde bir boşluk var; kapi toparlamaya çalışır.', 'There is a gap in the sent packages; kapi will try to recover.'),
  PUSH_SERVER_UNKNOWN: () => L('VDS’in hangi cihaz olduğu belli değil. Bağlantıyı yeniden kur.', 'It is not clear which device the VDS is. Set the connection up again.'),
  PUSH_CONTROL_INVALID: () => L('VDS’ten gelen grup kaydı doğrulanamadı.', 'The group record from the VDS could not be verified.'),
  PUSH_CONTROL_FORK: () => L('Grup kayıtları birbiriyle çelişiyor; güvenle sürdürülemiyor.', 'The group records conflict; it cannot continue safely.'),
  PUSH_CAPSULE: () => L('VDS’ten gelen anahtar paketi kurulamadı.', 'The key package from the VDS could not be installed.'),
  WAIT_CONTROL: () => L('VDS’ten grup bilgisi bekleniyor.', 'Waiting for group information from the VDS.'),
  WAIT_KEY: () => L('VDS’ten anahtar bekleniyor.', 'Waiting for a key from the VDS.'),
  WAIT_HANDOFF: () => L('Devir bekleniyor.', 'Waiting for a handoff.'),
  COPY_SERVER_UNKNOWN: () => L('VDS’in hangi cihaz olduğu belli değil; kopya indirilemiyor.', 'It is not clear which device the VDS is; the copy cannot be downloaded.'),
  COPY_AUTH: () => L('VDS bu bilgisayarın kimliğini doğrulayamadı; kopya inemiyor. Saatleri kontrol et.', 'The VDS could not verify this computer; the copy cannot download. Check the clocks.'),
  COPY_BAD_REPLY: () => L('VDS’in yanıtı anlaşılamadı; kopya yeniden denenir.', 'The VDS’s answer could not be understood; the copy will retry.'),
  COPY_GAP: () => L('İnen veride bir boşluk var; kopya durdu.', 'There is a gap in the downloaded data; the copy stopped.'),
  COPY_BAD_BUNDLE: () => L('VDS’ten gelen bir paket bozuk çıktı; kopya durdu.', 'A package from the VDS was corrupted; the copy stopped.'),
  COPY_REJECTED: () => L('Bu bilgisayar VDS’ten gelen bir paketi kabul etmedi; kopya durdu.', 'This computer rejected a package from the VDS; the copy stopped.'),
  COPY_STORE: () => L('Kopya bu bilgisayarın kasasına yazılamadı. Disk dolu olabilir.', 'The copy could not be written to this computer’s vault. The disk may be full.'),
  COPY_RELAY_GAP: () => L('Başka bir bilgisayarın eski verisi VDS’te yok; o kısım inmeyecek.', 'Older data from another computer is not on the VDS; that part will not download.'),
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
