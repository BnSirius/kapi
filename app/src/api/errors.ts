import type { ApiErrorBody } from './types';
import { L } from '../lib/i18n';
import { codeText, publicUsageText } from './errorText';

/** Sunucunun ortak hata gövdesinden ({detail, code}) ya da ağ/ayrıştırma hatasından türeyen tipli hata. */
export class ApiError extends Error {
  readonly name = 'ApiError';
  readonly status: number;
  /** Kararlı makine kodu (spec/openapi/error-codes.json); yoksa boş. */
  readonly code: string;
  /** Sunucunun isteğe bağlı kararlı nedeni (`reason`, snake_case); yoksa boş. */
  readonly reason: string;
  /** Sunucunun kendi `detail` metni gelmiş mi (yoksa `message` "HTTP 400" gibi bir yedektir). */
  readonly hasDetail: boolean;
  /** `Retry-After` saniyesi (429). */
  readonly retryAfter: number | null;
  constructor(status: number, body: Partial<ApiErrorBody> | null, retryAfter: number | null = null) {
    super(body?.detail || `HTTP ${status}`);
    this.status = status;
    this.code = body?.code ?? '';
    this.reason = typeof body?.reason === 'string' ? body.reason : '';
    this.hasDetail = typeof body?.detail === 'string' && body.detail !== '';
    this.retryAfter = retryAfter;
  }
  /** Ağ erişilemedi (fetch reddedildi) ya da yanıt çözülemedi. */
  get isNetwork(): boolean {
    return this.status === 0;
  }
}

export const isApiError = (e: unknown): e is ApiError => e instanceof ApiError;

/** Salt okunur (parolasız yerel ya da görünüm) oturumla yönetim ucu çağrıldı: parolayla giriş gerekir. */
export const isPasswordRequired = (e: unknown): boolean => isApiError(e) && e.status === 403 && e.code === 'PASSWORD_REQUIRED';

/** K31: B bilgisayar VDS'ye ulaşamadı ve bu istek için kasada kopya yok (kopya olsaydı 200 + eskimiş işareti gelirdi). */
export const isVdsUnavailable = (e: unknown): boolean => isApiError(e) && e.status === 503 && e.code === 'VDS_UNAVAILABLE';

export function isAbort(e: unknown): boolean {
  return e instanceof DOMException && e.name === 'AbortError';
}

/** Kullanıcıya gösterilecek kısa açıklama (arayüz dilinde). */
export function describeError(e: unknown, hint?: { publicUsage?: { group?: string | null } }): string {
  if (!isApiError(e)) return L('Beklenmeyen bir hata oluştu.', 'Something unexpected went wrong.');
  // `/public/usage` bağlamı (çağıran bildirir): 422/400 için aralık metinleri.
  const usage = hint?.publicUsage ? publicUsageText(e.status, e.code, hint.publicUsage.group) : null;
  if (usage) return usage;
  // Kararlı hata kodu bilinen bir açıklamaya sahipse o söylenir; yoksa HTTP durumuna göre genel metin.
  const byCode = e.status === 0 ? null : codeText(e.code);
  if (byCode) return byCode;
  switch (e.status) {
    case 0:
      return L('Sunucuya ulaşılamadı. Bağlantını kontrol et.', 'Could not reach the server. Check your connection.');
    case 401:
      return L('Oturum gerekiyor.', 'You need to sign in.');
    case 403:
      return e.code === 'PASSWORD_REQUIRED'
        ? L('Bu işlem parola ister: uygulama parolasız, salt okuma kipinde açık. Parolayla giriş yapınca yapabilirsin.', 'This needs your password: the app is open in password-free, read-only mode. Sign in with your password to do it.')
        : L('Bu görünüm bu veriye erişemiyor.', 'This view cannot access this data.');
    case 404:
      return L('İstenen veri bulunamadı.', 'The requested data was not found.');
    case 409:
      return e.code === 'TMDB_NOT_CONFIGURED'
        ? L('Keşif için TMDB ayarı yapılmamış.', 'TMDB is not set up for Discover.')
        : L('Veri hesaplanırken değişti; yeniden dene.', 'The data changed while being computed; try again.');
    case 422:
      return L('Bu dönemin özeti hazırlanamadı. Yeniden dene; sürerse panelde Kaynaklar’a bak.', 'This period’s summary could not be prepared. Try again; if it keeps happening, check Sources in the panel.');
    case 429:
      return L('Çok fazla istek; biraz sonra yeniden dene.', 'Too many requests; try again in a moment.');
    case 502:
      return L('Dış kaynak şu an yanıt vermiyor.', 'An external source is not responding right now.');
    case 503:
      return e.code === 'VDS_UNAVAILABLE'
        ? L('VDS\'ye ulaşılamadı ve bu veri için kayıtlı kopya yok.', 'Your server could not be reached and there is no saved copy of this data.')
        : L('kapi kilitli.', 'kapi is locked.');
    default:
      return e.message || L(`Hata (${e.status}).`, `Error (${e.status}).`);
  }
}
