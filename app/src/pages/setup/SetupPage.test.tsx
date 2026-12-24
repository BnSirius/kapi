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

/** Karşılama → (ortam yalnız bir şey eksikse) → parola → kurtarma ekranına. */
async function toRecovery(withEnv = false) {
  await heading('kapi’ye hoş geldin');
  click('Bu bilgisayara kur');
  if (withEnv) {
    await heading('Bir şey eksik görünüyor');
    await waitFor(() => expect((screen.getByRole('button', { name: 'Devam' }) as HTMLButtonElement).disabled).toBe(false), T);
    click('Devam');
  }
  await heading('Kasanın parolasını belirle');
  type(/^Parola \(en az/, PASSWORD);
  type('Parola (tekrar)', PASSWORD);
  click('Kasayı oluştur');
  await heading('Kurtarma anahtarın');
}
async function confirmKey(typed = 'E-5AFG') {
  type(/son 6 karakterini tire dahil yaz/, typed);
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
    // Ortam adımı hazır bir bilgisayarda gösterilmez.
    expect(within(steps).getAllByRole('listitem')).toHaveLength(6);
    expect(within(steps).queryByText('Environment')).toBeNull();
    expect(within(steps).getByText('Welcome').getAttribute('aria-current')).toBe('step');
    expect(screen.getByRole('radio', { name: /This computer only/ })).toBeTruthy();
    expect(screen.getByRole('radio', { name: /Connect to your server/ })).toBeTruthy();
  });
});

describe('karşılama ve ortam', () => {
  it('karşılama iki seçenek sunar (varsayılan yalnız bu bilgisayar); ortam anahtar zinciri yoksa açıklar ve engellemez', async () => {
    mock({ anahtar: 'yok' });
    mount();
    await heading('kapi’ye hoş geldin');
    expect((screen.getByRole('radio', { name: /Yalnız bu bilgisayar/ }) as HTMLInputElement).checked).toBe(true);
    expect(screen.getByRole('radio', { name: /VDS’ye bağla/ })).toBeTruthy();
    expect(within(screen.getByRole('list', { name: 'Kurulum adımları' })).queryByText('VDS')).toBeNull();
    click('Bu bilgisayara kur');
    await heading('Bir şey eksik görünüyor');
    await screen.findAllByText('Anahtar zinciri bulunamadı', undefined, T);
    expect(screen.getByText(/her açılışta parola ister/)).toBeTruthy();
    expect(screen.getByText('Arka plan servisi kurulabilir')).toBeTruthy();
    expect(screen.getByDisplayValue('sudo apt install gnome-keyring libsecret-tools')).toBeTruthy();
    expect(within(screen.getByRole('list', { name: 'Kurulum adımları' })).getByText('Ortam')).toBeTruthy();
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
    await heading('Kasanın parolasını belirle');
    type(/^Parola \(en az/, 'kisa');
    type('Parola (tekrar)', 'kisa');
    click('Kasayı oluştur');
    expect(await screen.findByText('En az 8 karakter olmalı.')).toBeTruthy();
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
    type(/son 6 karakterini tire dahil yaz/, '5AFG');
    click('Kaydettim, devam');
    expect(await screen.findByText(/eşleşmiyor/)).toBeTruthy();
    // doğrusu (tire/küçük harf fark etmez)
    type(/son 6 karakterini tire dahil yaz/, 'e-5afg');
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
  it('onay hatası tek sınırda işlenir: 500 adımda kalıp tekrar denenebilir; 401 oturum yok ekranına gider; SETUP_STAGE durumu yeniler', async () => {
    mock();
    mount();
    await toRecovery();
    const inner = globalThis.fetch;
    let fail = true;
    vi.stubGlobal('fetch', (input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
      if (fail && url === '/v1/setup/wizard' && String(init?.method).toUpperCase() === 'PUT') {
        return Promise.resolve(new Response(JSON.stringify({ code: 'INTERNAL', detail: 'x' }), { status: 500, headers: { 'content-type': 'application/json' } }));
      }
      return inner(input, init);
    });
    await confirmKey();
    expect(await screen.findByRole('alert', undefined, T)).toBeTruthy();
    expect((screen.getByLabelText('Kurtarma anahtarı') as HTMLTextAreaElement).value).toBe(KEY);
    fail = false;
    click('Kaydettim, devam');
    await heading('Kasa kendiliğinden açılsın mı?');

    cleanup();
    mock();
    mount();
    await toRecovery();
    const inner401 = globalThis.fetch;
    vi.stubGlobal('fetch', (input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
      if (url === '/v1/setup/wizard' && String(init?.method).toUpperCase() === 'PUT') {
        return Promise.resolve(new Response(JSON.stringify({ code: 'UNAUTHORIZED', detail: 'x' }), { status: 401, headers: { 'content-type': 'application/json' } }));
      }
      return inner401(input, init);
    });
    await confirmKey();
    await heading('Kurulum oturumu yok');

    cleanup();
    mock();
    mount();
    await toRecovery();
    const innerStage = globalThis.fetch;
    let stageOnce = true;
    vi.stubGlobal('fetch', (input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
      if (stageOnce && url === '/v1/setup/wizard' && String(init?.method).toUpperCase() === 'PUT') {
        stageOnce = false;
        return Promise.resolve(new Response(JSON.stringify({ code: 'SETUP_STAGE', detail: 'x' }), { status: 409, headers: { 'content-type': 'application/json' } }));
      }
      return innerStage(input, init);
    });
    await confirmKey();
    await heading('Kurtarma anahtarını yenile');
  });
});

describe('cihaz anahtarı', () => {
  async function toDeviceKey(options: Record<string, string>) {
    mock(options);
    mount();
    await toRecovery(options.anahtar === 'yok');
    await confirmKey();
    await heading('Kasa kendiliğinden açılsın mı?');
  }
  it('risk metni karar vermeden önce okunur; başarı kaynaklar adımına götürür', async () => {
    await toDeviceKey({});
    expect(screen.getByText(/bu kullanıcıyla çalışan her program/)).toBeTruthy();
    click('Otomatik açılışı etkinleştir');
    await heading('Hangi kaynakları bağlayalım?');
    expect(called('POST', '/v1/setup/device-key')).toHaveLength(1);
    expect(called('PUT', '/v1/setup/wizard').pop()!.body).toEqual({ step: 'sources' });
  });
  it('anahtar zinciri yok (409 SETUP_KEYRING_UNAVAILABLE): açık mesaj, "yeniden dene" ve "parolayla devam et"; bitirirken onay gider', async () => {
    await toDeviceKey({ anahtar: 'yok' });
    // Ortam denetimi zincir olmadığını biliyor: asıl düğme "Parolayla devam et", kurulum komutları görünür.
    expect(screen.getByDisplayValue('sudo pacman -S gnome-keyring libsecret')).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Otomatik açılışı etkinleştir' })).toBeNull();
    click('Yine de dene');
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
  it('K51: Last.fm kartı listenin sonunda (yaygın kaynaklarda son; müzik sırası setup.lib.test.ts içinde); Pro notu duruyor', async () => {
    await open();
    const common = Array.from(screen.getByTestId('sources-common').querySelectorAll('[data-testid^="src-"]')).map((n) => n.getAttribute('data-testid')!.slice(4));
    expect(common.at(-1)).toBe('lastfm');
    expect(card('lastfm').getByText(/Aralık 2026/)).toBeTruthy();
  });
  it('ortam=bos: AW/SP kurulu görünmüyor uyarısı, kurulumu engellemez; Denetle başarısız bildirir', async () => {
    await open({ ortam: 'bos' });
    expect(card('activitywatch').getByText('kurulu görünmüyor')).toBeTruthy();
    toggle('activitywatch');
    expect(card('activitywatch').getByText(/ActivityWatch kurulu görünmüyor/)).toBeTruthy();
    fireEvent.click(card('activitywatch').getByRole('button', { name: 'Denetle' }));
    expect(await card('activitywatch').findByText(/ActivityWatch’a ulaşılamıyor/, undefined, T)).toBeTruthy();
    expect(screen.getByRole('button', { name: /^Devam$/ })).toBeTruthy();
  });
  it('AW denetimi ve açma: pencere + AFK izleyicisi bulunur, geçmiş seçeneğiyle PUT gider', async () => {
    await open();
    toggle('activitywatch');
    fireEvent.click(card('activitywatch').getByRole('button', { name: 'Denetle' }));
    expect(await card('activitywatch').findByText(/pencere ve AFK izleyicileri var/, undefined, T)).toBeTruthy();
    expect(called('POST', '/v1/sources/activitywatch/test')[0]!.body).toBeUndefined();
    expect(card('activitywatch').queryByLabelText('Son 30 gün')).toBeNull();
    expect(card('activitywatch').getByLabelText('Bundan sonrası')).toBeTruthy();
    fireEvent.click(card('activitywatch').getByLabelText(/^Hepsi \(ActivityWatch/));
    fireEvent.click(card('activitywatch').getByRole('button', { name: 'Kaydet ve aç' }));
    await card('activitywatch').findByText('Kaydedildi ve açıldı.', undefined, T);
    expect(called('PUT', '/v1/sources/activitywatch')[0]!.body).toEqual({ enabled: true, backfill_on_first_enable: 'all' });
    expect(card('activitywatch').getByText('Açık')).toBeTruthy();
  });
  it('açık ama kaydedilmemiş kart varken "Devam" sorar: "Atla" kaydetmeden geçer; anahtar etiketi "Ayarla"', async () => {
    await open();
    expect(card('lastfm').getByText('Ayarla')).toBeTruthy();
    expect(screen.queryByText('Şimdi bağla')).toBeNull();
    toggle('listenbrainz');
    click('Devam');
    expect((await screen.findByTestId('sources-unsaved')).textContent).toBe('ListenBrainz kaynağını açtın ama kaydetmedin. Kaydedip devam mı edelim, yoksa atlayalım mı?');
    expect(called('PUT', '/v1/sources/listenbrainz')).toHaveLength(0);
    click('Atla');
    await heading('Her şey hazır');
    expect(called('PUT', '/v1/sources/listenbrainz')).toHaveLength(0);
  });
  it('"Kaydet ve devam et": geçerli kart kaydedilir ve sihirbaz ilerler; eksik alanda kartta kalınır', async () => {
    await open();
    toggle('listenbrainz');
    click('Devam');
    click('Kaydet ve devam et');
    expect((await card('listenbrainz').findAllByText('Bu alan zorunlu.', undefined, T)).length).toBeGreaterThan(0);
    expect(screen.getByRole('heading', { name: 'Hangi kaynakları bağlayalım?' })).toBeTruthy();
    expect(called('PUT', '/v1/sources/listenbrainz')).toHaveLength(0);
    fireEvent.change(card('listenbrainz').getByLabelText('Kullanıcı adı'), { target: { value: 'lb' } });
    click('Devam');
    click('Kaydet ve devam et');
    await heading('Her şey hazır');
    expect(called('PUT', '/v1/sources/listenbrainz')[0]!.body).toMatchObject({ enabled: true, username: 'lb' });
  });
  it('Last.fm: boş/geçersiz alan kaydı engeller; test aday alanlarla gider; kayıt sır göndermez-sızdırmaz, alan temizlenir', async () => {
    await open();
    toggle('lastfm');
    fireEvent.click(card('lastfm').getByRole('button', { name: 'Kaydet ve aç' }));
    expect(card('lastfm').getAllByText('Bu alan zorunlu.').length).toBe(2);
    expect(called('PUT', '/v1/sources/lastfm')).toHaveLength(0);
    fireEvent.change(card('lastfm').getByLabelText('Kullanıcı adı'), { target: { value: 'hatali' } });
    fireEvent.change(card('lastfm').getByLabelText('Erişim anahtarı (API key)'), { target: { value: 'kisa' } });
    fireEvent.click(card('lastfm').getByRole('button', { name: 'Kaydet ve aç' }));
    expect(card('lastfm').getByText('Biçim geçerli değil.')).toBeTruthy();
    const key = 'a'.repeat(32);
    fireEvent.change(card('lastfm').getByLabelText('Erişim anahtarı (API key)'), { target: { value: key } });
    fireEvent.click(card('lastfm').getByRole('button', { name: 'Bağlantıyı dene' }));
    expect(await card('lastfm').findByText(/Kullanıcı bulunamadı/, undefined, T)).toBeTruthy();
    expect(called('POST', '/v1/sources/lastfm/test')[0]!.body).toEqual({ username: 'hatali', api_key: key });
    expect(called('PUT', '/v1/sources/lastfm')).toHaveLength(0);
    fireEvent.change(card('lastfm').getByLabelText('Kullanıcı adı'), { target: { value: 'ornek' } });
    fireEvent.click(card('lastfm').getByLabelText('Son 1 yıl'));
    fireEvent.click(card('lastfm').getByRole('button', { name: 'Kaydet ve aç' }));
    await card('lastfm').findByText(/Kaydedildi ve açıldı/, undefined, T);
    expect(called('PUT', '/v1/sources/lastfm')[0]!.body).toEqual({ enabled: true, username: 'ornek', api_key: key, backfill_on_first_enable: 'days', backfill_days: 365 });
    expect((card('lastfm').getByLabelText('Erişim anahtarı (API key)') as HTMLInputElement).value).toBe('');
    expect(document.body.textContent).not.toContain(key);
  });
  it('müzik tek seçim: ikinci müzik kartı açılınca ilki kapanır; kaydederken başka kaynak açıksa replace_music_source gider', async () => {
    await open();
    toggle('lastfm');
    fireEvent.change(card('lastfm').getByLabelText('Kullanıcı adı'), { target: { value: 'ornek' } });
    fireEvent.change(card('lastfm').getByLabelText('Erişim anahtarı (API key)'), { target: { value: 'b'.repeat(32) } });
    fireEvent.click(card('lastfm').getByRole('button', { name: 'Kaydet ve aç' }));
    await card('lastfm').findByText(/Kaydedildi ve açıldı/, undefined, T);
    toggle('listenbrainz');
    fireEvent.change(card('listenbrainz').getByLabelText('Kullanıcı adı'), { target: { value: 'lb' } });
    fireEvent.change(card('listenbrainz').getByLabelText('User-Agent (isteğe bağlı)'), { target: { value: 'kapi/1.0 (a@b.org)' } });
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
    fireEvent.change(card('tmdb').getByLabelText('Erişim anahtarı (API okuma belirteci)'), { target: { value: 'tmdb-belirteci' } });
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
    fireEvent.change(card('hardcover').getByLabelText('Erişim anahtarı (API belirteci)'), { target: { value: 'tk' } });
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
    fireEvent.change(card('steam').getByLabelText('Erişim anahtarı (Steam Web API)'), { target: { value: 'c'.repeat(32) } });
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

describe('kaynaklar: hata metinleri ve yardım', () => {
  const open = async () => {
    mock({ asama: 'wizard', adim: 'sources' });
    mount();
    await heading('Hangi kaynakları bağlayalım?');
    await screen.findByTestId('src-lastfm', undefined, T);
  };
  const card = (key: string) => within(screen.getByTestId(`src-${key}`));
  const toggle = (key: string) => fireEvent.click(card(key).getByRole('switch'));
  /** Verilen yola gelen PUT'a verilen yanıtı döndürür. */
  const stubPut = (path: string, status: number, body: unknown) => {
    const inner = globalThis.fetch;
    vi.stubGlobal('fetch', (input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
      if (url === path && init?.method === 'PUT') return Promise.resolve(new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } }));
      return inner(input, init);
    });
  };

  it('yaygın kaynaklar önce, diğerleri "Daha fazla kaynak" altında; Maloja/Koito sunucu ister; Last.fm Pro notu', async () => {
    await open();
    const common = within(screen.getByTestId('sources-common'));
    expect(common.getAllByTestId(/^src-/).map((e) => e.getAttribute('data-testid'))).toEqual(['src-activitywatch', 'src-listenbrainz', 'src-trakt', 'src-steam', 'src-lastfm']);
    const more = screen.getByText('Daha fazla kaynak').closest('details')!;
    expect(more.open).toBe(false);
    for (const k of ['maloja', 'koito', 'hardcover', 'tmdb', 'superproductivity']) expect(more.querySelector(`[data-testid="src-${k}"]`)).toBeTruthy();
    expect(card('maloja').getByText('Kendi sunucun gerekir', { selector: '.k-setup-badge' })).toBeTruthy();
    expect(card('koito').getByText('Kendi sunucun gerekir', { selector: '.k-setup-badge' })).toBeTruthy();
    expect(card('lastfm').getByText(/Aralık 2026’dan beri Pro üyelik ister/)).toBeTruthy();
  });
  it('"Nereden alırım?": resmî sayfa bağlantısı ve adımlar; Trakt yönlendirme değeri kopyalanabilir', async () => {
    await open();
    const urls: Record<string, string> = {
      lastfm: 'https://www.last.fm/api/account/create', steam: 'https://steamcommunity.com/dev/apikey', hardcover: 'https://hardcover.app/account/api',
      tmdb: 'https://www.themoviedb.org/settings/api', trakt: 'https://trakt.tv/oauth/applications/new',
    };
    for (const [k, url] of Object.entries(urls)) {
      toggle(k);
      expect(card(k).getByText('Nereden alırım?')).toBeTruthy();
      const a = card(k).getAllByRole('link').find((l) => l.getAttribute('href') === url)!;
      expect(a.getAttribute('target')).toBe('_blank');
      expect(a.getAttribute('rel')).toMatch(/noopener/);
    }
    expect((card('trakt').getByLabelText('Redirect URI') as HTMLInputElement).value).toBe('urn:ietf:wg:oauth:2.0:oob');
  });
  it('ListenBrainz User-Agent alanı "Gelişmiş" altındadır', async () => {
    await open();
    toggle('listenbrainz');
    const adv = card('listenbrainz').getByText('Gelişmiş (isteğe bağlı)').closest('details')!;
    expect(adv.open).toBe(false);
    expect(adv.querySelector('input')).toBeTruthy();
    expect(card('listenbrainz').getByLabelText('Kullanıcı adı').closest('details')).toBeNull();
  });
  it('FIELD_INVALID: bilinen reason kendi metniyle, bilinmeyen reason sunucunun kısa detail metniyle; Trakt kodları nedenine eşlenir', async () => {
    await open();
    toggle('listenbrainz');
    fireEvent.change(card('listenbrainz').getByLabelText('Kullanıcı adı'), { target: { value: 'lb' } });
    stubPut('/v1/sources/listenbrainz', 400, { code: 'FIELD_INVALID', detail: 'x', reason: 'listenbrainz_username_required' });
    fireEvent.click(card('listenbrainz').getByRole('button', { name: 'Kaydet ve aç' }));
    expect(await card('listenbrainz').findByText('ListenBrainz kullanıcı adını yaz.', undefined, T)).toBeTruthy();
    stubPut('/v1/sources/listenbrainz', 400, { code: 'FIELD_INVALID', detail: 'Bu kullanıcı adı geçerli bir ListenBrainz adı değil.', reason: 'baska' });
    fireEvent.click(card('listenbrainz').getByRole('button', { name: 'Kaydet ve aç' }));
    expect(await card('listenbrainz').findByText('Bu kullanıcı adı geçerli bir ListenBrainz adı değil.', undefined, T)).toBeTruthy();

    toggle('trakt');
    fireEvent.change(card('trakt').getByLabelText('Client ID'), { target: { value: 'x' } });
    stubPut('/v1/sources/trakt', 400, { code: 'TRAKT_INVALID_CLIENT', detail: 'trakt_invalid_client' });
    fireEvent.click(card('trakt').getByRole('button', { name: 'Kaydet ve bağlan' }));
    expect(await card('trakt').findByText('Anahtar ya da belirteç kabul edilmedi.', undefined, T)).toBeTruthy();
    stubPut('/v1/sources/trakt', 400, { code: 'TRAKT_UNAVAILABLE', detail: 'trakt_unavailable' });
    fireEvent.click(card('trakt').getByRole('button', { name: 'Kaydet ve bağlan' }));
    expect(await card('trakt').findByText('Servise ulaşılamıyor ya da isteği kabul etmedi.', undefined, T)).toBeTruthy();
    stubPut('/v1/sources/trakt', 400, { code: 'TRAKT_RATE_LIMITED', detail: 'trakt_rate_limited' });
    fireEvent.click(card('trakt').getByRole('button', { name: 'Kaydet ve bağlan' }));
    expect(await card('trakt').findByText(/istek sınırına ulaşıldı/, undefined, T)).toBeTruthy();
  });
  it('Trakt: kayıt başarılı ama cihaz kodu alınamazsa kart "Açık" demez, hesabın bağlanmadığını söyler', async () => {
    await open();
    toggle('trakt');
    fireEvent.change(card('trakt').getByLabelText('Client ID'), { target: { value: 'istemci' } });
    const inner = globalThis.fetch;
    vi.stubGlobal('fetch', (input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
      if (url === '/v1/sources/trakt/auth' && String(init?.method).toUpperCase() === 'POST') return Promise.resolve(new Response(JSON.stringify({ code: 'TRAKT_UNAVAILABLE', detail: 'trakt_unavailable' }), { status: 400, headers: { 'content-type': 'application/json' } }));
      return inner(input, init);
    });
    fireEvent.click(card('trakt').getByRole('button', { name: 'Kaydet ve bağlan' }));
    expect(await card('trakt').findByText(/Client ID kaydedildi ama Trakt hesabın bağlanamadı/, undefined, T)).toBeTruthy();
    expect(card('trakt').getByText('Hesap bağlanmadı')).toBeTruthy();
    expect(card('trakt').queryByText('Açık')).toBeNull();
  });
  it('geçmiş seçimi "Eski kayıtlar da gelsin mi?" başlığı taşır', async () => {
    await open();
    toggle('lastfm');
    expect(card('lastfm').getByText('Eski kayıtlar da gelsin mi?')).toBeTruthy();
  });
});

describe('parola ve kurtarma: yeni davranışlar', () => {
  it('parola göster/gizle, canlı karakter sayacı; cihaz adı ve saat dilimi "Gelişmiş" altında', async () => {
    mock();
    mount();
    await heading('kapi’ye hoş geldin');
    click('Bu bilgisayara kur');
    await heading('Kasanın parolasını belirle');
    expect(screen.getByTestId('pw-count').textContent).toBe('0 / 8 karakter');
    type(/^Parola \(en az/, '1234567');
    expect(screen.getByTestId('pw-count').textContent).toBe('7 / 8 karakter');
    type(/^Parola \(en az/, '1234567🔑');
    expect(screen.getByTestId('pw-count').textContent).toMatch(/✓/);
    expect((screen.getByLabelText(/^Parola \(en az/) as HTMLInputElement).type).toBe('password');
    click('Parolayı göster');
    expect((screen.getByLabelText(/^Parola \(en az/) as HTMLInputElement).type).toBe('text');
    expect((screen.getByLabelText('Parola (tekrar)') as HTMLInputElement).type).toBe('text');
    click('Parolayı gizle');
    expect((screen.getByLabelText(/^Parola \(en az/) as HTMLInputElement).type).toBe('password');
    expect(screen.getByLabelText('Bu cihazın adı').closest('details')!.open).toBe(false);
    expect(screen.getByLabelText('Saat dilimi').closest('details')).toBe(screen.getByLabelText('Bu cihazın adı').closest('details'));
  });
  it('kurtarma anahtarı: metin dosyası olarak kaydet ve yazdır', async () => {
    mock();
    mount();
    await toRecovery();
    const blobs: Blob[] = [];
    const create = vi.fn((b: Blob) => { blobs.push(b); return 'blob:http://localhost/x'; });
    Object.defineProperty(URL, 'createObjectURL', { value: create, configurable: true });
    Object.defineProperty(URL, 'revokeObjectURL', { value: vi.fn(), configurable: true });
    const clicked: string[] = [];
    const orig = HTMLAnchorElement.prototype.click;
    HTMLAnchorElement.prototype.click = function (this: HTMLAnchorElement) { clicked.push(this.download); };
    try {
      click('Metin dosyası olarak kaydet');
    } finally {
      HTMLAnchorElement.prototype.click = orig;
    }
    expect(clicked).toEqual(['kapi-kurtarma-anahtari.txt']);
    expect(await blobs[0]!.text()).toContain(KEY);
    expect(screen.getByText(/indirilenler klasörüne kaydedildi/)).toBeTruthy();
    const print = vi.fn();
    vi.stubGlobal('print', print);
    click('Yazdır');
    expect(print).toHaveBeenCalled();
    expect(document.querySelector('.k-setup-print pre')!.textContent).toBe(KEY);
    // mevcut onay akışı değişmedi
    await confirmKey();
    await heading('Kasa kendiliğinden açılsın mı?');
  });
  it('cihaz anahtarı: kısa açık/kapalı cümlesi ve "Daha fazla bilgi"', async () => {
    mock();
    mount();
    await toRecovery();
    await confirmKey();
    await heading('Kasa kendiliğinden açılsın mı?');
    expect(screen.getByText(/Açıksa: kapi bilgisayar açılınca kendisi açılır\. Kapalıysa: her açılışta parolanı yazarsın\./)).toBeTruthy();
    expect(screen.getByText('Daha fazla bilgi').closest('details')!.open).toBe(false);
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
      // Kilit ekranı: adım şeridi ve boş sol sütun yok (tek sütun).
      expect(document.querySelector('.k-setup-rail')).toBeNull();
      expect(document.querySelector('.k-setup-progress')).toBeNull();
      expect(document.querySelector('.k-setup')?.getAttribute('data-rail')).toBeNull();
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
    await confirmKey('E-7UKS');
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
    expect(screen.getByText('Ayrıntı')).toBeTruthy();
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
  it('karşılama → kasa → kurtarma → otomatik açılış → kaynaklar → bitir', async () => {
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

describe('VDS seçimi (K34)', () => {
  /** Karşılamada "VDS'ye bağla" → kasa → kurtarma → cihaz anahtarı → "VDS'ye bağlan" adımı. */
  async function toVds() {
    mock();
    mount();
    await heading('kapi’ye hoş geldin');
    fireEvent.click(screen.getByRole('radio', { name: /VDS’ye bağla/ }));
    click('VDS’ye bağlanarak kur');
    await heading('Kasanın parolasını belirle');
    type(/^Parola \(en az/, PASSWORD);
    type('Parola (tekrar)', PASSWORD);
    click('Kasayı oluştur');
    await heading('Kurtarma anahtarın');
    await confirmKey();
    await heading('Kasa kendiliğinden açılsın mı?');
    click('Otomatik açılışı etkinleştir');
    await heading('VDS’ye bağlan');
  }

  it('mutlu yol: katılım → okuma biçimi (parolasız) → yalnız yerel kaynaklar → bitir', async () => {
    await toVds();
    expect(within(screen.getByRole('list', { name: 'Kurulum adımları' })).getByText('VDS').getAttribute('aria-current')).toBe('step');
    click('Gelişmiş: elle yapıştır');
    type('Davet', 'DAVET-123');
    type('VDS’in parmak izi', 'ab12 cd34');
    click('İsteği oluştur');
    await screen.findByLabelText('İstek metni', undefined, T);
    type('VDS’ten gelen teklif', 'TEKLIF');
    click('Onay metnini üret');
    await screen.findByLabelText('Onay metni', undefined, T);
    type('VDS’ten gelen tamamlama', 'TAMAM');
    click('Katılımı tamamla');
    await screen.findByLabelText('VDS adresi', undefined, T);
    type('VDS adresi', 'https://vds.example.test');
    fireEvent.click(within(screen.getByLabelText('VDS adresi').closest('form')!).getByRole('button', { name: 'Bağlan' }));
    await screen.findByText('Bağlandın', undefined, T);
    expect(screen.getByText(/ActivityWatch izni/)).toBeTruthy();
    expect((await screen.findByRole('radio', { name: /Önbellek/ }, T) as HTMLInputElement).checked).toBe(true);
    fireEvent.click(screen.getByRole('radio', { name: /Tam kopya/ }));
    click('Vazgeç');
    expect(called('PUT', '/v1/vds/read-mode')).toHaveLength(0);
    click('Devam');
    await heading('Hangi kaynakları bağlayalım?');
    expect(within(await screen.findByTestId('sources-common', undefined, T)).getAllByTestId(/^src-/).map((e) => e.dataset.testid)).toEqual(['src-activitywatch', 'src-superproductivity']);
    expect(screen.queryByTestId('src-lastfm')).toBeNull();
    expect(screen.getByText(/VDS panelinde açarsın/)).toBeTruthy();
    expect(screen.getByText(/ActivityWatch izni/)).toBeTruthy();
    await clickReady(/Atla, sonra/);
    await heading('Her şey hazır');
    expect(screen.getByText('VDS’ye bağlandı')).toBeTruthy();
    expect(screen.getByText('Hesap kaynaklarını VDS panelinde açarsın.')).toBeTruthy();
    click('Kurulumu bitir');
    await heading('kapi başlatılıyor…');
    expect(screen.getByText(/VDS sayfasından değiştirebilirsin/)).toBeTruthy();
    const seq = calls.filter((c) => c.method !== 'GET').map((c) => `${c.method} ${c.url}`);
    expect(seq).toContain('POST /v1/sync/join');
    expect(seq).toContain('PUT /v1/sync/push-target');
  });

  it('okuma biçimi tam kopya seçilip onaylanırsa kurulum oturumuyla yazılır', async () => {
    await toVds();
    // katılımı adres adımına kadar hızla getir
    click('Gelişmiş: elle yapıştır');
    type('Davet', 'D'); type('VDS’in parmak izi', 'ab');
    click('İsteği oluştur');
    await screen.findByLabelText('İstek metni', undefined, T);
    type('VDS’ten gelen teklif', 'T'); click('Onay metnini üret');
    await screen.findByLabelText('Onay metni', undefined, T);
    type('VDS’ten gelen tamamlama', 'C'); click('Katılımı tamamla');
    await screen.findByLabelText('VDS adresi', undefined, T);
    type('VDS adresi', 'https://vds.example.test');
    fireEvent.click(within(screen.getByLabelText('VDS adresi').closest('form')!).getByRole('button', { name: 'Bağlan' }));
    fireEvent.click(await screen.findByRole('radio', { name: /Tam kopya/ }, T));
    click('Tam kopyaya geç');
    await waitFor(() => expect(called('PUT', '/v1/vds/read-mode')[0]?.body).toEqual({ read_mode: 'full' }), T);
  });

  it('"Şimdilik atla": yerel olarak sürer, tam kaynak listesi gelir, VDS izi kalmaz', async () => {
    await toVds();
    click('Şimdilik atla, yalnız bu bilgisayar');
    await heading('Hangi kaynakları bağlayalım?');
    await screen.findByTestId('src-lastfm', undefined, T);
    expect(within(screen.getByRole('list', { name: 'Kurulum adımları' })).queryByText('VDS')).toBeNull();
    await clickReady(/Atla, sonra/);
    await heading('Her şey hazır');
    expect(screen.queryByText('VDS’ye bağlandı')).toBeNull();
    expect(called('POST', '/v1/sync/join')).toHaveLength(0);
  });

  it('yerel seçimde VDS adımı hiç çıkmaz', async () => {
    mock();
    mount();
    await toRecovery();
    await confirmKey();
    await heading('Kasa kendiliğinden açılsın mı?');
    click('Otomatik açılışı etkinleştir');
    await heading('Hangi kaynakları bağlayalım?');
    await screen.findByTestId('src-lastfm', undefined, T);
  });

  it('yarıda açılış: VDS\'ye bağlı bilgisayarda kaynaklar yalnız yerel; yarım katılım VDS adımına döner', async () => {
    mock({ asama: 'wizard', adim: 'sources', vds: 'vds' });
    mount();
    await heading('Hangi kaynakları bağlayalım?');
    await screen.findByTestId('src-activitywatch', undefined, T);
    expect(screen.queryByTestId('src-lastfm')).toBeNull();
    cleanup();
    mock({ asama: 'wizard', adim: 'sources', vds: 'pairing' });
    mount();
    await heading('VDS’ye bağlan');
    await screen.findByLabelText('VDS’ten gelen teklif', undefined, T);
  });

  it('kilitli kasa açma (resume): açılış devamıyla aynı VDS yönlendirmesini ve yerel kaynak kısıtını uygular', async () => {
    mock({ asama: 'resume', adim: 'sources', vds: 'pairing' });
    mount();
    await heading('Kurulumu sürdür');
    type('Kasa parolası', 'dogru-parola-12');
    click('Kasayı aç');
    await heading('VDS’ye bağlan');
    await screen.findByLabelText('VDS’ten gelen teklif', undefined, T);
    expect(called('GET', '/v1/setup/wizard')).toHaveLength(1);
    expect(called('GET', '/v1/vds').length).toBeGreaterThanOrEqual(1);

    cleanup();
    mock({ asama: 'resume', adim: 'sources', vds: 'vds' });
    mount();
    await heading('Kurulumu sürdür');
    type('Kasa parolası', 'dogru-parola-12');
    click('Kasayı aç');
    await heading('Hangi kaynakları bağlayalım?');
    await screen.findByTestId('src-activitywatch', undefined, T);
    expect(screen.queryByTestId('src-lastfm')).toBeNull();
  });
});
