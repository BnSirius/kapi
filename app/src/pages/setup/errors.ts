// Kurulum sihirbazının hata metinleri. Sunucunun `detail` alanı gösterilmez (sabit metin de olsa sihirbaz kendi dilinde
// anlatır); sır içerebilecek hiçbir şey ekrana taşınmaz.
import { ApiError, isApiError } from '../../api/errors';
import { codeText } from '../../api/errorText';
import { L } from '../../lib/i18n';
import { MIN_PASSWORD } from './passwordPolicy';

/** Kurulum oturumu yok/bitti (401) ya da kapı dışı uç (403 PASSWORD_REQUIRED): pencereyi yeniden açmak gerekir. */
export const isSessionLost = (e: unknown): boolean =>
  isApiError(e) && (e.status === 401 || (e.status === 403 && e.code === 'PASSWORD_REQUIRED'));

/** Sihirbaz uçları kurulum bitince (ya da hiç yokken) kalıcı olarak 404 verir. */
export const isWizardGone = (e: unknown): boolean => isApiError(e) && e.status === 404;

export const isStageError = (e: unknown): boolean => isApiError(e) && e.status === 409 && e.code === 'SETUP_STAGE';

const code = (e: unknown): string => (isApiError(e) ? e.code : '');

export interface SetupErrorContext {
  /** Hangi eylemde: bazı kodlar yalnız bağlama göre anlamlıdır (401 yanlış parola mı oturum mu). */
  action?: 'resume' | 'rotate' | 'create' | 'device-key' | 'finish' | 'source' | 'panel-login';
}

export function describeSetupError(e: unknown, ctx: SetupErrorContext = {}): string {
  if (!isApiError(e)) return L('Beklenmeyen bir hata oluştu.', 'Something unexpected went wrong.');
  const c = e.code;
  if (e.status === 0) return L('kapi çekirdeğine ulaşılamadı. Çalışmaya devam ediyor mu? Pencereyi kapatıp yeniden açmayı dene.', 'Could not reach the kapi core. Is it still running? Try closing and reopening the window.');
  if (c === 'SETUP_KEYRING_UNAVAILABLE' || c === 'DEVICE_KEYRING_UNAVAILABLE') {
    return L(
      'Anahtar zinciri bulunamadı ya da yazılamadı (libsecret / secret-tool ve GNOME Anahtarlık ya da KWallet gibi bir Secret Service gerekir). Kurmadan devam edersen kapi her açılışta parola ister.',
      'The keyring was not found or could not be written to (libsecret / secret-tool and a Secret Service such as GNOME Keyring or KWallet are required). If you continue without it, kapi will ask for your password every time it starts.',
    );
  }
  if (c === 'SETUP_KEYRING_TIMEOUT' || c === 'DEVICE_KEYRING_TIMEOUT') {
    return L('Anahtar zinciri yanıt vermedi. Kilidini aç (bir parola penceresi çıkmış olabilir) ve yeniden dene.', 'The keyring did not answer. Unlock it (a password prompt may be waiting) and try again.');
  }
  if (c === 'SETUP_NEEDS_DEVICE_KEY_ACK') {
    return L('Cihaz anahtarı kayıtlı değil. Parolayla devam etmeyi onaylaman gerekiyor.', 'The device key is not saved. You need to confirm that you will continue with your password.');
  }
  if (c === 'SETUP_STAGE') return L('Bu adım kurulumun şu aşamasında yapılamıyor. Sayfa yenileniyor.', 'This step cannot be done at this stage of the setup. Refreshing.');
  if (c === 'SETUP_FAILED') {
    return e.status === 409
      ? L('Kasa bu arada başka yoldan oluşturulmuş; kurulum yapılamaz. Pencereyi kapatıp yeniden aç.', 'The vault was created another way in the meantime; setup cannot continue. Close and reopen the window.')
      : L('Kurulum tamamlanamadı; veri dizininin izinlerini kontrol et. Hiçbir şey kaydedilmedi, yeniden deneyebilirsin.', 'Setup could not finish; check the data directory permissions. Nothing was saved, you can try again.');
  }
  if (c === 'ACCOUNT_PASSWORD_SHORT') return L(`Parola en az ${MIN_PASSWORD} karakter olmalı.`, `The password must be at least ${MIN_PASSWORD} characters.`);
  if (c === 'ACCOUNT_PASSWORD_WRONG') return L('Parola yanlış.', 'Wrong password.');
  if (c === 'TIMEZONE_INVALID') return L('Bu saat dilimi tanınmadı (örnek: Europe/Istanbul).', 'This time zone is not recognized (example: Europe/Istanbul).');
  if (c === 'FIELD_INVALID') return L('Girdilerden biri kabul edilmedi; alanları kontrol et.', 'One of the entries was not accepted; check the fields.');
  const byCode = c === 'LOCKED' || c === 'SETUP_REQUIRED' ? null : codeText(c);
  if (byCode) return byCode;
  if (e.status === 401) {
    return ctx.action === 'resume' || ctx.action === 'panel-login'
      ? L('Parola yanlış.', 'Wrong password.')
      : L('Kurulum oturumu sona erdi. kapi penceresini kapatıp yeniden aç.', 'The setup session has ended. Close the kapi window and open it again.');
  }
  if (e.status === 403) {
    return c === 'PASSWORD_REQUIRED'
      ? L('Kurulum oturumu geçerli değil. kapi penceresini kapatıp yeniden aç.', 'The setup session is not valid. Close the kapi window and open it again.')
      : L('Bu işleme izin verilmedi.', 'This action is not allowed.');
  }
  if (e.status === 404) return L('Kurulum çalışmıyor ya da bitmiş.', 'Setup is not running or has finished.');
  if (e.status === 429) return retryText(e);
  if (e.status === 503) return L('kapi çekirdeği henüz hazır değil; biraz sonra yeniden dene.', 'The kapi core is not ready yet; try again in a moment.');
  if (e.status === 504) return L('İstek zaman aşımına uğradı; yeniden dene.', 'The request timed out; try again.');
  return L(`Hata (${e.status}); yeniden dene.`, `Error (${e.status}); try again.`);
}

function retryText(e: ApiError): string {
  const n = e.retryAfter;
  return n && n > 0
    ? L(`Çok fazla deneme. ${Math.ceil(n)} sn sonra yeniden dene.`, `Too many attempts. Try again in ${Math.ceil(n)} s.`)
    : L('Çok fazla deneme; biraz sonra yeniden dene.', 'Too many attempts; try again in a moment.');
}

/** Anahtar zinciri hatası mı (cihaz anahtarı adımı: "yeniden dene" ve "parolayla devam et" sunulur)? */
export const isKeyringError = (e: unknown): boolean =>
  ['SETUP_KEYRING_UNAVAILABLE', 'SETUP_KEYRING_TIMEOUT', 'DEVICE_KEYRING_UNAVAILABLE', 'DEVICE_KEYRING_TIMEOUT'].includes(code(e));
