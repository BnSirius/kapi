// İlk açılış sihirbazı ekranları: harness mock'u (scripts/app-harness/mock.js, senaryo `kurulum`, TAMAMEN YAPAY veri) fetch yerine
// konur; gerçek servise/kasaya/anahtar zincirine istek yoktur.
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { MotionGlobalConfig } from 'motion/react';
import { MemoryRouter } from 'react-router';
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { App } from '../../App';
import { setUnauthorizedHandler } from '../../api/client';
import { setLang } from '../../lib/i18n';
import { installMock } from '../_overviewMock';
import { setupTiming } from './timing';

const T = { timeout: 5000 };
vi.setConfig({ testTimeout: 30_000 });
const KEY = 'KDTQ-7H2M-WX4P-9RJN-C6VB-ZY3E-5AFG';
const PASSWORD = 'yeterince-uzun-parola';
const saved = { ...setupTiming };

interface Call { method: string; url: string; body: unknown }
let calls: Call[] = [];

function mock(options: Record<string, string> = {}) {
  const m = installMock({ senaryo: 'kurulum', gecikme: '0', ...options });
  calls = [];
  const inner = globalThis.fetch;
  vi.stubGlobal('fetch', (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
    calls.push({ method: String(init?.method ?? 'GET').toUpperCase(), url, body: typeof init?.body === 'string' ? JSON.parse(init.body) : undefined });
    return inner(input, init);
  });
  return m;
}
const mount = (url = '/app/kurulum') => render(<MemoryRouter basename="/app" initialEntries={[url]}><App /></MemoryRouter>);
const called = (method: string, url: string) => calls.filter((c) => c.method === method && c.url === url);
const heading = (name: string | RegExp) => screen.findByRole('heading', { name }, T);
const click = (name: string | RegExp) => fireEvent.click(screen.getByRole('button', { name }));
/** Düğme etkinleşince (ör. kaynak listesi yüklenince) tıklar. */
const clickReady = async (name: string | RegExp) => {
  await waitFor(() => expect((screen.getByRole('button', { name }) as HTMLButtonElement).disabled).toBe(false), T);
  click(name);
};
const type = (label: string | RegExp, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } });

beforeAll(() => { MotionGlobalConfig.skipAnimations = true; });
afterAll(() => { MotionGlobalConfig.skipAnimations = false; });
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  Object.assign(setupTiming, saved);
  setLang('tr');
});

/** Karşılama → ortam → parola → kurtarma ekranına. */
async function toRecovery() {
  await heading('kapi’ye hoş geldin');
  click('Bu bilgisayara kur');
  await heading('Bu bilgisayar hazır mı?');
  await waitFor(() => expect((screen.getByRole('button', { name: 'Devam' }) as HTMLButtonElement).disabled).toBe(false), T);
  click('Devam');
  await heading('Kasanın parolasını belirle');
  type(/^Parola \(en az/, PASSWORD);
  type('Parola (tekrar)', PASSWORD);
  click('Kasayı oluştur');
  await heading('Kurtarma anahtarın');
}
async function confirmKey(typed = '3E-5AFG') {
  type(/son 6 karakterini yaz/, typed);
  click('Kaydettim, devam');
}

describe('açılış ve yönlendirme', () => {
  it('kurulum oturumu: kabuk açılışı /kurulum\'a yönlenir (yönetim dışı uçlar 403 verirdi)', async () => {
    mock();
    mount('/app/');
    await heading('kapi’ye hoş geldin');
    expect(called('GET', '/v1/now')).toHaveLength(0);
  });
  it('oturum yoksa açıklayıcı ekran; kurulum çalışmıyorsa "zaten bitmiş"', async () => {
    mock({ oturum: 'yok' });
    mount();
    await heading('Kurulum oturumu yok');
    cleanup();
    installMock({ senaryo: 'dolu', gecikme: '0' });
    mount();
    await heading('Kurulum zaten bitmiş');
    expect(screen.getByRole('link', { name: 'Uygulamaya git' }).getAttribute('href')).toBe('/app/');
  });
  it('401 giriş sayfasına yönlendirmez (kurulum oturumu yok ekranı)', async () => {
    const onUnauthorized = vi.fn();
    const prev = setUnauthorizedHandler(onUnauthorized);
    try {
      mock({ oturum: 'yok' });
      mount();
      await heading('Kurulum oturumu yok');
      expect(onUnauthorized).not.toHaveBeenCalled();
    } finally {
      setUnauthorizedHandler(prev);
    }
  });
  it('adım göstergesi ve İngilizce metinler', async () => {
    mock();
    setLang('en');
    mount();
    await heading('Welcome to kapi');
    const steps = screen.getByRole('list', { name: 'Setup steps' });
    expect(within(steps).getAllByRole('listitem')).toHaveLength(7);
    expect(within(steps).getByText('Welcome').getAttribute('aria-current')).toBe('step');
    expect(screen.getByText(/Connecting to a server \(VDS\) will come in a later version/)).toBeTruthy();
  });
});

describe('karşılama ve ortam', () => {
  it('karşılama VDS seçeneği sunmaz; ortam anahtar zinciri yoksa açıklar ve engellemez', async () => {
    mock({ anahtar: 'yok' });
    mount();
    await heading('kapi’ye hoş geldin');
    expect(screen.queryByRole('button', { name: /VDS|sunucuya bağlan/i })).toBeNull();
    click('Bu bilgisayara kur');
    await heading('Bu bilgisayar hazır mı?');
    await screen.findByText('Anahtar zinciri bulunamadı', undefined, T);
    expect(screen.getByText(/her açılışta parola ister/)).toBeTruthy();
    expect(screen.getByText('Arka plan servisi kurulabilir')).toBeTruthy();
    click('Geri');
    await heading('kapi’ye hoş geldin');
  });
});

describe('parola ekranı', () => {
  it('kısa parola ve uyuşmayan tekrar sunucuya gitmeden reddedilir; parola alandan silinir', async () => {
    mock();
    mount();
    await heading('kapi’ye hoş geldin');
    click('Bu bilgisayara kur');
    await heading('Bu bilgisayar hazır mı?');
    await waitFor(() => expect((screen.getByRole('button', { name: 'Devam' }) as HTMLButtonElement).disabled).toBe(false), T);
    click('Devam');
    await heading('Kasanın parolasını belirle');
    type(/^Parola \(en az/, 'kisa');
    type('Parola (tekrar)', 'kisa');
    click('Kasayı oluştur');
    expect(await screen.findByText('En az 12 karakter olmalı.')).toBeTruthy();
    type(/^Parola \(en az/, PASSWORD);
    type('Parola (tekrar)', PASSWORD + 'x');
    click('Kasayı oluştur');
    expect(await screen.findByText('İki parola aynı değil.')).toBeTruthy();
    expect(called('POST', '/v1/setup')).toHaveLength(0);
  });
  it('sunucu hatası (500 SETUP_FAILED) gösterilir, parola alanı temizlenir, yeniden denenebilir', async () => {
    mock({ kasa: 'hata' });
    mount();
    await heading('kapi’ye hoş geldin');
    click('Bu bilgisayara kur');
    await heading('Bu bilgisayar hazır mı?');
    await waitFor(() => expect((screen.getByRole('button', { name: 'Devam' }) as HTMLButtonElement).disabled).toBe(false), T);
    click('Devam');
    await heading('Kasanın parolasını belirle');
    type(/^Parola \(en az/, PASSWORD);
    type('Parola (tekrar)', PASSWORD);
    click('Kasayı oluştur');
    expect((await screen.findByRole('alert', undefined, T)).textContent).toMatch(/izinlerini kontrol et/);
    expect((screen.getByLabelText(/^Parola \(en az/) as HTMLInputElement).value).toBe('');
    expect(screen.getByRole('button', { name: 'Kasayı oluştur' })).toBeTruthy();
  });
  it('geçersiz saat dilimi sunucudan 400 TIMEZONE_INVALID ile döner ve anlatılır', async () => {
    mock();
    mount();
    await heading('kapi’ye hoş geldin');
    click('Bu bilgisayara kur');
    await heading('Bu bilgisayar hazır mı?');
    await waitFor(() => expect((screen.getByRole('button', { name: 'Devam' }) as HTMLButtonElement).disabled).toBe(false), T);
    click('Devam');
    await heading('Kasanın parolasını belirle');
    type(/^Parola \(en az/, PASSWORD);
    type('Parola (tekrar)', PASSWORD);
    type('Saat dilimi', 'Mars!!');
    click('Kasayı oluştur');
    expect((await screen.findByRole('alert', undefined, T)).textContent).toMatch(/saat dilimi tanınmadı/);
  });
});

describe('kurtarma anahtarı', () => {
  it('anahtar gösterilir; yanlış son karakterler reddedilir (sunucuya yazılmaz); doğrusu onaylanır ve anahtar silinir', async () => {
    mock();
    mount();
    await toRecovery();
    expect((screen.getByLabelText('Kurtarma anahtarı') as HTMLTextAreaElement).value).toBe(KEY);
    expect(called('PUT', '/v1/setup/wizard')).toHaveLength(0);
    await confirmKey('AAAAAA');
    expect(await screen.findByText(/anahtarın sonuyla eşleşmiyor/)).toBeTruthy();
    expect(called('PUT', '/v1/setup/wizard')).toHaveLength(0);
    expect(screen.queryByText('Cihaz anahtarı')).toBeNull();
    // eksik karakter de olmaz
    type(/son 6 karakterini yaz/, '5AFG');
    click('Kaydettim, devam');
    expect(await screen.findByText(/eşleşmiyor/)).toBeTruthy();
    // doğrusu (tire/küçük harf fark etmez)
    type(/son 6 karakterini yaz/, '3e-5afg');
    click('Kaydettim, devam');
    await heading('Kasa kendiliğinden açılsın mı?');
    expect(called('PUT', '/v1/setup/wizard')[0]!.body).toEqual({ recovery_ack: true, step: 'device_key' });
    expect(screen.queryByDisplayValue(KEY)).toBeNull();
    expect(document.body.textContent).not.toContain(KEY);
  });
  it('anahtar sayfa ayrılırken beforeunload ile korunur', async () => {
    mock();
    mount();
    await toRecovery();
    const ev = new Event('beforeunload', { cancelable: true });
    act(() => { window.dispatchEvent(ev); });
    expect(ev.defaultPrevented).toBe(true);
  });
  it('kopyalama: pano çalışırsa "Kopyalandı", çalışmazsa elle kopyalama yedeği', async () => {
    mock();
    mount();
    await toRecovery();
    const write = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', { value: { writeText: write }, configurable: true });
    click('Kopyala');
    expect(await screen.findByText('Kopyalandı.')).toBeTruthy();
    expect(write).toHaveBeenCalledWith(KEY);
    write.mockRejectedValueOnce(new Error('izin yok'));
    click('Kopyala');
    expect(await screen.findByText(/Kopyalanamadı/)).toBeTruthy();
  });
});

describe('cihaz anahtarı', () => {
  async function toDeviceKey(options: Record<string, string>) {
    mock(options);
    mount();
    await toRecovery();
    await confirmKey();
    await heading('Kasa kendiliğinden açılsın mı?');
  }
  it('risk metni karar vermeden önce okunur; başarı kaynaklar adımına götürür', async () => {
    await toDeviceKey({});
    expect(screen.getByText(/bu kullanıcı olarak çalışan her program/)).toBeTruthy();
    click('Otomatik açılışı etkinleştir');
    await heading('Hangi kaynakları bağlayalım?');
    expect(called('POST', '/v1/setup/device-key')).toHaveLength(1);
    expect(called('PUT', '/v1/setup/wizard').pop()!.body).toEqual({ step: 'sources' });
  });
  it('anahtar zinciri yok (409 SETUP_KEYRING_UNAVAILABLE): açık mesaj, "yeniden dene" ve "parolayla devam et"; bitirirken onay gider', async () => {
    await toDeviceKey({ anahtar: 'yok' });
    click('Otomatik açılışı etkinleştir');
    const alert = await screen.findByText(/Anahtar zinciri bulunamadı ya da yazılamadı/, undefined, T);
    expect(alert.textContent).toMatch(/kapi her açılışta parola ister/);
    expect(screen.getByRole('button', { name: 'Yeniden dene' })).toBeTruthy();
    click('Parolayla devam et');
    await heading('Hangi kaynakları bağlayalım?');
    expect(called('PUT', '/v1/setup/wizard').pop()!.body).toEqual({ step: 'sources', skipped: ['device_key'] });
    await clickReady(/Atla, sonra panelden/);
    await heading('Her şey hazır');
    expect(screen.getByText('Parolayla devam')).toBeTruthy();
    click('Kurulumu bitir');
    await heading('kapi başlatılıyor…');
    expect(called('POST', '/v1/setup/finish')[0]!.body).toEqual({ ack_no_device_key: true });
  });
  it('zaman aşımı (504): "kilidini aç ve yeniden dene" mesajı', async () => {
    await toDeviceKey({ anahtar: 'zaman' });
    click('Otomatik açılışı etkinleştir');
    expect((await screen.findByText(/Anahtar zinciri yanıt vermedi/, undefined, T)).textContent).toMatch(/Kilidini aç/);
    expect(screen.getByRole('button', { name: 'Parolayla devam et' })).toBeTruthy();
  });
  it('ilk deneme başarısız, "Yeniden dene" ile ikincisi başarılı', async () => {
    await toDeviceKey({ anahtar: 'ikinci' });
    click('Otomatik açılışı etkinleştir');
    await screen.findByText(/Anahtar zinciri bulunamadı ya da yazılamadı/, undefined, T);
    click('Yeniden dene');
    await heading('Hangi kaynakları bağlayalım?');
    expect(called('POST', '/v1/setup/device-key')).toHaveLength(2);
  });
});

describe('kaynaklar', () => {
  const open = async (options: Record<string, string> = {}) => {
    mock({ asama: 'wizard', adim: 'sources', ...options });
    mount();
    await heading('Hangi kaynakları bağlayalım?');
    await screen.findByTestId('src-lastfm', undefined, T);
  };
  const card = (key: string) => within(screen.getByTestId(`src-${key}`));
  const toggle = (key: string) => fireEvent.click(card(key).getByRole('switch'));

  it('hepsi listelenir; kart açmak kaydetmez ve test etmez; AW/SP "kurulu görünüyor" ipucu', async () => {
    await open();
    for (const k of ['lastfm', 'listenbrainz', 'maloja', 'koito', 'trakt', 'steam', 'hardcover', 'activitywatch', 'superproductivity', 'tmdb']) expect(screen.getByTestId(`src-${k}`)).toBeTruthy();
    expect(card('activitywatch').getByText('kurulu görünüyor')).toBeTruthy();
    expect(card('superproductivity').getByText('kurulu görünüyor')).toBeTruthy();
    toggle('lastfm');
    expect(card('lastfm').getByLabelText('Kullanıcı adı')).toBeTruthy();
    expect(calls.filter((c) => c.method !== 'GET')).toHaveLength(0);
    toggle('lastfm');
    expect(card('lastfm').queryByLabelText('Kullanıcı adı')).toBeNull();
  });
  it('ortam=bos: AW/SP kurulu görünmüyor uyarısı, kurulumu engellemez; Denetle başarısız bildirir', async () => {
    await open({ ortam: 'bos' });
    expect(card('activitywatch').getByText('kurulu görünmüyor')).toBeTruthy();
    toggle('activitywatch');
    expect(card('activitywatch').getByText(/ActivityWatch kurulu görünmüyor/)).toBeTruthy();
    fireEvent.click(card('activitywatch').getByRole('button', { name: 'Denetle' }));
    expect(await card('activitywatch').findByText(/ActivityWatch’a ulaşılamıyor/, undefined, T)).toBeTruthy();
    expect(screen.getByRole('button', { name: /Atla, sonra panelden/ })).toBeTruthy();
  });
  it('AW denetimi ve açma: pencere + AFK izleyicisi bulunur, geçmiş seçeneğiyle PUT gider', async () => {
    await open();
    toggle('activitywatch');
    fireEvent.click(card('activitywatch').getByRole('button', { name: 'Denetle' }));
    expect(await card('activitywatch').findByText(/pencere ve AFK izleyicileri var/, undefined, T)).toBeTruthy();
    expect(called('POST', '/v1/sources/activitywatch/test')[0]!.body).toBeUndefined();
    fireEvent.click(card('activitywatch').getByLabelText('Son 30 gün'));
    fireEvent.click(card('activitywatch').getByRole('button', { name: 'Kaydet ve aç' }));
    await card('activitywatch').findByText('Kaydedildi ve açıldı.', undefined, T);
    expect(called('PUT', '/v1/sources/activitywatch')[0]!.body).toEqual({ enabled: true, backfill_on_first_enable: 'days', backfill_days: 30 });
    expect(card('activitywatch').getByText('Açık')).toBeTruthy();
  });
  it('Last.fm: boş/geçersiz alan kaydı engeller; test aday alanlarla gider; kayıt sır göndermez-sızdırmaz, alan temizlenir', async () => {
    await open();
    toggle('lastfm');
    fireEvent.click(card('lastfm').getByRole('button', { name: 'Kaydet ve aç' }));
    expect(card('lastfm').getAllByText('Bu alan zorunlu.').length).toBe(2);
    expect(called('PUT', '/v1/sources/lastfm')).toHaveLength(0);
    fireEvent.change(card('lastfm').getByLabelText('Kullanıcı adı'), { target: { value: 'hatali' } });
    fireEvent.change(card('lastfm').getByLabelText('API anahtarı'), { target: { value: 'kisa' } });
    fireEvent.click(card('lastfm').getByRole('button', { name: 'Kaydet ve aç' }));
    expect(card('lastfm').getByText('Biçim geçerli değil.')).toBeTruthy();
    const key = 'a'.repeat(32);
    fireEvent.change(card('lastfm').getByLabelText('API anahtarı'), { target: { value: key } });
    fireEvent.click(card('lastfm').getByRole('button', { name: 'Bağlantıyı dene' }));
    expect(await card('lastfm').findByText(/Kullanıcı bulunamadı/, undefined, T)).toBeTruthy();
    expect(called('POST', '/v1/sources/lastfm/test')[0]!.body).toEqual({ username: 'hatali', api_key: key });
    expect(called('PUT', '/v1/sources/lastfm')).toHaveLength(0);
    fireEvent.change(card('lastfm').getByLabelText('Kullanıcı adı'), { target: { value: 'ornek' } });
    fireEvent.click(card('lastfm').getByLabelText('Son 1 yıl'));
    fireEvent.click(card('lastfm').getByRole('button', { name: 'Kaydet ve aç' }));
    await card('lastfm').findByText(/Kaydedildi ve açıldı/, undefined, T);
    expect(called('PUT', '/v1/sources/lastfm')[0]!.body).toEqual({ enabled: true, username: 'ornek', api_key: key, backfill_on_first_enable: 'days', backfill_days: 365 });
    expect((card('lastfm').getByLabelText('API anahtarı') as HTMLInputElement).value).toBe('');
    expect(document.body.textContent).not.toContain(key);
  });
  it('müzik tek seçim: ikinci müzik kartı açılınca ilki kapanır; kaydederken başka kaynak açıksa replace_music_source gider', async () => {
    await open();
    toggle('lastfm');
    fireEvent.change(card('lastfm').getByLabelText('Kullanıcı adı'), { target: { value: 'ornek' } });
    fireEvent.change(card('lastfm').getByLabelText('API anahtarı'), { target: { value: 'b'.repeat(32) } });
    fireEvent.click(card('lastfm').getByRole('button', { name: 'Kaydet ve aç' }));
    await card('lastfm').findByText(/Kaydedildi ve açıldı/, undefined, T);
    toggle('listenbrainz');
    fireEvent.change(card('listenbrainz').getByLabelText('Kullanıcı adı'), { target: { value: 'lb' } });
    fireEvent.change(card('listenbrainz').getByLabelText('User-Agent'), { target: { value: 'kapi/1.0 (a@b.org)' } });
    fireEvent.click(card('listenbrainz').getByRole('button', { name: 'Kaydet ve aç' }));
    await card('listenbrainz').findByText(/Kaydedildi ve açıldı/, undefined, T);
    expect(called('PUT', '/v1/sources/listenbrainz')[0]!.body).toMatchObject({ enabled: true, replace_music_source: true });
    // Last.fm sunucuda kapandı: rozeti ve kayıtlı durumu gider
    await waitFor(() => expect(card('lastfm').queryByText('Açık')).toBeNull());
    expect(card('listenbrainz').getByText('Açık')).toBeTruthy();
    // açık bir müzik kartı varken başka birini açmak ilkini kapatır
    toggle('maloja');
    toggle('koito');
    expect(card('maloja').queryByLabelText('Sunucu adresi')).toBeNull();
    expect(card('koito').getByLabelText('Sunucu adresi')).toBeTruthy();
  });
  it('açık kaynağı kapatmak PUT {enabled:false} gönderir', async () => {
    await open();
    toggle('activitywatch');
    fireEvent.click(card('activitywatch').getByRole('button', { name: 'Kaydet ve aç' }));
    await card('activitywatch').findByText('Kaydedildi ve açıldı.', undefined, T);
    toggle('activitywatch');
    await waitFor(() => expect(called('PUT', '/v1/sources/activitywatch').pop()!.body).toEqual({ enabled: false }), T);
    await waitFor(() => expect(card('activitywatch').queryByText('Açık')).toBeNull());
  });
  it('Trakt: kaydet → cihaz kodu → onay yoklaması → bağlandı; onay sayfası bağlantısı yalnız bilinen adres', async () => {
    setupTiming.traktPollMs = 10;
    await open();
    toggle('trakt');
    fireEvent.change(card('trakt').getByLabelText('Client ID'), { target: { value: 'istemci-kimligi' } });
    fireEvent.click(card('trakt').getByLabelText('Tüm geçmiş (uzun sürebilir)'));
    fireEvent.click(card('trakt').getByRole('button', { name: 'Kaydet ve bağlan' }));
    expect(await card('trakt').findByText('5AF3C0DE', undefined, T)).toBeTruthy();
    expect(called('PUT', '/v1/sources/trakt')[0]!.body).toEqual({ enabled: true, client_id: 'istemci-kimligi', backfill_on_first_enable: 'all' });
    const link = card('trakt').getByRole('link', { name: /Trakt onay sayfasını aç/ });
    expect(link.getAttribute('href')).toBe('https://trakt.tv/activate');
    expect(link.getAttribute('rel')).toMatch(/noopener/);
    expect(await card('trakt').findByText('Trakt hesabın bağlandı.', undefined, T)).toBeTruthy();
  });
  it('Trakt reddedildi: sahibi olmayan hesap açıklaması', async () => {
    setupTiming.traktPollMs = 10;
    await open({ trakt: 'reddedildi' });
    toggle('trakt');
    fireEvent.change(card('trakt').getByLabelText('Client ID'), { target: { value: 'x' } });
    fireEvent.click(card('trakt').getByRole('button', { name: 'Kaydet ve bağlan' }));
    expect(await card('trakt').findByText(/sahibi olmayan bir Trakt hesabıyla/, undefined, T)).toBeTruthy();
  });
  it('TMDB: kaydet (medya ayarı okunup yalnız ilgili alan değişir), sonra dene', async () => {
    await open();
    toggle('tmdb');
    expect(card('tmdb').queryByRole('button', { name: 'Bağlantıyı dene' })).toBeNull(); // kayıttan önce deneme yok
    fireEvent.change(card('tmdb').getByLabelText('TMDB API okuma belirteci'), { target: { value: 'tmdb-belirteci' } });
    fireEvent.click(card('tmdb').getByRole('button', { name: 'Kaydet ve aç' }));
    await card('tmdb').findByText(/Kaydedildi/, undefined, T);
    expect(called('GET', '/v1/media/config').length).toBeGreaterThanOrEqual(2);
    expect(called('PUT', '/v1/media/config')[0]!.body).toEqual({ tmdb_enabled: true, tmdb_token: 'tmdb-belirteci', music_enabled: false, user_agent: '', auto_enabled: true });
    fireEvent.click(card('tmdb').getByRole('button', { name: 'Bağlantıyı dene' }));
    expect(await card('tmdb').findByText('TMDB çalışıyor.', undefined, T)).toBeTruthy();
  });
  it('devam eden kurulumda sunucuda zaten açık kaynak "Açık" görünür; Devam bitir ekranına götürür', async () => {
    await open();
    toggle('hardcover');
    fireEvent.change(card('hardcover').getByLabelText('API belirteci'), { target: { value: 'tk' } });
    fireEvent.click(card('hardcover').getByRole('button', { name: 'Kaydet ve aç' }));
    await card('hardcover').findByText(/Kaydedildi ve açıldı/, undefined, T);
    click('Devam');
    await heading('Her şey hazır');
    expect(screen.getByText('1 kaynak açık')).toBeTruthy();
    expect(screen.getByText('Hardcover')).toBeTruthy();
    expect(called('PUT', '/v1/setup/wizard').pop()!.body).toEqual({ step: 'finish', skipped: [] });
  });
  it('kaynak hatası: oturum kaybı üst ekrana gider, 400 alanlar mesajı, sır sızmaz', async () => {
    await open();
    toggle('steam');
    fireEvent.change(card('steam').getByLabelText('Steam Web API anahtarı'), { target: { value: 'c'.repeat(32) } });
    fireEvent.change(card('steam').getByLabelText('SteamID64'), { target: { value: '12345678901234567' } });
    // sunucu 400 verirse
    const inner = globalThis.fetch;
    vi.stubGlobal('fetch', (input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
      if (url === '/v1/sources/steam' && init?.method === 'PUT') return Promise.resolve(new Response(JSON.stringify({ code: 'FIELD_INVALID', detail: 'GIZLI-AYRINTI ' + 'c'.repeat(32) }), { status: 400 }));
      return inner(input, init);
    });
    fireEvent.click(card('steam').getByRole('button', { name: 'Kaydet ve aç' }));
    expect(await card('steam').findByText(/Alanlardan biri kabul edilmedi/, undefined, T)).toBeTruthy();
    expect(document.body.textContent).not.toContain('GIZLI-AYRINTI');
    vi.stubGlobal('fetch', (input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
      if (url === '/v1/sources/steam' && init?.method === 'PUT') return Promise.resolve(new Response(JSON.stringify({ code: 'PASSWORD_REQUIRED', detail: 'x' }), { status: 403 }));
      return inner(input, init);
    });
    fireEvent.click(card('steam').getByRole('button', { name: 'Kaydet ve aç' }));
    await heading('Kurulum oturumu yok');
  });
});

describe('devam (resume)', () => {
  it('aşama resume + onaylı anahtar: parola ister, yanlış parola 401 girişe yönlendirmez; doğrusu kaldığı adıma götürür', async () => {
    const onUnauthorized = vi.fn();
    const prev = setUnauthorizedHandler(onUnauthorized);
    try {
      mock({ asama: 'resume', adim: 'sources' });
      mount();
      await heading('Kurulumu sürdür');
      type('Kasa parolası', 'yanlis');
      click('Kasayı aç');
      expect((await screen.findByRole('alert', undefined, T)).textContent).toBe('Parola yanlış.');
      expect(onUnauthorized).not.toHaveBeenCalled();
      expect((screen.getByLabelText('Kasa parolası') as HTMLInputElement).value).toBe('');
      type('Kasa parolası', 'dogru-parola-12');
      click('Kasayı aç');
      await heading('Hangi kaynakları bağlayalım?');
      expect(called('POST', '/v1/setup/resume')).toHaveLength(2);
      expect(called('GET', '/v1/setup/wizard')).toHaveLength(1);
    } finally {
      setUnauthorizedHandler(prev);
    }
  });
  it('aşama resume + onaysız anahtar: yenilenmiş anahtar uyarısıyla gösterilir, onaydan sonra cihaz anahtarına geçer', async () => {
    mock({ asama: 'resume' });
    mount();
    await heading('Kurulumu sürdür');
    type('Kasa parolası', 'dogru-parola-12');
    click('Kasayı aç');
    await heading('Kurtarma anahtarın');
    expect(screen.getByText('Anahtar yenilendi')).toBeTruthy();
    expect(screen.getByText(/Eskisi artık çalışmaz/)).toBeTruthy();
    expect((screen.getByLabelText('Kurtarma anahtarı') as HTMLTextAreaElement).value).toBe('MN8C-4XQW-2ZLP-6VTR-HJ9D-3BYE-7UKS');
    await confirmKey('3B-Y7UKS'.replace('3B-Y7UKS', 'BYE7UKS').slice(1));
    await heading('Kasa kendiliğinden açılsın mı?');
  });
  it('aşama wizard + onaysız anahtar (pencere kapanıp çekirdek yaşıyor): parola isteyip anahtarı yeniler', async () => {
    mock({ asama: 'wizard' });
    mount();
    await heading('Kurtarma anahtarını yenile');
    type('Kasa parolası', 'yanlis');
    click('Yeni anahtar üret');
    expect((await screen.findByRole('alert', undefined, T)).textContent).toBe('Parola yanlış.');
    type('Kasa parolası', 'dogru-parola-12');
    click('Yeni anahtar üret');
    await heading('Kurtarma anahtarın');
    expect(screen.getByText('Anahtar yenilendi')).toBeTruthy();
    expect(called('POST', '/v1/account/recovery-key')).toHaveLength(2);
  });
  it.each([
    ['device_key', 'Kasa kendiliğinden açılsın mı?'],
    ['sources', 'Hangi kaynakları bağlayalım?'],
    ['checks', 'Hangi kaynakları bağlayalım?'],
    ['finish', 'Her şey hazır'],
  ])('aşama wizard + adım %s doğrudan o ekrana açılır', async (step, title) => {
    mock({ asama: 'wizard', adim: step });
    mount();
    await heading(title);
  });
});

describe('bitiş', () => {
  it('cihaz anahtarı bilinmiyorsa önce onaysız dener; 409 SETUP_NEEDS_DEVICE_KEY_ACK sonrası açık onay ister', async () => {
    mock({ asama: 'wizard', adim: 'finish', anahtar: 'yok' });
    mount();
    await heading('Her şey hazır');
    expect(screen.getByText('Otomatik açılış durumu bilinmiyor')).toBeTruthy();
    click('Kurulumu bitir');
    await screen.findByText('Cihaz anahtarı kayıtlı değil', undefined, T);
    expect(called('POST', '/v1/setup/finish')[0]!.body).toEqual({});
    click('Parolayla devam ediyorum, bitir');
    await heading('kapi başlatılıyor…');
    expect(called('POST', '/v1/setup/finish')[1]!.body).toEqual({ ack_no_device_key: true });
  });
  it('"Cihaz anahtarı adımına git" onay ekranından geri döner', async () => {
    mock({ asama: 'wizard', adim: 'finish', anahtar: 'yok' });
    mount();
    await heading('Her şey hazır');
    click('Kurulumu bitir');
    await screen.findByText('Cihaz anahtarı kayıtlı değil', undefined, T);
    click('Cihaz anahtarı adımına git');
    await heading('Kasa kendiliğinden açılsın mı?');
  });
  it('güncelleme denetimi bilgisi (K28) kararla birlikte okunur', async () => {
    mock({ asama: 'wizard', adim: 'finish' });
    mount();
    await heading('Her şey hazır');
    expect(screen.getByText(/günde bir kez GitHub’dan sorar/)).toBeTruthy();
    expect(screen.getByText(/IP adresini ve kapi’nin sürümünü/)).toBeTruthy();
    expect(screen.getByText(/Ayarlar’dan kapatabilirsin/)).toBeTruthy();
  });
  it('bittikten sonra bekleme ekranı yeni çekirdeği yoklar ve uygulamaya geçer; geçmezse elle bağlantı çıkar', async () => {
    setupTiming.readyPollMs = 20;
    setupTiming.manualAfterMs = 60;
    mock({ asama: 'wizard', adim: 'finish', anahtar: 'var' });
    // yeni çekirdek hazır olunca Done `window.location.assign('/app/')` çağırır; jsdom'da yalnız sahte
    const assign = vi.fn();
    vi.stubGlobal('location', { ...window.location, assign });
    mount();
    await heading('Her şey hazır');
    click('Kurulumu bitir');
    await screen.findByText('Cihaz anahtarı kayıtlı değil', undefined, T);
    click('Parolayla devam ediyorum, bitir');
    await heading('kapi başlatılıyor…');
    expect(await screen.findByRole('link', { name: 'Uygulamaya git' }, T)).toBeTruthy();
    await waitFor(() => expect(assign).toHaveBeenCalledWith('/app/'), T);
  });
});

describe('tam akış (mutlu yol)', () => {
  it('karşılama → ortam → kasa → kurtarma → otomatik açılış → kaynaklar → bitir', async () => {
    mock();
    mount();
    await toRecovery();
    await confirmKey();
    await heading('Kasa kendiliğinden açılsın mı?');
    click('Otomatik açılışı etkinleştir');
    await heading('Hangi kaynakları bağlayalım?');
    await clickReady(/Atla, sonra panelden/);
    await heading('Her şey hazır');
    expect(screen.getByText('Otomatik açılış etkin')).toBeTruthy();
    expect(screen.getByText('Kaynak bağlanmadı')).toBeTruthy();
    click('Kurulumu bitir');
    await heading('kapi başlatılıyor…');
    const seq = calls.filter((c) => c.method !== 'GET').map((c) => `${c.method} ${c.url}`);
    expect(seq).toEqual([
      'POST /v1/setup', 'PUT /v1/setup/wizard', 'POST /v1/setup/device-key', 'PUT /v1/setup/wizard', 'PUT /v1/setup/wizard', 'POST /v1/setup/finish',
    ]);
    expect(called('POST', '/v1/setup')[0]!.body).toMatchObject({ password: PASSWORD, device_name: 'Masaüstü' });
    expect(called('PUT', '/v1/setup/wizard').pop()!.body).toEqual({ step: 'finish', skipped: ['sources'] });
    expect(called('POST', '/v1/setup/finish')[0]!.body).toEqual({});
  });
});
