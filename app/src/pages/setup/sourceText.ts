// Kaynak bağlantı testi ve durum nedenleri için kısa metinler. Nedenler sabit kodlardır (`reason`, API-SOZLESMESI §6.3);
// uzak sunucunun metni hiç gösterilmez, bilinmeyen kod genel metne düşer.
import type { SourceTestResult } from '../../api/setup';
import { L } from '../../lib/i18n';

const RULES: Array<[RegExp, () => string]> = [
  [/^aw_auth_required$/, () => L('ActivityWatch kimlik doğrulaması istiyor.', 'ActivityWatch requires authentication.')],
  [/^aw_unreachable$/, () => L('ActivityWatch’a ulaşılamıyor. Çalıştığından emin ol.', 'Can’t reach ActivityWatch. Make sure it is running.')],
  [/^aw_watchers_missing$/, () => L('Çalışıyor ama pencere / AFK izleyicisi bulunamadı (Wayland’da awatcher gerekebilir).', 'Running, but no window / AFK watcher was found (Wayland may need awatcher).')],
  [/^trakt_auth_denied$/, () => L('Kod, uygulamanın sahibi olmayan bir Trakt hesabıyla onaylandı ya da reddedildi; kodu uygulamayı oluşturduğun hesapla gir.', 'The code was approved or rejected with a Trakt account that does not own the app; enter it with the account that created the app.')],
  [/^trakt_token_expired$/, () => L('Trakt oturumu sona erdi; yeniden bağlan.', 'The Trakt session ended; connect again.')],
  [/user_not_found$|profile_missing$/, () => L('Kullanıcı bulunamadı. Kullanıcı adını kontrol et.', 'User not found. Check the username.')],
  [/profile_private$/, () => L('Profil herkese açık değil.', 'The profile is not public.')],
  [/(key_missing|credentials_missing|auth_required)$/, () => L('Kimlik bilgisi eksik. Alanları doldur.', 'A credential is missing. Fill in the fields.')],
  [/(invalid_key|invalid_token|invalid_client|access_denied|invalid_api)$/, () => L('Anahtar ya da belirteç kabul edilmedi.', 'The key or token was not accepted.')],
  [/(settings_required)$/, () => L('Gerekli ayar eksik.', 'A required setting is missing.')],
  [/(rate_limited|backoff)$/, () => L('Servisin istek sınırına ulaşıldı; biraz sonra yeniden dene.', 'The service’s rate limit was reached; try again shortly.')],
  [/(invalid_response)$/, () => L('Servisin yanıtı işlenemedi.', 'The service’s response could not be processed.')],
  [/(unavailable|http_error|upstream_error|not_found)$/, () => L('Servise ulaşılamıyor ya da isteği kabul etmedi.', 'The service is unreachable or rejected the request.')],
];

/** `FIELD_INVALID` yanıtının isteğe bağlı `reason` kodları (kaynak ayarı doğrulaması); bilinmeyen kod `null`. */
const FIELD_REASONS: Record<string, () => string> = {
  lastfm_username_required: () => L('Last.fm kullanıcı adını yaz.', 'Enter your Last.fm username.'),
  listenbrainz_username_required: () => L('ListenBrainz kullanıcı adını yaz.', 'Enter your ListenBrainz username.'),
  steam_id_invalid: () => L('SteamID64 17 haneli bir sayı olmalı.', 'SteamID64 must be a 17-digit number.'),
  invalid_user_agent: () => L('User-Agent kabul edilmedi. Boş bırak ya da “kapi/1.0 (e-posta)” biçimini kullan.', 'The User-Agent was not accepted. Leave it empty or use “kapi/1.0 (email)”.'),
};

/** `FIELD_INVALID` için en uygun metin: bilinen `reason` → sunucunun kısa `detail` metni → `null` (genel metin). */
export function fieldInvalidText(e: { reason: string; hasDetail: boolean; message: string }): string | null {
  const known = FIELD_REASONS[e.reason];
  if (known) return known();
  // Sunucu bu hata için sabit, sır içermeyen bir Türkçe metin gönderir (doğrulama iletisi); aşırı uzunsa gösterilmez.
  // Uzun, boşluksuz bir dizi (anahtar/belirteç gibi) içeren metin hiç gösterilmez.
  if (e.hasDetail && e.message.length <= 200 && !/[A-Za-z0-9_-]{24,}/.test(e.message)) return e.message;
  return null;
}

export function reasonText(reason: string | null | undefined): string {
  if (!reason) return L('Bağlantı kurulamadı.', 'Could not connect.');
  for (const [re, fn] of RULES) if (re.test(reason)) return fn();
  return L('Bağlantı kontrol edilemedi.', 'Could not check the connection.');
}

/** Bağlantı testi sonucu → tek satır. `ok` ise kaynağa özgü kısa bilgi eklenir. */
export function testText(key: string, r: SourceTestResult): string {
  if (!r.ok) return reasonText(r.reason);
  if (key === 'activitywatch' && r.watchers) {
    const parts = [r.watchers.window ? L('pencere', 'window') : null, r.watchers.afk ? 'AFK' : null].filter(Boolean);
    return parts.length === 2
      ? L('Çalışıyor; pencere ve AFK izleyicileri var.', 'Running; window and AFK watchers found.')
      : L('Çalışıyor.', 'Running.');
  }
  if (key === 'lastfm' || key === 'listenbrainz' || key === 'maloja' || key === 'koito') {
    return r.has_history ? L('Çalışıyor; dinleme geçmişi görünüyor.', 'Working; listening history is visible.') : L('Bağlandı ama dinleme geçmişi görünmüyor.', 'Connected, but no listening history is visible.');
  }
  if (key === 'steam') return r.library_visible === false ? L('Bağlandı ama oyun kitaplığı gizli.', 'Connected, but the game library is hidden.') : L('Çalışıyor.', 'Working.');
  if (key === 'trakt') return r.connected ? L('Çalışıyor; hesap bağlı.', 'Working; account connected.') : L('Client ID kabul edildi; sıradaki adım hesabı bağlamak.', 'Client ID accepted; next is connecting your account.');
  return L('Çalışıyor.', 'Working.');
}
