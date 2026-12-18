// Hata koduna göre sade Türkçe/İngilizce açıklama. Kodlar `spec/openapi/error-codes.json`'daki kararlı makine kodlarıdır;
// tablodaki her anahtarın orada bulunduğunu `errorText.test.ts` denetler. Sunucunun `detail` metni burada kullanılmaz
// (sır ya da ayrıntı taşıyabilir); bilinmeyen kod `null` döner ve çağıran HTTP durumuna göre metne düşer.
import { L } from '../lib/i18n';

const TEXTS: Record<string, () => string> = {
  SETUP_REQUIRED: () => L('kapi henüz kurulmadı. Kurulum penceresini açıp kasayı oluştur.', 'kapi is not set up yet. Open the setup window and create the vault.'),
  SETUP_CODE_WRONG: () => L('Kurulum kodu yanlış. Kodu terminaldeki ya da günlükteki haliyle yeniden gir; art arda yanlış denemeler bekletilir.', 'The setup code is wrong. Enter it again exactly as shown; repeated wrong tries are slowed down.'),
  SETUP_CODE_VOID: () => L('Çok fazla yanlış deneme yapıldı, kurulum kodu iptal edildi. kapi’yi yeniden başlatıp yeni kodu kullan.', 'Too many wrong tries; the setup code was cancelled. Restart kapi and use the new code.'),
  SETUP_INSECURE_TRANSPORT: () => L('Kurulum, güvenli olmayan bir bağlantı üzerinden yapılamaz. Adresi https ile ya da bu bilgisayardan (127.0.0.1) aç.', 'Setup cannot be done over an insecure connection. Open it with https or from this computer (127.0.0.1).'),
  ACCOUNT_INPUT: () => L('Parola ya da kurtarma anahtarı alanı geçersiz. Boş bırakmadığından emin ol.', 'The password or recovery key field is not valid. Make sure it is not empty.'),
  VAULT_KEYFILE_OLD: () => L('Bu kasa eski bir kapi sürümüyle oluşturulmuş; bu sürüm açamıyor. Parolan doğru olabilir.', 'This vault was created by an older kapi version and this version can’t open it. Your password may be correct.'),
  VAULT_OPEN_FAILED: () => L('Kasa açılamadı; sorun parolada değil. Sunucu kayıtlarına bak.', 'The vault couldn’t be opened; it’s not a password problem. Check the server logs.'),
  LOCKED: () => L('Kasa kilitli. Parolanı girerek aç.', 'The vault is locked. Enter your password to open it.'),
  PANEL_GRANT_INVALID: () => L('Bu bilgisayarın VDS paneli için kayıtlı girişi geçersiz ya da iptal edilmiş. Panele parolayla gir; tek tık girişi yeniden kurulabilir.', 'This computer’s saved sign-in for your server’s panel is invalid or revoked. Sign in with your password; one-click sign-in can be set up again.'),
  PANEL_GRANT_KEYRING_UNAVAILABLE: () => L('Anahtar zinciri kullanılamıyor, bu yüzden tek tık girişi yapılamıyor. Panele parolayla gir.', 'The keyring is not available, so one-click sign-in cannot be used. Sign in to the panel with your password.'),
  PANEL_GRANT_NO_VDS: () => L('Bu bilgisayar bir VDS’ye bağlı değil, açılacak VDS paneli yok.', 'This computer is not connected to your server, so there is no server panel to open.'),
  PANEL_GRANT_UNSUPPORTED: () => L('VDS’in sürümü eski; tek tık girişini bilmiyor. Panele parolayla gir ya da VDS’yi güncelle.', 'Your server is an older version and does not support one-click sign-in. Sign in with your password or update your server.'),
  NO_PANEL_GRANT: () => L('Bu bilgisayarda VDS paneli için kayıtlı bir giriş yok; panel açılınca parola istenir.', 'There is no saved sign-in for your server’s panel on this computer; the panel will ask for your password.'),
  COPY_ACTIVE: () => L('Okuma biçimi “tam kopya” iken bu bilgisayardaki kopya silinemez, hemen yeniden iner. Önce “önbellek” biçimine geç.', 'The copy on this computer cannot be deleted while the read mode is “full copy”; it would download again at once. Switch to “cache” first.'),
  COPY_FOLDER: () => L('Senkron klasörü ayarlı olduğundan diğer cihazların verisi burada kopya değil, klasörün parçası. Bu işlem onu silmez.', 'With a sync folder set, the other devices’ data is part of the folder, not a copy. This action does not delete it.'),
  COPY_SERVER: () => L('VDS’te tutulan veri kopya değil, grubun verisidir; burada silinemez.', 'Data held on your server is the group’s data, not a copy; it cannot be deleted here.'),
  SOURCE_SUSPENDED: () => L('Toplama duraklatıldı. Devam ettirince bu kaynak yeniden çalışır.', 'Collection is paused. This source works again once you resume.'),
  DEVICE_REVOKED: () => L('Bu cihazın grup erişimi iptal edilmiş. Gerekirse gruba yeniden katıl.', 'This device’s access to the group was revoked. Join the group again if needed.'),
  DEVICE_LEFT: () => L('Bu cihaz gruptan ayrılmış; yeniden katılmadan senkron çalışmaz.', 'This device left the group; sync does not work until it joins again.'),
  DEVICE_UNKNOWN: () => L('Bu cihaz grupta tanınmıyor. Gruba yeniden katılman gerekebilir.', 'This device is not known in the group. You may need to join the group again.'),
  TRAKT_INVALID_CLIENT: () => L('Trakt bu Client ID’yi kabul etmedi. Trakt’ta oluşturduğun uygulamanın Client ID değerini yeniden kopyala.', 'Trakt did not accept this Client ID. Copy the Client ID of your Trakt app again.'),
  TRAKT_UNAVAILABLE: () => L('Trakt’a şu an ulaşılamıyor. Biraz sonra yeniden dene.', 'Trakt cannot be reached right now. Try again in a moment.'),
  TRAKT_RATE_LIMITED: () => L('Trakt çok fazla istek aldığını söylüyor. Birkaç dakika bekleyip yeniden dene.', 'Trakt says it got too many requests. Wait a few minutes and try again.'),
  TRAKT_AUTH_DENIED: () => L('Trakt onayı reddetti ya da onay başka bir hesapla verildi. Kodu uygulamayı oluşturduğun hesapla gir.', 'Trakt rejected the approval, or it was given with another account. Enter the code with the account that created the app.'),
  TRAKT_AUTH_REQUIRED: () => L('Trakt hesabın henüz bağlı değil; bağlantıyı tamamla.', 'Your Trakt account is not connected yet; finish connecting it.'),
  TRAKT_TOKEN_EXPIRED: () => L('Trakt oturumu sona erdi; hesabı yeniden bağla.', 'The Trakt session ended; connect the account again.'),
  SYNC_AUTH: () => L('Senkron kimlik doğrulaması başarısız: cihaz tanınmıyor ya da saatler birbirinden çok farklı. Cihazın saatini kontrol et.', 'Sync authentication failed: the device is not recognised or the clocks differ too much. Check the device clock.'),
  SYNC_BUSY: () => L('Senkron alıcısı şu an meşgul; biraz sonra yeniden denenir.', 'The sync receiver is busy; it will be retried shortly.'),
  SYNC_FAILED: () => L('Senkron tamamlanamadı. Biraz sonra yeniden dene.', 'Sync could not finish. Try again in a moment.'),
  SYNC_FOLDER: () => L('Bu klasör senkron için kabul edilmedi. Başka bir klasör seç.', 'This folder was not accepted for sync. Pick another folder.'),
  SYNC_FOLDER_MISSING: () => L('Senkron klasörü bulunamadı; klasörün (ya da diskin) bağlı olduğundan emin ol.', 'The sync folder was not found; make sure the folder (or drive) is connected.'),
  SYNC_INPUT: () => L('Senkron için girilen bilgi geçersiz. Alanları kontrol et.', 'The information given for sync is not valid. Check the fields.'),
  SYNC_LOCKED: () => L('Kasa kilitli olduğundan senkron bekliyor. Kasayı açınca devam eder.', 'Sync is waiting because the vault is locked. It continues once you unlock.'),
  SYNC_NOT_ENABLED: () => L('Bu sunucuda senkron açık değil.', 'Sync is not turned on on this server.'),
  SYNC_OFF: () => L('Senkron kapalı. Kullanmak için önce aç.', 'Sync is off. Turn it on first.'),
  SYNC_PUSH_SERVER: () => L('VDS hedefi için sunucu cihaz belirlenemedi; grupta tam bir etkin sunucu olduğundan emin ol.', 'The server device for the connection to your server could not be determined; make sure the group has exactly one active server.'),
  SYNC_PUSH_URL: () => L('VDS adresi kabul edilmedi. Yalnız https adresi, kullanıcı adı ve parametre olmadan yazılabilir.', 'Your server address was not accepted. Only a plain https address (no user name or parameters) can be used.'),
  SYNC_STORE: () => L('Senkron alıcısında depo hatası var; biraz sonra yeniden dene.', 'The sync receiver has a storage error; try again in a moment.'),
  UPDATE_DISABLED: () => L('Otomatik güncelleme denetimi kapalı. Yönetim panelinde “Güncelleme” sayfasından açabilirsin.', 'The automatic update check is off. You can turn it on in the admin panel under “Updates”.'),
  PAIR_ALREADY_GROUPED: () => L('Bu cihaz zaten bir grupta.', 'This device is already in a group.'),
  PAIR_CHECKSUM: () => L('Eşleşme kodunda yazım hatası var; kodu yeniden, dikkatle gir.', 'The pairing code has a typo; enter it again carefully.'),
  PAIR_CONTROL_FORK: () => L('Grup kayıtları birbiriyle çelişiyor; eşleşme güvenli biçimde sürdürülemiyor.', 'The group records conflict with each other; pairing cannot continue safely.'),
  PAIR_DEVICE_EXISTS: () => L('Bu cihaz grupta zaten kayıtlı.', 'This device is already registered in the group.'),
  PAIR_EXPIRED: () => L('Eşleşme kodunun süresi dolmuş. Yeni bir kod üret.', 'The pairing code has expired. Create a new one.'),
  PAIR_FINGERPRINT: () => L('Parmak izi uyuşmuyor. İki cihazda da aynı parmak izini gördüğünden emin ol.', 'The fingerprint does not match. Make sure both devices show the same fingerprint.'),
  PAIR_FORMAT: () => L('Eşleşme kodunun biçimi geçersiz; kodu eksiksiz yapıştır.', 'The pairing code format is not valid; paste the whole code.'),
  PAIR_KEY: () => L('Eşleşme anahtarı geçersiz. Eşleşmeyi baştan başlat.', 'The pairing key is not valid. Start pairing again.'),
  PAIR_KEY_CONFLICT: () => L('Eşleşme anahtarı başka bir kayıtla çakışıyor. Eşleşmeyi baştan başlat.', 'The pairing key conflicts with another record. Start pairing again.'),
  PAIR_LIMIT: () => L('Gruptaki cihaz sınırına ulaşıldı.', 'The device limit of the group has been reached.'),
  PAIR_LIVE_EXISTS: () => L('Zaten sürmekte olan bir eşleşme var. Onu bitir ya da iptal et.', 'A pairing is already in progress. Finish or cancel it.'),
  PAIR_MISMATCH: () => L('Eşleşme bilgileri iki cihazda tutmuyor. Eşleşmeyi baştan başlat.', 'The pairing details do not match on the two devices. Start pairing again.'),
  PAIR_NOT_ACTIVE: () => L('Bu eşleşme artık geçerli değil. Yeni bir eşleşme başlat.', 'This pairing is no longer valid. Start a new one.'),
  PAIR_NOT_OWNER: () => L('Bunu yalnız grubun sahibi yapabilir.', 'Only the group owner can do this.'),
  PAIR_NO_JOIN: () => L('Katılma isteği bulunamadı. Diğer cihazda yeniden iste.', 'No join request was found. Ask again on the other device.'),
  PAIR_NO_KEY: () => L('Eşleşme anahtarı bulunamadı. Eşleşmeyi baştan başlat.', 'The pairing key was not found. Start pairing again.'),
  PAIR_PHASE: () => L('Eşleşme bu adımda yapılamaz; sırayla ilerle.', 'Pairing cannot do this at this step; go in order.'),
  PAIR_REJECTED: () => L('VDS sahibi bu bilgisayarın katılmasını reddetti.', 'The owner of your server rejected this computer’s request to join.'),
  PAIR_REPLAY: () => L('Bu eşleşme isteği daha önce kullanılmış. Yeni bir istek başlat.', 'This pairing request was already used. Start a new one.'),
  PAIR_SIGNATURE: () => L('Eşleşme imzası doğrulanamadı. Eşleşmeyi baştan başlat.', 'The pairing signature could not be verified. Start pairing again.'),
  PAIR_STALE: () => L('Eşleşme bilgisi eskimiş. Yeni bir eşleşme başlat.', 'The pairing information is out of date. Start a new pairing.'),
  PAIR_STATE: () => L('Eşleşmenin durumu beklenenle uyuşmuyor. Sayfayı yenileyip yeniden dene.', 'The pairing state is not what was expected. Refresh and try again.'),
  PAIR_UPGRADE_REQUIRED: () => L('Diğer cihaz eski sürümde; önce onu güncelle.', 'The other device is on an older version; update it first.'),
  UPGRADE_REQUIRED: () => L('Bu cihaz ya da diğeri eski biçimde; ikisini de güncelle.', 'This device or the other one uses an older format; update both.'),
  PAIR_UNKNOWN: () => L('Bu eşleşme isteği bilinmiyor ya da kaldırılmış.', 'This pairing request is unknown or was removed.'),
};

/** Kod tablodaysa açıklama, değilse `null` (çağıran HTTP durumuna göre metne düşer). */
export function codeText(code: string | null | undefined): string | null {
  if (!code) return null;
  const fn = TEXTS[code];
  return fn ? fn() : null;
}

/** Test için: tablodaki kodlar. */
export const KNOWN_ERROR_CODES: readonly string[] = Object.keys(TEXTS);

/** `/public/usage` bağlamı (site kartı, kullanım): 422 `VALIDATION` aralık bütçesi, 400 `QUERY_INVALID` + `group=hour`
 * anonim saatlik 31 gün sınırı. Başka bağlamda genel metin kalır; eşleşmezse `null`. */
export function publicUsageText(status: number, code: string | null | undefined, group?: string | null): string | null {
  if (status === 422 && code === 'VALIDATION') return L('İstenen aralık çok büyük, daha kısa bir aralık seç.', 'The requested range is too large; pick a shorter range.');
  if (status === 400 && code === 'QUERY_INVALID' && group === 'hour') return L('Saatlik döküm en çok 31 gün için.', 'The hourly breakdown is limited to 31 days.');
  return null;
}
