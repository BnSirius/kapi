// K59 (Ö10): bağlantı koduyla otomatik bağlanma. Yapay harness mock'u (TAMAMEN YAPAY veri); gerçek servise istek yoktur.
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { MemoryRouter } from 'react-router';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { setLang } from '../../lib/i18n';
import { installMock } from '../_overviewMock';
import { AutoJoin, JOIN_LIMIT_MS } from './AutoJoin';
import { JoinFlow } from './JoinFlow';
import { VdsPage } from './VdsPage';
import { retryInText } from './vdsText';

vi.setConfig({ testTimeout: 20_000 });
const T = { timeout: 5000 };
interface Call { method: string; url: string; body: unknown }
let calls: Call[] = [];

function mock(options: Record<string, string> = {}) {
  installMock({ gecikme: '0', ...options });
  calls = [];
  const inner = globalThis.fetch;
  vi.stubGlobal('fetch', (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
    calls.push({ method: String(init?.method ?? 'GET').toUpperCase(), url, body: typeof init?.body === 'string' ? JSON.parse(init.body) : undefined });
    return inner(input, init);
  });
}
const steps = () => calls.filter((c) => c.method === 'POST' && c.url === '/v1/sync/join-step');
const click = (name: string | RegExp) => fireEvent.click(screen.getByRole('button', { name }));
const type = (label: string | RegExp, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } });
const found = (text: string | RegExp) => screen.findByText(text, undefined, T);
const connect = (code = 'kapi-connect-v1:YAPAY') => { type('Bağlantı kodu', code); click('Kodla bağlan'); };

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  setLang('tr');
});

describe('bağlantı koduyla bağlanma', () => {
  it('varsayılan görünüm tek kod alanıdır; kod gövdede `connect` olarak gider, parmak izleri gösterilir', async () => {
    mock();
    const onConnected = vi.fn();
    render(<JoinFlow pollMs={5} onConnected={onConnected} />);
    expect(screen.queryByLabelText('Davet')).toBeNull();
    connect('  kapi-connect-v1:YAPAY  ');
    await found('VDS panelinde onayla');
    expect(calls.filter((c) => c.url === '/v1/sync/join')[0]!.body).toEqual({ connect: 'kapi-connect-v1:YAPAY' });
    expect(screen.getByText('Bilgisayarın parmak izi')).toBeTruthy();
    expect(screen.getByText('VDS’nin (sunucunun) parmak izi')).toBeTruthy();
    expect(screen.getByText('5FB3AB56 5FB4498D 5FB4E7C4 5FB585FB 5FB62432 5FB6C269 5FB760A0 5FB7FED7')).toBeTruthy();
    expect(screen.getByText('2344B7F4 2345562B 2345F462 23469299 234730D0 2347CF07 23486D3E 23490B75')).toBeTruthy();
    expect(screen.getByText('850D3E43 850DDC7A 850E7AB1 850F18E8 850FB71F 85105556 8510F38D 851191C4')).toBeTruthy(); // anahtar anlaşması: yalnız "Gelişmiş" altında
    expect((screen.queryByLabelText('Bağlantı kodu') as HTMLTextAreaElement | null)).toBeNull();
    await found('Bağlandın');
    expect(onConnected).toHaveBeenCalledTimes(1);
    expect(onConnected.mock.calls[0]![0]).toMatchObject({ url: 'https://vds.example.test', server_device_id: 'dev_srv00001' });
  });

  it('waiting birkaç tur sürer, sonra done (adres adımı yok)', async () => {
    mock();
    render(<JoinFlow pollMs={5} />);
    connect();
    await found('Bağlandın');
    expect(steps()).toHaveLength(4);
    expect(calls.some((c) => c.url === '/v1/sync/push-target')).toBe(false);
  });

  it('boş kod sunucuya gitmez', async () => {
    mock();
    render(<JoinFlow pollMs={5} />);
    click('Kodla bağlan');
    await found('Bağlantı kodunu yapıştır.');
    expect(calls.filter((c) => c.url === '/v1/sync/join')).toHaveLength(0);
  });

  it.each([
    ['reddedildi', /VDS sahibi bu bilgisayarı reddetti/],
    ['doldu', /süresi doldu/],
    ['bilinmiyor', /VDS bu bağlantı kodunu tanımıyor/],
  ])('failed (%s): anlaşılır metin, yoklama durur, yeniden denenebilir', async (katilim, re) => {
    mock({ katilim });
    render(<JoinFlow pollMs={5} />);
    connect();
    expect(await screen.findByText(re, undefined, T)).toBeTruthy();
    expect(document.body.textContent).not.toMatch(/PAIR_/);
    const n = steps().length;
    await new Promise((r) => setTimeout(r, 60));
    expect(steps()).toHaveLength(n);
    expect(screen.getByLabelText('Bağlantı kodu')).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Kodla bağlan' })).toBeTruthy();
  });

  it('İngilizce metin', async () => {
    setLang('en');
    mock({ katilim: 'reddedildi' });
    render(<JoinFlow pollMs={5} />);
    type('Connection code', 'x');
    click('Connect with code');
    expect(await screen.findByText(/The owner of your server rejected this computer/, undefined, T)).toBeTruthy();
  });

  it('bayat kod (409 PAIR_UNKNOWN) başlangıçta anlaşılır gösterilir, yoklama başlamaz', async () => {
    mock();
    render(<JoinFlow pollMs={5} />);
    connect('yanlis');
    expect(await screen.findByText(/VDS bu bağlantı kodunu tanımıyor/, undefined, T)).toBeTruthy();
    expect(steps()).toHaveLength(0);
  });

  it('VDS ulaşılamıyorsa (503) "yeniden deneniyor" gösterir ve kendiliğinden sürer', async () => {
    mock({ katilim: 'ulasilamaz' });
    render(<JoinFlow pollMs={5} />);
    connect();
    await found('VDS’ye ulaşılamıyor, yeniden deneniyor…');
    await found('Bağlandın');
    expect(steps().length).toBeGreaterThanOrEqual(5);
  });

  it('başlangıçta VDS ulaşılamıyorsa kod yeniden gönderilebilir', async () => {
    mock();
    render(<JoinFlow pollMs={5} />);
    connect('ulasilamaz');
    await found(/VDS’ye ulaşılamıyor\. İnternetini kontrol/);
    expect(screen.getByRole('button', { name: 'Kodla bağlan' })).toBeTruthy();
  });

  it('Vazgeç yoklamayı durdurur', async () => {
    mock();
    render(<JoinFlow pollMs={40} />);
    connect();
    await found('VDS panelinde onayla');
    click('Vazgeç');
    const n = steps().length;
    await new Promise((r) => setTimeout(r, 150));
    expect(steps()).toHaveLength(n);
    expect(screen.getByLabelText('Bağlantı kodu')).toBeTruthy();
  });

  it('bileşen kapanınca yoklama durur (zamanlayıcı sızıntısı yok)', async () => {
    mock();
    const { unmount } = render(<JoinFlow pollMs={20} />);
    connect();
    await found('VDS panelinde onayla');
    unmount();
    const n = steps().length;
    await new Promise((r) => setTimeout(r, 150));
    expect(steps()).toHaveLength(n);
  });

  it('gelişmiş elle yapıştırma yolu erişilebilir, geri dönülebilir', async () => {
    mock();
    render(<JoinFlow pollMs={5} />);
    click('Gelişmiş: elle yapıştır');
    expect(screen.getByRole('heading', { name: '1 · Daveti gir' })).toBeTruthy();
    expect(screen.getByLabelText('Davet')).toBeTruthy();
    click('Bağlantı koduyla bağlan');
    expect(screen.getByLabelText('Bağlantı kodu')).toBeTruthy();
  });

  it('VDS sayfasında Bağlan → kodla bağlan → onay bekleniyor', async () => {
    mock();
    render(<MemoryRouter><VdsPage /></MemoryRouter>);
    await found('Bu bilgisayar bir VDS’ye bağlı değil');
    click('Bağlan');
    await screen.findByLabelText('Bağlantı kodu', undefined, T);
    connect();
    await found('VDS panelinde onayla');
  });
});

// Ulaşılamayan VDS: geri çekilme, süre sınırı, yeniden dene (sahte zamanlayıcı, betikli yapay yanıtlar; gerçek servis yok).
describe('VDS ulaşılamazken yoklama', () => {
  const json = (status: number, body: unknown) => new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });
  const U = () => json(503, { code: 'VDS_UNAVAILABLE', message: 'yok' });
  const W = () => json(200, { state: 'waiting' });
  let stepTimes: number[] = [];
  let script: Array<() => Response> = [];
  let ended: () => Response;

  function setup(onDone = vi.fn()) {
    vi.useFakeTimers();
    stepTimes = [];
    ended = U;
    vi.stubGlobal('fetch', (input: RequestInfo | URL) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
      if (url === '/v1/sync/join') return Promise.resolve(json(200, { auto: true, sign_fingerprint: 'a', kx_fingerprint: 'b', owner_fingerprint: 'c' }));
      if (url === '/v1/sync/join-step') {
        stepTimes.push(Date.now());
        return Promise.resolve((script.shift() ?? ended)());
      }
      return Promise.reject(new Error('beklenmeyen istek ' + url));
    });
    render(<AutoJoin pollMs={3000} onDone={onDone} onAdvanced={() => {}} />);
    fireEvent.change(screen.getByLabelText('Bağlantı kodu'), { target: { value: 'x' } });
    fireEvent.click(screen.getByRole('button', { name: 'Kodla bağlan' }));
    return onDone;
  }
  const adv = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
  const gaps = () => stepTimes.slice(1).map((t, i) => t - stepTimes[i]!);

  afterEach(() => { vi.useRealTimers(); });

  it('ardışık 503\'te aralık 6, 12, 30 sn olur ve 30 sn tavanda kalır; kalan süre gösterilir', async () => {
    script = [];
    setup();
    await adv(0);
    expect(stepTimes).toHaveLength(1);
    expect(screen.getByText('6 sn sonra yeniden denenecek (1. deneme).')).toBeTruthy();
    await adv(2000);
    expect(screen.getByText('4 sn sonra yeniden denenecek (1. deneme).')).toBeTruthy();
    expect(screen.getByText('VDS’ye ulaşılamıyor, yeniden deneniyor…').closest('[aria-live="polite"]')).toBeTruthy();
    await adv(120_000);
    expect(gaps().slice(0, 5)).toEqual([6000, 12_000, 30_000, 30_000, 30_000]);
  });

  it('başarılı yanıttan sonra aralık normale (3 sn) döner, uyarı kalkar', async () => {
    script = [U, U, W, W, U];
    setup();
    await adv(0);
    await adv(6000 + 12_000);
    expect(stepTimes).toHaveLength(3);
    expect(screen.queryByText('VDS’ye ulaşılamıyor, yeniden deneniyor…')).toBeNull();
    await adv(3000);
    await adv(3000);
    expect(gaps()).toEqual([6000, 12_000, 3000, 3000]);
    expect(screen.getByText('6 sn sonra yeniden denenecek (1. deneme).')).toBeTruthy();
  });

  it('süre dolunca yoklama durur, uzun süredir ulaşılamıyor metni ve Yeniden dene çıkar', async () => {
    script = [];
    setup();
    await adv(0);
    await adv(JOIN_LIMIT_MS + 60_000);
    expect(screen.getByText(/VDS’ye uzun süredir ulaşılamıyor; VDS’nin çalıştığını kontrol et, sonra yeniden dene\./)).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Yeniden dene' })).toBeTruthy();
    expect(screen.queryByText('Onay bekleniyor…')).toBeNull();
    const n = stepTimes.length;
    expect(stepTimes[n - 1]! - stepTimes[0]!).toBeLessThan(JOIN_LIMIT_MS);
    await adv(10 * 60_000);
    expect(stepTimes).toHaveLength(n);
  });

  it('İngilizce geri sayım metni', () => {
    setLang('en');
    expect(retryInText(12, 3)).toBe('Retrying in 12 s (attempt 3).');
    expect(retryInText(0, 3)).toBe('Retrying (attempt 3)…');
  });

  it('Yeniden dene akışı baştan başlatır (aralık ve süre sıfırlanır); sonra done', async () => {
    script = [];
    const onDone = setup();
    await adv(0);
    await adv(JOIN_LIMIT_MS + 60_000);
    const before = stepTimes.length;
    script = [U, U, () => json(200, { state: 'done', push: null })];
    fireEvent.click(screen.getByRole('button', { name: 'Yeniden dene' }));
    await adv(0);
    expect(stepTimes).toHaveLength(before + 1);
    expect(screen.queryByText(/uzun süredir/)).toBeNull();
    await adv(6000);
    await adv(12_000);
    expect(onDone).toHaveBeenCalledWith(null);
    expect(gaps().slice(-2)).toEqual([6000, 12_000]);
  });

  it('bileşen kapanınca (geri sayım sürerken) başka istek gitmez', async () => {
    script = [];
    setup();
    await adv(0);
    cleanup();
    const n = stepTimes.length;
    await adv(120_000);
    expect(stepTimes).toHaveLength(n);
  });
});
