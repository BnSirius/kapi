// VDS sayfası: harness mock'u (scripts/app-harness/mock.js, TAMAMEN YAPAY veri) fetch yerine konur; gerçek servise istek yoktur.
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { MemoryRouter } from 'react-router';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { VdsStatus } from '../../api/setup';
import { setLang } from '../../lib/i18n';
import { installMock } from '../_overviewMock';
import { JoinFlow } from './JoinFlow';
import { VdsPage } from './VdsPage';

vi.setConfig({ testTimeout: 20_000 });
const T = { timeout: 5000 };
interface Call { method: string; url: string; body: unknown }
let calls: Call[] = [];

function mock(options: Record<string, string> = {}, override?: (method: string, url: string) => Response | undefined) {
  installMock({ gecikme: '0', ...options });
  calls = [];
  const inner = globalThis.fetch;
  vi.stubGlobal('fetch', (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
    const method = String(init?.method ?? 'GET').toUpperCase();
    calls.push({ method, url, body: typeof init?.body === 'string' ? JSON.parse(init.body) : undefined });
    return Promise.resolve(override?.(method, url) ?? inner(input, init));
  });
}
function mockVdsStatus(patch: Partial<VdsStatus>) {
  mock({ vds: 'vds' });
  const inner = globalThis.fetch;
  vi.stubGlobal('fetch', async (input: RequestInfo | URL, init?: RequestInit) => {
    const response = await inner(input, init);
    if (input !== '/v1/vds') return response;
    const status = (await response.json()) as VdsStatus;
    return Response.json({ ...status, ...patch });
  });
}
const mount = () => render(<MemoryRouter><VdsPage /></MemoryRouter>);
const called = (method: string, url: string) => calls.filter((c) => c.method === method && c.url === url);
const click = (name: string | RegExp) => fireEvent.click(screen.getByRole('button', { name }));
const type = (label: string | RegExp, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } });
const found = (text: string | RegExp) => screen.findByText(text, undefined, T);

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  setLang('tr');
});

describe('durum kartı', () => {
  it('local: bağlı değil + Bağlan; ham JSON yok', async () => {
    mock();
    mount();
    await found('Bu bilgisayar bir VDS’ye bağlı değil');
    expect(document.body.textContent).not.toMatch(/[{]"/);
    click('Bağlan');
    expect(await screen.findByLabelText('Bağlantı kodu', undefined, T)).toBeTruthy();
    click('Gelişmiş: elle yapıştır');
    expect(await screen.findByRole('heading', { name: '1 · Daveti gir' }, T)).toBeTruthy();
    expect(screen.queryByLabelText(/klasör/i)).toBeNull();
  });

  it('vds: adres sunucusu, durum, okuma biçimi', async () => {
    mock({ vds: 'vds' });
    mount();
    await found('Bu bilgisayar bir VDS’ye bağlı');
    expect(screen.getByText('vds.example.test')).toBeTruthy();
    expect(screen.getByText('çalışıyor')).toBeTruthy();
    expect(screen.getByText('sorun yok')).toBeTruthy();
    expect((screen.getByRole('radio', { name: /Önbellek/ }) as HTMLInputElement).checked).toBe(true);
  });

  it('vds: son gönderme hatası Türkçe metne çevrilir', async () => {
    mockVdsStatus({ push_error: 'PUSH_NETWORK' });
    mount();
    expect(await screen.findByText(/VDS’ye ulaşılamıyor/, undefined, T)).toBeTruthy();
    expect(document.body.textContent).not.toContain('PUSH_NETWORK');
  });

  it('vds: bozuk sunucu adresi durum kartını bozmaz', async () => {
    mockVdsStatus({ origin: 'https://[' });
    mount();
    await found('Bu bilgisayar bir VDS’ye bağlı');
    expect(screen.getByText('bilinmiyor')).toBeTruthy();
  });

  it('pairing: istek oluşturulmuş → teklif adımından sürer', async () => {
    mock({ vds: 'pairing' });
    mount();
    await found('Bağlantı yarım kalmış');
    expect(await screen.findByLabelText('VDS’ten gelen teklif', undefined, T)).toBeTruthy();
    expect(screen.getByText('Baştan başla')).toBeTruthy();
  });
});

describe('yarım kalan katılım (Ö12)', () => {
  it('JoinFlow joining ile: kip resume, "yarım kaldı" uyarısı tek; Baştan başla tek kodlu akışa döner (auto)', async () => {
    mock();
    const modes: string[] = [];
    render(<JoinFlow joining="requested" onModeChange={(m) => modes.push(m)} />);
    expect(screen.getAllByText(/Bağlantı yarım kaldı; VDS panelinden yeni bir kod alıp yeniden yapıştır/)).toHaveLength(1);
    expect(modes.at(-1)).toBe('resume');
    click('Baştan başla');
    expect(await screen.findByLabelText('Bağlantı kodu', undefined, T)).toBeTruthy();
    expect(screen.queryByText(/Bağlantı yarım kaldı/)).toBeNull();
    expect(modes.at(-1)).toBe('auto');
  });

  it('EN: "your server" der, VDS demez', async () => {
    setLang('en');
    mock();
    render(<JoinFlow joining="confirmed" />);
    expect(screen.getByText(/get a new code from your server’s panel/)).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Start over' })).toBeTruthy();
  });

  it('elle kip (Gelişmiş) manual bildirir; yeni katılım auto', async () => {
    mock();
    const modes: string[] = [];
    render(<JoinFlow onModeChange={(m) => modes.push(m)} />);
    expect(modes.at(-1)).toBe('auto');
    click('Gelişmiş: elle yapıştır');
    expect(modes.at(-1)).toBe('manual');
  });
});

describe('bağlanma akışı (3 adım + adres)', () => {
  it('mutlu yol: istek → teklif → tamamlama → adres', async () => {
    mock();
    mount();
    await found('Bu bilgisayar bir VDS’ye bağlı değil');
    click('Bağlan');
    click('Gelişmiş: elle yapıştır');
    type('Davet', 'DAVET-123');
    type('VDS’in parmak izi', 'ab12 cd34');
    type(/Bu bilgisayarın adı/, 'Dizüstü');
    click('İsteği oluştur');
    expect(await screen.findByLabelText('İstek metni', undefined, T)).toBeTruthy();
    expect((screen.getByLabelText('İstek metni') as HTMLTextAreaElement).value).toMatch(/^KAPI-ISTEK/);
    expect(screen.getByText('5FB3AB56 5FB4498D 5FB4E7C4 5FB585FB 5FB62432 5FB6C269 5FB760A0 5FB7FED7')).toBeTruthy();
    expect(screen.getByText('850D3E43 850DDC7A 850E7AB1 850F18E8 850FB71F 85105556 8510F38D 851191C4')).toBeTruthy();
    expect(called('POST', '/v1/sync/join')[0]!.body).toEqual({ invite: 'DAVET-123', fingerprint: 'ab12 cd34', name: 'Dizüstü' });

    type('VDS’ten gelen teklif', 'TEKLIF');
    click('Onay metnini üret');
    expect(await screen.findByLabelText('Onay metni', undefined, T)).toBeTruthy();
    expect((screen.getByLabelText('Onay metni') as HTMLTextAreaElement).value).toMatch(/^KAPI-ONAY/);

    type('VDS’ten gelen tamamlama', 'TAMAM');
    click('Katılımı tamamla');
    await screen.findByLabelText('VDS adresi', undefined, T);
    expect(called('POST', '/v1/sync/join-finish')).toHaveLength(1);

    type('VDS adresi', 'https://vds.example.test');
    const form = screen.getByLabelText('VDS adresi').closest('form')!;
    fireEvent.click(within(form).getByRole('button', { name: 'Bağlan' }));
    await found('Bağlandın');
    expect(screen.getByText(/ActivityWatch izni/)).toBeTruthy();
    expect(called('PUT', '/v1/sync/push-target')[0]!.body).toEqual({ url: 'https://vds.example.test' });
    expect(await screen.findByRole('radio', { name: /Önbellek/ }, T)).toBeTruthy();
  });

  it('adres https değilse sunucuya gitmeden anlaşılır uyarı verir', async () => {
    mock();
    render(<JoinFlow startAt="address" />);
    type('VDS adresi', 'http://vds.example.test');
    click('Bağlan');
    expect(await screen.findByText(/https:\/\/ ile başlamalı/, undefined, T)).toBeTruthy();
    expect(called('PUT', '/v1/sync/push-target')).toHaveLength(0);
  });

  it('yanlış parmak izi: kod metni gösterilir, ham kod/JSON değil', async () => {
    mock();
    render(<JoinFlow startAt="invite" />);
    type('Davet', 'D');
    type('VDS’in parmak izi', 'yanlis');
    click('İsteği oluştur');
    expect(await screen.findByText(/Parmak izi uyuşmuyor/, undefined, T)).toBeTruthy();
    expect(document.body.textContent).not.toContain('PAIR_FINGERPRINT');
  });
});

describe('parola kapısı', () => {
  it('PASSWORD_REQUIRED → parola formu → yanlış parola → doğru parola → işlem yeniden denenir', async () => {
    mock({ senaryo: 'yerel', vds: 'vds' });
    mount();
    await found('Bu bilgisayar bir VDS’ye bağlı');
    fireEvent.click(screen.getByRole('radio', { name: /Tam kopya/ }));
    click('Tam kopyaya geç');
    await screen.findByRole('form', { name: 'Parolanı gir' }, T);
    expect(called('PUT', '/v1/vds/read-mode')).toHaveLength(1);

    type('Kasa parolası', 'yanlis');
    click('Giriş yap');
    expect(await screen.findByText('Parola yanlış.', undefined, T)).toBeTruthy();

    type('Kasa parolası', 'dogru-parola');
    click('Giriş yap');
    await waitFor(() => expect((screen.getByRole('radio', { name: /Tam kopya/ }) as HTMLInputElement).checked).toBe(true), T);
    expect(called('PUT', '/v1/vds/read-mode')).toHaveLength(2);
    expect(called('POST', '/v1/panel/login')).toHaveLength(2);
    expect(screen.queryByRole('form', { name: 'Parolanı gir' })).toBeNull();
  });

  it('Vazgeç: işlem yapılmaz, hata gösterilmez', async () => {
    mock({ senaryo: 'yerel', vds: 'vds' });
    mount();
    await found('Bu bilgisayar bir VDS’ye bağlı');
    fireEvent.click(screen.getByRole('radio', { name: /Tam kopya/ }));
    click('Tam kopyaya geç');
    const gate = await screen.findByRole('form', { name: 'Parolanı gir' }, T);
    fireEvent.click(within(gate).getByRole('button', { name: 'Vazgeç' }));
    await waitFor(() => expect(screen.queryByRole('form', { name: 'Parolanı gir' })).toBeNull(), T);
    expect(screen.queryByRole('alert')).toBeNull();
    expect((screen.getByRole('radio', { name: /Önbellek/ }) as HTMLInputElement).checked).toBe(true);
  });
});

describe('okuma biçimi', () => {
  it('tam kopyaya geçiş önce uyarır; vazgeçilince istek gitmez; onayla gider; önbelleğe dönüş uyarısızdır', async () => {
    mock({ vds: 'vds' });
    mount();
    await found('Bu bilgisayar bir VDS’ye bağlı');
    fireEvent.click(screen.getByRole('radio', { name: /Tam kopya/ }));
    expect(screen.getByText(/önbellek yanıtları silinir/)).toBeTruthy();
    click('Vazgeç');
    expect(called('PUT', '/v1/vds/read-mode')).toHaveLength(0);
    fireEvent.click(screen.getByRole('radio', { name: /Tam kopya/ }));
    click('Tam kopyaya geç');
    await waitFor(() => expect((screen.getByRole('radio', { name: /Tam kopya/ }) as HTMLInputElement).checked).toBe(true), T);
    expect(called('PUT', '/v1/vds/read-mode')[0]!.body).toEqual({ read_mode: 'full' });
    fireEvent.click(screen.getByRole('radio', { name: /Önbellek/ }));
    await waitFor(() => expect((screen.getByRole('radio', { name: /Önbellek/ }) as HTMLInputElement).checked).toBe(true), T);
    expect(called('PUT', '/v1/vds/read-mode')).toHaveLength(2);
  });
});

describe('kopyayı sil', () => {
  it('kopya yoksa kart yok; varsa açık onaydan sonra siler ve sayıları gösterir', async () => {
    mock({ vds: 'vds' });
    mount();
    await found('Bu bilgisayar bir VDS’ye bağlı');
    expect(screen.queryByRole('button', { name: 'Bu bilgisayardaki kopyayı sil' })).toBeNull();
    cleanup();

    mock({ vds: 'vds', kopya: 'var' });
    mount();
    fireEvent.click(await screen.findByRole('button', { name: 'Bu bilgisayardaki kopyayı sil' }, T));
    expect(called('DELETE', '/v1/vds/copy')).toHaveLength(0);
    click('Evet, kopyayı sil');
    expect(await found(/840 olay, 210 kullanım kaydı ve 3 anlık görüntü silindi/)).toBeTruthy();
    expect(called('DELETE', '/v1/vds/copy')).toHaveLength(1);
  });

  it('tam kopya açıkken silme düğmesi yok, açıklama var', async () => {
    mock({ vds: 'vds', kopya: 'var' });
    mount();
    await found('Bu bilgisayar bir VDS’ye bağlı');
    fireEvent.click(await screen.findByRole('radio', { name: /Tam kopya/ }, T));
    click('Tam kopyaya geç');
    expect(await found(/Tam kopya açıkken kopya silinemez/)).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Bu bilgisayardaki kopyayı sil' })).toBeNull();
  });

  it('409 COPY_SERVER sade metinle gösterilir', async () => {
    mock({ vds: 'vds', kopya: 'var' }, (m, u) => (m === 'DELETE' && u === '/v1/vds/copy'
      ? new Response(JSON.stringify({ code: 'COPY_SERVER', detail: 'ham' }), { status: 409, headers: { 'Content-Type': 'application/json' } })
      : undefined));
    mount();
    fireEvent.click(await screen.findByRole('button', { name: 'Bu bilgisayardaki kopyayı sil' }, T));
    click('Evet, kopyayı sil');
    expect(await found(/VDS’te tutulan veri kopya değil/)).toBeTruthy();
    expect(document.body.textContent).not.toContain('COPY_SERVER');
  });
});

describe('VDS’de saklanan veri (K47)', () => {
  it('relay yok (alan yok ya da uç yok): bölüm çizilmez', async () => {
    mock({ vds: 'vds', relay: 'yok' });
    mount();
    await found('Bu bilgisayar bir VDS’ye bağlı');
    await waitFor(() => expect(called('GET', '/v1/sync/status').length).toBeGreaterThan(0), T);
    expect(screen.queryByTestId('relay-card')).toBeNull();
    cleanup();
    mock({ vds: 'vds' });
    mount();
    await found('Bu bilgisayar bir VDS’ye bağlı');
    expect(screen.queryByTestId('relay-card')).toBeNull();
  });

  it('normal: saklanan veri, disk çubuğu %25, uyarı yok', async () => {
    mock({ vds: 'vds', relay: 'normal' });
    mount();
    const card = await screen.findByTestId('relay-card', undefined, T);
    expect(card.textContent).toContain('Diğer cihazlardan saklanan veri: 1,2 GB (3.400 paket)');
    const bar = within(card).getByRole('progressbar', { name: 'VDS disk doluluğu' });
    expect(bar.getAttribute('aria-valuenow')).toBe('25');
    expect(bar.querySelector('span')!.style.getPropertyValue('--pct')).toBe('25%');
    expect(card.getAttribute('data-near-full')).toBe('false');
    expect(within(card).queryByText('VDS diski dolmak üzere')).toBeNull();
  });

  it('near_full: uyarı şeridi (veri silinmez), dolu çubuk', async () => {
    mock({ vds: 'vds', relay: 'dolu' });
    mount();
    const card = await screen.findByTestId('relay-card', undefined, T);
    expect(card.getAttribute('data-near-full')).toBe('true');
    expect(within(card).getByText('VDS diski dolmak üzere')).toBeTruthy();
    expect(card.textContent).toContain('Veri kendiliğinden silinmez');
    expect(within(card).getByRole('progressbar').getAttribute('aria-valuenow')).toBe('98');
  });

  it('İngilizce biçim', async () => {
    setLang('en');
    mock({ vds: 'vds', relay: 'normal' });
    mount();
    const card = await screen.findByTestId('relay-card', undefined, T);
    expect(card.textContent).toContain('Data stored from other devices: 1.2 GB (3,400 packets)');
    expect(card.textContent).toContain('Disk: 10 GB used, 30 GB free (40 GB total)');
  });

  it('disk bilgisi null: çubuk yok, veri satırı var', async () => {
    mock({ vds: 'vds' }, (method, url) => (method === 'GET' && url === '/v1/sync/status'
      ? new Response(JSON.stringify({ relay: { packets: 5, bytes: 2048, disk_free_bytes: null, disk_total_bytes: null, near_full: false } }), { status: 200, headers: { 'Content-Type': 'application/json' } })
      : undefined));
    mount();
    const card = await screen.findByTestId('relay-card', undefined, T);
    expect(within(card).queryByRole('progressbar')).toBeNull();
    expect(card.textContent).toContain('2 KB (5 paket)');
  });
});
