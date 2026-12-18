// Masaüstü ilk açılış sihirbazının uçları (7.4a, docs/ILK-ACILIS.md §11, API-SOZLESMESI §5.14).
// Gövde/yanıt biçimleri spec/openapi/kapi.json'dan elle yazıldı. Hepsi kurulum oturumuyla (çerez + CSRF) gider; 401'de
// giriş sayfasına yönlenmez (`keep401`), çünkü kurulum oturumu yokken ya da parola yanlışken oradaki sayfa işe yaramaz.
import { getJson, writeJson, type RequestOptions } from './client';
import type { Timestamp } from './types';

type Sig = { signal?: AbortSignal };
const o = (s: Sig): RequestOptions => ({ signal: s.signal, keep401: true });

export type SetupStage = 'fresh' | 'resume' | 'wizard';

/** `GET /v1/setup` (kimliksiz). Sihirbaz çalışmıyorsa `404`. */
export interface SetupStatus { setup_required: true; code_active: boolean; mode?: 'app'; stage?: SetupStage }

/** Sunucunun bildiği adımlar (`PUT /v1/setup/wizard {step}`; ekran sırası). */
export const WIZARD_STEPS = ['welcome', 'environment', 'password', 'recovery', 'device_key', 'sources', 'checks', 'finish'] as const;
export type WizardStepName = (typeof WIZARD_STEPS)[number];
export type SkippableStep = 'device_key' | 'sources' | 'checks';

export interface WizardState { step: WizardStepName; recovery_ack: boolean; skipped: SkippableStep[] }
export interface SetupEnvironment {
  keyring: { available: boolean };
  systemd_user: { available: boolean };
  activitywatch: { installed_hint: boolean };
  superproductivity: { installed_hint: boolean };
}

export const getSetupStatus = (s: Sig = {}) => getJson<SetupStatus>('/v1/setup', o(s));
export const getSetupEnvironment = (s: Sig = {}) => getJson<SetupEnvironment>('/v1/setup/environment', o(s));
export const getWizard = (s: Sig = {}) => getJson<WizardState>('/v1/setup/wizard', o(s));
export const putWizard = (body: { step?: WizardStepName; recovery_ack?: true; skipped?: SkippableStep[] }, s: Sig = {}) =>
  writeJson<WizardState>('PUT', '/v1/setup/wizard', { ...o(s), body });

/** Kasayı oluşturur ve açık bırakır. Kurtarma anahtarı yalnız bu yanıtta döner. */
export const createVault = (body: { password: string; device_name?: string; timezone?: string }, s: Sig = {}) =>
  writeJson<{ recovery_key: string }>('POST', '/v1/setup', { ...o(s), body });
/** Yarım kalan kurulumun kasasını açar. `recovery_key` yalnız eskisi hiç onaylanmadıysa (yenisi) gelir. */
export const resumeVault = (password: string, s: Sig = {}) =>
  writeJson<{ recovery_key: string | null }>('POST', '/v1/setup/resume', { ...o(s), body: { password }, noRetry429: true });
/** Onaylanmamış anahtarı yeniler (pencere kapanıp çekirdek yaşıyorsa; parola bellekte değildir). */
export const rotateRecoveryKey = (password: string, s: Sig = {}) =>
  writeJson<{ recovery_key: string }>('POST', '/v1/account/recovery-key', { ...o(s), body: { password }, noRetry429: true });
export const enrollDeviceKey = (s: Sig = {}) => writeJson<{ enrolled: true }>('POST', '/v1/setup/device-key', o(s));
export const finishSetup = (body: { ack_no_device_key?: boolean } = {}, s: Sig = {}) =>
  writeJson<{ finished: true; device_key: boolean }>('POST', '/v1/setup/finish', { ...o(s), body });

// ---- Kaynak, medya, cihaz, ayar uçları (kurulum oturumuna açık dar küme: webapp::setup_allowed) -----------------

export type SourceState = 'off' | 'ok' | 'degraded' | 'unreachable' | 'error';
export interface SourceStatus { enabled: boolean; name: string; state: SourceState; reason?: string | null; last_sync?: Timestamp | null }
export interface SourceListItem { enabled: boolean; name: string; status: SourceStatus; server_role_disabled?: boolean; synced?: boolean }
export interface SourceDetail { settings: Record<string, unknown>; status: SourceStatus; server_role_disabled?: boolean; synced?: boolean }
/** `POST /v1/sources/{name}/test`: her zaman 200; ortak alanlar dışında kaynağa göre ek alanlar gelir. */
export interface SourceTestResult {
  ok: boolean;
  reason: string | null;
  watchers?: Record<string, boolean>;
  has_history?: boolean;
  latest_at?: Timestamp | null;
  now_playing?: boolean;
  game_count?: number | null;
  library_visible?: boolean;
  client_ok?: boolean;
  connected?: boolean;
  connected_ok?: boolean;
  secret_checked?: boolean;
}
export interface TraktDeviceCode { expires_in: number; user_code: string; verification_url: string }
export interface TraktAuthState { reason: string | null; state: 'none' | 'pending' | 'connected' | 'expired' }
export interface MediaConfig {
  artist_image_supported: boolean;
  auto_enabled: boolean;
  default_user_agent: string;
  music_enabled: boolean;
  tmdb_enabled: boolean;
  tmdb_token_set: boolean;
  user_agent: string;
}
export interface MediaConfigBody { auto_enabled?: boolean; music_enabled?: boolean; tmdb_enabled?: boolean; tmdb_token?: string | null; user_agent?: string }

export const listSources = (s: Sig = {}) => getJson<SourceListItem[]>('/v1/sources', o(s));
export const putSource = (name: string, body: Record<string, unknown>, s: Sig = {}) =>
  writeJson<SourceDetail>('PUT', `/v1/sources/${encodeURIComponent(name)}`, { ...o(s), body });
/** Aday alanlarla (kaydetmeden) ya da gövdesiz (kayıtlı ayarlarla) bağlantı testi. */
export const testSource = (name: string, body?: Record<string, unknown>, s: Sig = {}) =>
  writeJson<SourceTestResult>('POST', `/v1/sources/${encodeURIComponent(name)}/test`, { ...o(s), body, noRetry429: true });
export const startTraktAuth = (s: Sig = {}) => writeJson<TraktDeviceCode>('POST', '/v1/sources/trakt/auth', o(s));
export const getTraktAuth = (s: Sig = {}) => getJson<TraktAuthState>('/v1/sources/trakt/auth', o(s));
export const getMediaConfig = (s: Sig = {}) => getJson<MediaConfig>('/v1/media/config', o(s));
export const putMediaConfig = (body: MediaConfigBody, s: Sig = {}) => writeJson<MediaConfig>('PUT', '/v1/media/config', { ...o(s), body });
export const testTmdb = (s: Sig = {}) => writeJson<{ ok: boolean; reason?: string }>('POST', '/v1/media/tmdb/test', { ...o(s), noRetry429: true });

// ---- 7.4d onarım: kasası olup cihaz anahtarı kayıtsız masaüstü (yönetim oturumu ister: panel girişi) ------------------

export interface DeviceKeyStatus { enrolled: boolean; keyring_available: boolean }
export const getDeviceKey = (s: Sig = {}) => getJson<DeviceKeyStatus>('/v1/device/key', { signal: s.signal });
export const repairDeviceKey = (s: Sig = {}) => writeJson<{ enrolled: true }>('POST', '/v1/device/key', { signal: s.signal });
/** Kilitli çekirdeği parolayla açar ve yönetim (owner) oturumu verir (204). Yanlış parola 401 (giriş sayfasına yönlenmez). */
export const panelLogin = (password: string, s: Sig = {}) =>
  writeJson<void>('POST', '/v1/panel/login', { signal: s.signal, keep401: true, noRetry429: true, body: { password } });

// ---- 7.6 "Bu bilgisayarı bağla" (B): VDS'ye katılma. Sahip (VDS) onayı VDS panelinde yapılır; mesajlar elle taşınır. -------

/** `GET /v1/vds` (spec: VdsStatus). `origin` yalnız https hedefte dolu; kabuk VDS penceresini buna kilitler. */
export interface VdsStatus {
  mode: 'local' | 'pairing' | 'vds';
  origin: string | null;
  server_device_id: string | null;
  server_status: string | null;
  acked_through: number | null;
  push_error: string | null;
  joining: 'requested' | 'confirmed' | null;
  /** K31: kayıtlı okuma biçimi (yoksa `cache`). */
  read_mode: ReadMode;
  /** Yalnız `mode=vds` ve `read_mode=cache` iken true: okumalar VDS üzerinden gider (yanıtlarda `X-Kapi-Source`). `full` iken false. */
  reads_from_vds: boolean;
  /** K31 tam kopya durumu; her zaman var (`cache` kipinde ya da hedefsiz `active=false`). */
  copy: VdsCopyStatus;
  /** K36: bu bilgisayar bu VDS için anahtar zincirinde tek tık panel girişi tutuyor mu (eski çekirdekte yok). */
  panel_grant?: boolean;
}
export interface VdsCopyStatus {
  active: boolean;
  last_attempt_at: number | null;
  last_ok_at: number | null;
  /** Son turun sabit kodu (`COPY_*`) ya da null. */
  error: string | null;
  imported_total: number;
  /** VDS yazarının bu kasadaki konumu. */
  through: number;
}
/** K31: `cache` = VDS'ye sor, son sonucu şifreli sakla, çevrimdışıyken eskimiş diye göster (varsayılan); `full` = tüm veri bu bilgisayara iner. */
export type ReadMode = 'cache' | 'full';
export interface JoinStarted { request: string; owner_fingerprint: string; sign_fingerprint: string; kx_fingerprint: string; folder: string | null; /** K59: `connect` ile başlatıldı, istek VDS'ye kendiliğinden gitti. */ auto?: boolean }
export interface PushTarget { url: string; server_device_id: string; server_status: string | null; acked_through: number }

/** K47: VDS'nin (sunucu rolü) sakladığı diğer cihaz paketleri ve disk durumu (spec: SyncRelay). Yalnız sunucu rolünde gelir. */
export interface SyncRelay { packets: number; bytes: number; disk_free_bytes: number | null; disk_total_bytes: number | null; near_full: boolean }
/** `GET /v1/sync/status` içinden yalnız `relay` (yoksa `null`); yönetim yetkisi yoksa hata atar, çağıran yok sayar. */
export const getSyncRelay = async (s: Sig = {}): Promise<SyncRelay | null> => (await getJson<{ relay?: SyncRelay }>('/v1/sync/status', o(s))).relay ?? null;
export const getVds = (s: Sig = {}) => getJson<VdsStatus>('/v1/vds', o(s));
/** K31: okuma biçimi. Okumak `read` yeter; yazmak sahip (admin) ya da kurulum oturumu ister (parolasız yerel oturum yazamaz: PASSWORD_REQUIRED). */
export const getVdsReadMode = (s: Sig = {}) => getJson<{ read_mode: ReadMode }>('/v1/vds/read-mode', o(s));
/** `full`'a geçmek VDS'den tutulan kopyaları siler. */
export const setVdsReadMode = (read_mode: ReadMode, s: Sig = {}) =>
  writeJson<{ read_mode: ReadMode }>('PUT', '/v1/vds/read-mode', { ...o(s), body: { read_mode } });
/** 1/3: VDS panelindeki daveti ve sahibin parmak izini yapıştır; klasör verilmez (B). */
export const joinVds = (body: { invite: string; fingerprint: string; name?: string }, s: Sig = {}) =>
  writeJson<JoinStarted>('POST', '/v1/sync/join', { ...o(s), body, noRetry429: true });
/** K59 (§5.7a): tek bağlantı kodu (`kapi-connect-v1:…`); istek VDS'ye kendiliğinden gider. Ulaşılamazsa 503 `VDS_UNAVAILABLE`, bayat kod 409 `PAIR_UNKNOWN`. */
export const joinVdsConnect = (connect: string, name?: string, s: Sig = {}) =>
  writeJson<JoinStarted>('POST', '/v1/sync/join', { ...o(s), body: name ? { connect, name } : { connect }, noRetry429: true });
/** K59: `POST /v1/sync/join-step` yanıtı. `failed` bekleyen katılımı bitirir. */
export type JoinStepResult =
  | { state: 'waiting' }
  | { state: 'done'; head_revision?: number; key_epoch?: number; reconciled_sources?: string[]; push?: PushTarget | null }
  | { state: 'failed'; code?: string };
/** K59: birkaç saniyede bir çağrılır (gövde yok). Ağ hatası 503 `VDS_UNAVAILABLE` (yerel durum değişmez), bekleyen otomatik katılım yoksa 404. */
export const stepVdsJoin = (s: Sig = {}) =>
  writeJson<JoinStepResult>('POST', '/v1/sync/join-step', { ...o(s), noRetry429: true });
/** 2/3: VDS'nin `approve` çıktısı (teklif). */
export const confirmVdsJoin = (offer: string, s: Sig = {}) =>
  writeJson<{ confirm: string }>('POST', '/v1/sync/join-confirm', { ...o(s), body: { offer } });
/** 3/3: VDS'nin `finalize` çıktısı (tamamlama). */
export const finishVdsJoin = (complete: string, s: Sig = {}) =>
  writeJson<{ head_revision: number; key_epoch: number; reconciled_sources: unknown }>('POST', '/v1/sync/join-finish', { ...o(s), body: { complete } });
/** Katılımdan sonra: `https://` adresi (yol/kullanıcı bilgisi/sorgu yok). */
export const setVdsTarget = (url: string, server_device_id?: string, s: Sig = {}) =>
  writeJson<PushTarget>('PUT', '/v1/sync/push-target', { ...o(s), body: server_device_id ? { url, server_device_id } : { url } });
/** `DELETE /v1/vds/copy` (K37): silinenlerin sayıları. */
export interface VdsCopyRemoved { events_removed: number; usage_removed: number; snapshots_removed: number; authors_reset: number }
/**
 * Bu bilgisayara indirilmiş VDS kopyasını siler. Yalnız `read_mode=cache` iken; yönetim yetkisi ister (parolasız yerel oturum
 * `PASSWORD_REQUIRED`). `409 COPY_ACTIVE|COPY_FOLDER|COPY_SERVER`.
 */
export const deleteVdsCopy = (s: Sig = {}) => writeJson<VdsCopyRemoved>('DELETE', '/v1/vds/copy', o(s));
