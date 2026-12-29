import { L } from '../i18n.js';

// Sunucunun `PUT /v1/sources/{ad}` 400 yanıtındaki `reason` kodları (docs/API-SOZLESMESI.md).
// Metinler düz Türkçe; "Gelişmiş" altındaki alanlar açıkça söylenir.
const fieldReasons = {
  __proto__: null,
  listenbrainz_username_required: L('ListenBrainz kullanıcı adını gir.', 'Enter your ListenBrainz username.'),
  listenbrainz_username_invalid: L('ListenBrainz kullanıcı adı geçersiz. Boşluk ve / \\ ? # karakterlerini kullanma.', 'The ListenBrainz username is invalid. Don’t use spaces or the characters / \\ ? #.'),
  invalid_user_agent: L('Uygulama kimliği (User-Agent) biçimi geçersiz. “Gelişmiş” bölümünde düzelt ya da boş bırak.', 'The app identifier (User-Agent) format is invalid. Fix it under “Advanced” or leave it empty.'),
  lastfm_username_required: L('Last.fm kullanıcı adını gir.', 'Enter your Last.fm username.'),
  lastfm_username_invalid: L('Last.fm kullanıcı adı geçersiz: 2–15 karakter; harf, rakam, alt çizgi veya tire.', 'The Last.fm username is invalid: 2–15 characters; letters, digits, underscore or hyphen.'),
  lastfm_api_key_invalid: L('Last.fm API anahtarı geçersiz: 32 karakterlik bir kod olmalı (0–9 ve a–f).', 'The Last.fm API key is invalid: it must be a 32-character code (0–9 and a–f).'),
  selfhosted_url_required: L('Sunucu adresini gir.', 'Enter the server address.'),
  selfhosted_url_invalid: L('Sunucu adresi geçersiz. http:// veya https:// ile başlamalı; kullanıcı adı ya da parola içermemeli.', 'The server address is invalid. It must start with http:// or https:// and must not contain a username or password.'),
  selfhosted_api_key_invalid: L('API anahtarı geçersiz: boşluk içermeyen, görünür karakterlerden oluşmalı.', 'The API key is invalid: it must contain visible characters without spaces.'),
  steam_api_key_invalid: L('Steam API anahtarı geçersiz: 32 karakterlik bir kod olmalı (0–9 ve a–f).', 'The Steam API key is invalid: it must be a 32-character code (0–9 and a–f).'),
  steam_id_invalid: L('SteamID64 geçersiz: 7656119 ile başlayan 17 haneli bir sayı olmalı.', 'The SteamID64 is invalid: it must be a 17-digit number starting with 7656119.'),
  retroachievements_username_required: L('RetroAchievements kullanıcı adını gir.', 'Enter your RetroAchievements username.'),
  retroachievements_username_invalid: L('RetroAchievements kullanıcı adı geçersiz: 1–64 karakter; harf, rakam veya alt çizgi.', 'The RetroAchievements username is invalid: 1–64 characters; letters, digits or underscore.'),
  retroachievements_api_key_invalid: L('RetroAchievements API anahtarı geçersiz: boşluk içermeyen, görünür karakterlerden oluşmalı (en fazla 128 karakter).', 'The RetroAchievements API key is invalid: it must contain visible characters without spaces (up to 128 characters).'),
  heroic_config_dir_invalid: L('Heroic yapılandırma dizini geçersiz. Mutlak bir yol gir ya da otomatik algılama için boş bırak.', 'The Heroic config directory is invalid. Enter an absolute path or leave it empty for auto-detection.'),
  lutris_db_path_invalid: L('Lutris veritabanı yolu geçersiz. pga.db için mutlak bir yol gir ya da otomatik algılama için boş bırak.', 'The Lutris database path is invalid. Enter an absolute path to pga.db or leave it empty for auto-detection.'),
  hardcover_token_invalid: L('Hardcover token’ı geçersiz. Hardcover hesap sayfasından kopyaladığın token’ı yapıştır.', 'The Hardcover token is invalid. Paste the token you copied from your Hardcover account page.'),
  superproductivity_url_invalid: L('Yerel API adresi geçersiz. Bu bilgisayarın adresi olmalı; örnek: http://127.0.0.1:3876', 'The local API address is invalid. It must be this computer’s address; example: http://127.0.0.1:3876'),
  superproductivity_token_invalid: L('Token geçersiz: boşluk içermeyen, görünür karakterlerden oluşmalı.', 'The token is invalid: it must contain visible characters without spaces.'),
  superproductivity_timezone_invalid: L('Saat dilimi geçersiz. “Gelişmiş” bölümünde düzelt; örnek: Europe/Istanbul.', 'The time zone is invalid. Fix it under “Advanced”; example: Europe/Istanbul.'),
  trakt_app_invalid: L('Trakt uygulama bilgisi (Client ID / Secret) geçersiz.', 'The Trakt app details (Client ID / Secret) are invalid.'),
  jellyfin_settings_required: L('Önce Jellyfin sunucu adresini ve kullanıcı kimliğini gir.', 'Enter the Jellyfin server address and user ID first.'),
  another_music_source_enabled: L('Başka bir müzik kaynağı açık; aynı anda yalnız biri açık olabilir.', 'Another music source is on; only one can be on at a time.'),
};

// Kaynak durumu / bağlantı testi gerekçeleri (ActivityWatch, medya sağlayıcıları, genel).
const statusReasons = {
  __proto__: null,
  aw_auth_required: L('ActivityWatch kimlik doğrulaması istiyor.', 'ActivityWatch requires authentication.'),
  aw_unreachable: L('ActivityWatch’a ulaşılamıyor. Çalıştığından emin ol.', 'Can’t reach ActivityWatch. Make sure it is running.'),
  aw_http_error: L('ActivityWatch isteği kabul etmedi.', 'ActivityWatch didn’t accept the request.'),
  aw_invalid_response: L('ActivityWatch yanıtı işlenemedi.', 'The ActivityWatch response couldn’t be processed.'),
  aw_watchers_missing: L('ActivityWatch’ta pencere izleyicisi bulunamadı. Pencere ve AFK izleyicilerinin çalıştığını kontrol et.', 'No window watcher found in ActivityWatch. Check that the window and AFK watchers are running.'),
  aw_watchers_stale: L('ActivityWatch izleyicileri bir süredir veri göndermiyor. Pencere ve AFK izleyicilerinin çalıştığını kontrol et.', 'The ActivityWatch watchers haven’t sent data for a while. Check that the window and AFK watchers are running.'),
  rate_limited: L('Sağlayıcı istek sınırında; bekleyip elle yeniden deneyebilirsin.', 'The provider is rate-limited; you can wait and retry by hand.'),
  unsafe_url: L('Sağlayıcının görsel adresi güvenlik denetiminden geçmedi.', 'The provider’s image address failed the security check.'),
  unsafe_dns: L('Sağlayıcının ağ adresi güvenlik denetiminden geçmedi.', 'The provider’s network address failed the security check.'),
  dns_busy: L('Adres çözümleme meşgul.', 'Address resolution is busy.'),
  dns_timeout: L('Adres çözümleme zaman aşımına uğradı.', 'Address resolution timed out.'),
  fetch_budget: L('İşin ağ bütçesi doldu.', 'The job’s network budget is used up.'),
  response_limit: L('Sağlayıcı yanıtı boyut sınırını aştı.', 'The provider response exceeded the size limit.'),
  invalid_response: L('Sağlayıcı yanıtı doğrulanamadı.', 'The provider response couldn’t be verified.'),
  invalid_image: L('Görsel doğrulanamadı.', 'The image couldn’t be verified.'),
  upstream_error: L('Sağlayıcıya şu anda ulaşılamıyor.', 'Can’t reach the provider right now.'),
  commit_failed: L('Sonuç kaydedilemedi (genelde önbellek kotası dolu).', 'The result couldn’t be stored (usually the cache quota is full).'),
  plan_failed: L('Eşleştirme başlatılamadı.', 'The match couldn’t start.'),
  fetch_failed: L('Eşleştirme tamamlanamadı.', 'The match couldn’t finish.'),
  unavailable: L('Sağlayıcı sonucu alınamadı.', 'The provider result couldn’t be fetched.'),
  superproductivity_auth_required: L('Super Productivity token’ı gerekli ya da geçersiz. Token’ı gir ve kaydet.', 'The Super Productivity token is missing or invalid. Enter it and save.'),
  superproductivity_backoff: L('Super Productivity bağlantısı için bekleme süresi sürüyor. Birazdan yeniden denenecek.', 'A cooldown for the Super Productivity connection is in effect. It will be retried shortly.'),
  superproductivity_unavailable: L('Super Productivity’ye ulaşılamıyor. Uygulamanın açık ve yerel API’nin etkin olduğundan emin ol.', 'Can’t reach Super Productivity. Make sure the app is open and its local API is on.'),
  superproductivity_http_error: L('Super Productivity isteği kabul etmedi. Adresi ve token’ı kontrol et.', 'Super Productivity didn’t accept the request. Check the address and token.'),
  superproductivity_invalid_response: L('Super Productivity yanıtı işlenemedi.', 'The Super Productivity response couldn’t be processed.'),
  superproductivity_error: L('Super Productivity verisi alınamadı. Daha sonra yeniden dene.', 'Couldn’t fetch Super Productivity data. Try again later.'),
  heroic_dir_not_found: L('Heroic yapılandırma dizini bulunamadı. Heroic’in kurulu olduğundan emin ol ya da yolu elle gir.', 'Heroic config directory not found. Make sure Heroic is installed or enter the path manually.'),
  heroic_timestamp_missing: L('Heroic oynama süresi dosyası (store/timestamp.json) bulunamadı. Heroic’te bir oyun başlatınca oluşur.', 'Heroic play-time file (store/timestamp.json) not found. It is created once a game is launched in Heroic.'),
  heroic_invalid_data: L('Heroic verisi okunamadı ya da biçimi geçersiz.', 'Heroic data couldn’t be read or has an invalid format.'),
  heroic_library_limit: L('Heroic kütüphanesi desteklenen 10.000 oyun sınırını aşıyor.', 'The Heroic library exceeds the supported 10,000-game limit.'),
  heroic_error: L('Heroic verisi alınamadı. Daha sonra yeniden dene.', 'Couldn’t fetch Heroic data. Try again later.'),
  lutris_db_not_found: L('Lutris veritabanı (pga.db) bulunamadı. Lutris’in kurulu olduğundan emin ol ya da yolu elle gir.', 'Lutris database (pga.db) not found. Make sure Lutris is installed or enter the path manually.'),
  lutris_db_unreadable: L('Lutris veritabanı (pga.db) okunamadı. Dosya izinlerini kontrol et.', 'Couldn’t read the Lutris database (pga.db). Check the file permissions.'),
  lutris_invalid_db: L('Lutris veritabanı geçersiz ya da beklenen oyun tablosunu içermiyor.', 'The Lutris database is invalid or doesn’t contain the expected games table.'),
  lutris_library_limit: L('Lutris kütüphanesi desteklenen 10.000 oyun sınırını aşıyor.', 'The Lutris library exceeds the supported 10,000-game limit.'),
  lutris_error: L('Lutris verisi alınamadı. Daha sonra yeniden dene.', 'Couldn’t fetch Lutris data. Try again later.'),
  retroachievements_credentials_missing: L('Bağlantı için RetroAchievements kullanıcı adı ve API anahtarı gir.', 'To connect, enter the RetroAchievements username and API key.'),
  retroachievements_access_denied: L('RetroAchievements erişimi reddetti. Kullanıcı adını ve Web API anahtarını kontrol et.', 'RetroAchievements denied access. Check your username and Web API key.'),
  retroachievements_rate_limited: L('RetroAchievements istek sınırına ulaşıldı. Otomatik olarak beklenecek.', 'RetroAchievements rate limit reached. It will wait automatically.'),
  retroachievements_backoff: L('RetroAchievements bağlantısı için bekleme süresi sürüyor. Daha sonra yeniden dene.', 'A cooldown for the RetroAchievements connection is in effect. Try again later.'),
  retroachievements_unavailable: L('RetroAchievements’a şu anda ulaşılamıyor. Daha sonra yeniden dene.', 'Can’t reach RetroAchievements right now. Try again later.'),
  retroachievements_invalid_response: L('RetroAchievements yanıtı işlenemedi. Daha sonra yeniden dene.', 'The RetroAchievements response couldn’t be processed. Try again later.'),
  retroachievements_http_error: L('RetroAchievements isteği kabul etmedi. Daha sonra yeniden dene.', 'RetroAchievements didn’t accept the request. Try again later.'),
  retroachievements_progress_pending: L('Bazı oyunların başarımları aktarılıyor. Sonraki yoklamalarda tamamlanacak.', 'Achievements for some games are being imported. They’ll finish on later polls.'),
  retroachievements_error: L('RetroAchievements verisi alınamadı. Daha sonra yeniden dene.', 'Couldn’t fetch RetroAchievements data. Try again later.'),
  game_scrobble_error: L('Oyun scrobble kaynağı hatayla karşılaştı. Daha sonra yeniden dene.', 'The game scrobble source encountered an error. Try again later.'),
  jellyfin_settings_required: L('Önce Jellyfin sunucu adresini ve kullanıcı kimliğini gir.', 'Enter the Jellyfin server address and user ID first.'),
};

// Kaynağa özgü ortak gerekçeler (genel bakış gibi kartın dışında gösterilirken). Kartlar kendi daha ayrıntılı
// metinlerini `reasonText(code, tablo)` ile önce kullanır.
const SOURCE_NAMES = { lastfm: 'Last.fm', listenbrainz: 'ListenBrainz', maloja: 'Maloja', koito: 'Koito', trakt: 'Trakt', jellyfin: 'Jellyfin', steam: 'Steam', hardcover: 'Hardcover' };
const SOURCE_SUFFIXES = {
  unavailable: name => L(`${name}’e şu anda ulaşılamıyor.`, `Can’t reach ${name} right now.`),
  rate_limited: name => L(`${name} istek sınırına ulaşıldı; otomatik beklenecek.`, `${name} rate limit reached; it will wait automatically.`),
  http_error: name => L(`${name} isteği kabul etmedi.`, `${name} didn’t accept the request.`),
  invalid_response: name => L(`${name} yanıtı işlenemedi.`, `The ${name} response couldn’t be processed.`),
  invalid_key: name => L(`${name} API anahtarı geçersiz; yeni bir anahtar kaydet.`, `The ${name} API key is invalid; save a new key.`),
  invalid_token: name => L(`${name} token’ı geçersiz; yeni bir token kaydet.`, `The ${name} token is invalid; save a new token.`),
  key_missing: name => L(`${name} için API anahtarını kaydet.`, `Save the API key for ${name}.`),
  credentials_missing: name => L(`${name} için gerekli bilgileri gir.`, `Enter the details ${name} needs.`),
  settings_required: name => L(`${name} için gerekli ayarı gir.`, `Enter the setting ${name} needs.`),
  auth_required: name => L(`${name} hesabını bağla ya da anahtarı gir.`, `Connect your ${name} account or enter the key.`),
  token_expired: name => L(`${name} oturumu sona erdi; yeniden bağlan.`, `The ${name} session has ended; reconnect.`),
  user_not_found: name => L(`${name} kullanıcısı bulunamadı; kullanıcı adını kontrol et.`, `${name} user not found; check the username.`),
  username_required: name => L(`${name} kullanıcı adını gir.`, `Enter your ${name} username.`),
  profile_private: name => L(`${name} profili gizli; herkese açık yap.`, `The ${name} profile is private; make it public.`),
  api_error: name => name === 'Last.fm' ? L('Last.fm isteği tamamlayamadı. 1 Aralık 2026’dan beri Last.fm Pro gerekir; ücretsiz seçenek: ListenBrainz.', 'Last.fm couldn’t complete the request. Since 1 December 2026 Last.fm Pro is required; the free option is ListenBrainz.') : L(`${name} isteği tamamlayamadı.`, `${name} couldn’t complete the request.`),
};
for (const [source, name] of Object.entries(SOURCE_NAMES)) {
  for (const [suffix, make] of Object.entries(SOURCE_SUFFIXES)) statusReasons[`${source}_${suffix}`] = make(name);
}

const generic = () => L('Kaynak durumu kontrol edilemedi. Daha sonra yeniden dene.', 'Couldn’t check the source status. Try again later.');
const own = (table, code) => typeof code === 'string' && code in table ? table[code] : null;

/** Sunucunun `reason` kodunun (400 FIELD_INVALID) metni; bilinmiyorsa `null`. */
export const fieldReasonText = code => own(fieldReasons, code);

/** Bilinen bir kodun metni (kartın `extra` tablosu önce); bilinmiyorsa `null` — çağıran kendi cümlesini seçer. */
export const knownReason = (code, extra = null) => (extra ? own(extra, code) : null) ?? own(statusReasons, code) ?? own(fieldReasons, code);

/**
 * Makine kodunu kullanıcı metnine çevirir. Önce `extra` tablosuna (kartın kendi tablosu), sonra
 * ortak tablolara bakar; bilinmeyen kodda ham kodu ASLA göstermez, genel bir cümle döner.
 */
export function reasonText(code, extra = null) {
  return knownReason(code, extra) ?? generic();
}
