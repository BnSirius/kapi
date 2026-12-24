// Sihirbazın saf yardımcıları: kurtarma anahtarı onayı, hata metinleri, kaynak kataloğu doğrulamaları. Yapay veri.
import { afterEach, describe, expect, it } from 'vitest';
import specSource from '../../../../spec/openapi/kapi.json?raw';
import { ApiError } from '../../api/errors';
import { setLang } from '../../lib/i18n';
import { describeSetupError, isKeyringError, isSessionLost, isStageError, isWizardGone } from './errors';
import { MIN_PASSWORD } from './passwordPolicy';
import { CONFIRM_CHARS, confirmsKey } from './recovery';
import { fieldErrors, saveBody, sourceCatalog, testBody } from './sourceCatalog';
import { reasonText, testText } from './sourceText';
import { deriveWizardResume, screenForWizard, trackOf } from './useSetupState';

afterEach(() => setLang('tr'));
const err = (status: number, code = '', retry: number | null = null) => new ApiError(status, { code, detail: 'sunucu metni: GIZLI' }, retry);
const KEY = 'KDTQ-7H2M-WX4P-9RJN-C6VB-ZY3E-5AFG';

describe('kurtarma anahtarı onayı', () => {
  it('son 6 karakter tire dahil, ekranda göründüğü gibi; büyük/küçük harf önemsiz', () => {
    expect(CONFIRM_CHARS).toBe(6);
    expect(confirmsKey(KEY, 'E-5AFG')).toBe(true);
    expect(confirmsKey(KEY, 'e-5afg')).toBe(true);
    expect(confirmsKey(KEY, ' E-5AFG ')).toBe(true);
    expect(confirmsKey(KEY, 'E\u20135AFG')).toBe(true);
  });
  it('tiresiz, eksik, fazla, yanlış ya da anahtarın başı reddedilir', () => {
    expect(confirmsKey(KEY, 'ZY3E5AFG'.slice(2))).toBe(false); // 3E5AFG: tire yok
    expect(confirmsKey(KEY, '3E-5AFG')).toBe(false);
    expect(confirmsKey(KEY, '-5AFG')).toBe(false);
    expect(confirmsKey(KEY, 'E-5AFH')).toBe(false);
    expect(confirmsKey(KEY, 'KDTQ-7')).toBe(false);
    expect(confirmsKey(KEY, 'E 5AFG')).toBe(false);
    expect(confirmsKey(KEY, '')).toBe(false);
    expect(confirmsKey('AB', 'AB')).toBe(false);
  });
});

describe('hata metinleri', () => {
  it('anahtar zinciri hataları Türkçe ve İngilizce anlatılır; sunucu metni gösterilmez', () => {
    expect(describeSetupError(err(409, 'SETUP_KEYRING_UNAVAILABLE'))).toMatch(/Anahtar zinciri bulunamadı.*her açılışta parola/);
    expect(describeSetupError(err(504, 'SETUP_KEYRING_TIMEOUT'))).toMatch(/yanıt vermedi.*Kilidini aç/);
    expect(describeSetupError(err(409, 'DEVICE_KEYRING_UNAVAILABLE'))).toMatch(/Anahtar zinciri bulunamadı/);
    setLang('en');
    expect(describeSetupError(err(409, 'SETUP_KEYRING_UNAVAILABLE'))).toMatch(/keyring was not found.*password every time/);
    expect(describeSetupError(err(504, 'SETUP_KEYRING_TIMEOUT'))).toMatch(/did not answer/);
    expect(describeSetupError(err(409, 'SETUP_NEEDS_DEVICE_KEY_ACK'))).toMatch(/confirm/);
  });
  it('diğer kodlar', () => {
    expect(describeSetupError(err(409, 'SETUP_NEEDS_DEVICE_KEY_ACK'))).toMatch(/onaylaman/);
    expect(describeSetupError(err(400, 'ACCOUNT_PASSWORD_SHORT'))).toMatch(new RegExp(`${MIN_PASSWORD} karakter`));
    expect(describeSetupError(err(400, 'TIMEZONE_INVALID'))).toMatch(/saat dilimi/);
    expect(describeSetupError(err(409, 'SETUP_FAILED'))).toMatch(/başka yoldan/);
    expect(describeSetupError(err(500, 'SETUP_FAILED'))).toMatch(/izinlerini/);
    expect(describeSetupError(err(429, 'RATE_LIMITED', 7))).toMatch(/7 sn/);
    expect(describeSetupError(err(0, 'NETWORK'))).toMatch(/ulaşılamadı/);
    expect(describeSetupError(err(404, 'NOT_FOUND'))).toMatch(/bitmiş/);
    expect(describeSetupError(err(401, 'UNAUTHORIZED'), { action: 'resume' })).toBe('Parola yanlış.');
    expect(describeSetupError(err(401, 'UNAUTHORIZED'))).toMatch(/oturumu sona erdi/);
    expect(describeSetupError(err(409, 'VAULT_KEYFILE_OLD'), { action: 'resume' })).toMatch(/eski bir kapi sürümüyle.*Parolan doğru olabilir\./);
    expect(describeSetupError(err(503, 'VAULT_OPEN_FAILED'), { action: 'resume' })).toBe('Kasa açılamadı; sorun parolada değil. Sunucu kayıtlarına bak.');
    expect(describeSetupError(err(503, 'VAULT_OPEN_FAILED'), { action: 'panel-login' })).toMatch(/parolada değil/);
    expect(describeSetupError(err(403, 'PASSWORD_REQUIRED'))).toMatch(/oturumu geçerli değil/);
    expect(describeSetupError(new Error('x'))).toMatch(/Beklenmeyen/);
    for (const e of [err(409, 'SETUP_KEYRING_UNAVAILABLE'), err(500, 'X'), err(401, '')]) expect(describeSetupError(e)).not.toMatch(/GIZLI/);
  });
  it('sınıflandırıcılar', () => {
    expect(isSessionLost(err(401))).toBe(true);
    expect(isSessionLost(err(403, 'PASSWORD_REQUIRED'))).toBe(true);
    expect(isSessionLost(err(403, 'FORBIDDEN'))).toBe(false);
    expect(isWizardGone(err(404))).toBe(true);
    expect(isStageError(err(409, 'SETUP_STAGE'))).toBe(true);
    expect(isStageError(err(409, 'SETUP_FAILED'))).toBe(false);
    expect(isKeyringError(err(504, 'SETUP_KEYRING_TIMEOUT'))).toBe(true);
    expect(isKeyringError(err(409, 'SETUP_STAGE'))).toBe(false);
    expect(isKeyringError('x')).toBe(false);
  });
});

describe('parola politikası sözleşmesi', () => {
  it('MIN_PASSWORD OpenAPI şemalarındaki minLength ile eşleşir', () => {
    const spec = JSON.parse(specSource) as {
      components: {
        schemas: {
          SetupBody: { properties: { password: { minLength: number } } };
          PasswordChangeBody: { properties: { new: { minLength: number } } };
        };
      };
    };
    expect(MIN_PASSWORD).toBe(spec.components.schemas.SetupBody.properties.password.minLength);
    expect(MIN_PASSWORD).toBe(spec.components.schemas.PasswordChangeBody.properties.new.minLength);
  });
});

describe('adım makinesi yardımcıları', () => {
  const w = (step: Parameters<typeof screenForWizard>[0]['step'], ack = true) => ({ step, recovery_ack: ack, skipped: [] });
  it('onaysız anahtar yenilemeye, onaylıysa kaldığı adıma gider', () => {
    expect(screenForWizard(w('recovery', false))).toBe('renew');
    expect(screenForWizard(w('recovery'))).toBe('device_key');
    expect(screenForWizard(w('device_key'))).toBe('device_key');
    expect(screenForWizard(w('sources'))).toBe('sources');
    expect(screenForWizard(w('checks'))).toBe('sources');
    expect(screenForWizard(w('finish'))).toBe('finish');
  });
  it('gösterge adımı', () => {
    // Kilit/yenileme ekranlarında adım şeridi ("Adım n / 8") ve boş sol sütun yok.
    expect(trackOf('resume')).toBeNull();
    expect(trackOf('renew')).toBeNull();
    expect(trackOf('sources')).toBe('sources');
    expect(trackOf('done')).toBeNull();
    expect(trackOf('gone')).toBeNull();
  });
  it('deriveWizardResume VDS ve cihaz anahtarı bayraklarını tek kuraldan türetir', () => {
    expect(deriveWizardResume({ step: 'sources', recovery_ack: true, skipped: [] }, null)).toEqual({ screen: 'sources', vds: false, deviceKey: 'unknown' });
    expect(deriveWizardResume({ step: 'sources', recovery_ack: true, skipped: [] }, { mode: 'local' })).toEqual({ screen: 'sources', vds: false, deviceKey: 'unknown' });
    expect(deriveWizardResume({ step: 'sources', recovery_ack: true, skipped: ['device_key'] }, { mode: 'vds' })).toEqual({ screen: 'sources', vds: true, deviceKey: 'skipped' });
    expect(deriveWizardResume({ step: 'sources', recovery_ack: true, skipped: [] }, { mode: 'pairing' })).toEqual({ screen: 'vds', vds: true, deviceKey: 'unknown' });
    expect(deriveWizardResume({ step: 'finish', recovery_ack: true, skipped: [] }, { mode: 'pairing' })).toEqual({ screen: 'vds', vds: true, deviceKey: 'unknown' });
    expect(deriveWizardResume({ step: 'finish', recovery_ack: true, skipped: [] }, { mode: 'vds' })).toEqual({ screen: 'finish', vds: true, deviceKey: 'unknown' });
    expect(deriveWizardResume({ step: 'device_key', recovery_ack: true, skipped: [] }, { mode: 'pairing' })).toEqual({ screen: 'device_key', vds: false, deviceKey: 'unknown' });
  });
});

describe('kaynak kataloğu', () => {
  const by = (k: string) => sourceCatalog().find((d) => d.key === k)!;
  it('hepsi listelenir: müzik, izleme, oyun, kitap, kullanım, çalışma, TMDB', () => {
    expect(sourceCatalog().map((d) => d.key)).toEqual(['listenbrainz', 'maloja', 'koito', 'lastfm', 'trakt', 'steam', 'hardcover', 'activitywatch', 'superproductivity', 'tmdb']);
    expect(sourceCatalog().filter((d) => d.music).map((d) => d.key)).toEqual(['listenbrainz', 'maloja', 'koito', 'lastfm']);
  });
  it('alan doğrulama: zorunlu, biçim, isteğe bağlı boş', () => {
    expect(fieldErrors(by('lastfm'), {})).toEqual(['username', 'api_key']);
    expect(fieldErrors(by('lastfm'), { username: 'ornek', api_key: 'xyz' })).toEqual(['api_key']);
    expect(fieldErrors(by('lastfm'), { username: 'ornek', api_key: 'a'.repeat(32) })).toEqual([]);
    expect(fieldErrors(by('maloja'), { base_url: 'maloja.local' })).toEqual(['base_url']);
    expect(fieldErrors(by('listenbrainz'), { username: 'lb' })).toEqual([]);
    expect(fieldErrors(by('listenbrainz'), {})).toEqual(['username']);
    expect(fieldErrors(by('maloja'), { base_url: 'http://maloja.local:42010' })).toEqual([]);
    expect(fieldErrors(by('steam'), { api_key: 'a'.repeat(32), steamid64: '123' })).toEqual(['steamid64']);
    expect(fieldErrors(by('activitywatch'), {})).toEqual([]);
  });
  it('kayıt gövdesi: açar, dolu alanlar, geçmiş, müzik değiştirme bayrağı; boş alan gönderilmez', () => {
    const lf = by('lastfm');
    expect(saveBody(lf, { username: ' ornek ', api_key: '' }, lf.history![0], false)).toEqual({ enabled: true, username: 'ornek', backfill_on_first_enable: 'none' });
    expect(saveBody(lf, { username: 'o' }, lf.history![1], true)).toEqual({ enabled: true, username: 'o', backfill_on_first_enable: 'days', backfill_days: 365, replace_music_source: true });
    expect(saveBody(lf, {}, lf.history![2], false)).toMatchObject({ backfill_on_first_enable: 'all' });
    const st = by('steam');
    expect(saveBody(st, { api_key: 'k' }, undefined, true)).toEqual({ enabled: true, api_key: 'k' }); // geçmişi/müzik bayrağı yok
    const aw = by('activitywatch');
    expect(aw.history!.map((h) => h.mode)).toEqual(['none', 'all']);
    expect(aw.history!.map((h) => h.label)).toEqual(['Bundan sonrası', 'Hepsi (ActivityWatch’ta ne kadar geçmiş varsa)']);
  });
  it('test gövdesi yalnız dolu aday alanlar; boşsa undefined', () => {
    expect(testBody(by('lastfm'), { username: 'a', api_key: ' ' })).toEqual({ username: 'a' });
    expect(testBody(by('activitywatch'), {})).toBeUndefined();
    expect(testBody(by('trakt'), { client_id: 'c' })).toEqual({ client_id: 'c' });
  });
  it('kaynak test metinleri sabit kodlardan; bilinmeyen kod genel metin; sunucu metni yok', () => {
    expect(reasonText('lastfm_user_not_found')).toMatch(/Kullanıcı bulunamadı/);
    expect(reasonText('aw_unreachable')).toMatch(/ActivityWatch’a ulaşılamıyor/);
    expect(reasonText('trakt_auth_denied')).toMatch(/sahibi olmayan/);
    expect(reasonText('steam_profile_private')).toMatch(/herkese açık/);
    expect(reasonText('hardcover_invalid_token')).toMatch(/kabul edilmedi/);
    expect(reasonText('maloja_rate_limited')).toMatch(/istek sınırı/);
    expect(reasonText('tuhaf_kod')).toMatch(/kontrol edilemedi/);
    expect(reasonText(null)).toMatch(/kurulamadı/);
    expect(testText('activitywatch', { ok: true, reason: null, watchers: { window: true, afk: true, web: false } })).toMatch(/pencere ve AFK/);
    expect(testText('activitywatch', { ok: true, reason: null, watchers: { window: true, afk: false } })).toBe('Çalışıyor.');
    expect(testText('lastfm', { ok: true, reason: null, has_history: true })).toMatch(/geçmişi görünüyor/);
    expect(testText('lastfm', { ok: true, reason: null, has_history: false })).toMatch(/görünmüyor/);
    expect(testText('steam', { ok: true, reason: null, library_visible: false })).toMatch(/gizli/);
    expect(testText('trakt', { ok: true, reason: null, connected: false })).toMatch(/hesabı bağlamak/);
    expect(testText('hardcover', { ok: false, reason: 'hardcover_auth_required' })).toMatch(/Kimlik bilgisi eksik/);
  });
});
