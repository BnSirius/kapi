import { describe, expect, it } from 'vitest';
import codes from '../../../spec/openapi/error-codes.json';
import { codeText, KNOWN_ERROR_CODES, publicUsageText } from './errorText';
import { ApiError, describeError } from './errors';
import { setLang } from '../lib/i18n';

describe('hata kodu tablosu', () => {
  it('tablodaki her kod spec/openapi/error-codes.json içinde vardır', () => {
    const known = new Set(Object.keys(codes));
    const missing = KNOWN_ERROR_CODES.filter((c) => !known.has(c));
    expect(missing).toEqual([]);
  });

  it('istenen kodların hepsi tabloda', () => {
    for (const c of ['SETUP_REQUIRED', 'SETUP_CODE_WRONG', 'SETUP_CODE_VOID', 'SETUP_INSECURE_TRANSPORT', 'ACCOUNT_INPUT', 'LOCKED', 'VAULT_KEYFILE_OLD', 'VAULT_OPEN_FAILED', 'PANEL_GRANT_INVALID', 'PANEL_GRANT_KEYRING_UNAVAILABLE', 'PANEL_GRANT_NO_VDS', 'PANEL_GRANT_UNSUPPORTED', 'NO_PANEL_GRANT', 'COPY_ACTIVE', 'COPY_FOLDER', 'COPY_SERVER', 'SOURCE_SUSPENDED', 'DEVICE_REVOKED', 'DEVICE_LEFT', 'DEVICE_UNKNOWN', 'TRAKT_INVALID_CLIENT', 'SYNC_AUTH', 'PAIR_EXPIRED', 'UPDATE_DISABLED']) {
      expect(codeText(c), c).toBeTruthy();
    }
  });

  it('bilinmeyen kod null; describeError koda göre ya da durum metnine düşer', () => {
    expect(codeText('YOK_BOYLE_KOD')).toBeNull();
    expect(describeError(new ApiError(409, { code: 'COPY_SERVER', detail: 'x' }))).toMatch(/VDS/);
    expect(describeError(new ApiError(429, { code: 'YOK_BOYLE_KOD', detail: 'x' }))).toMatch(/Çok fazla istek/);
  });

  it('yükseltme kodları TR/EN metin verir', () => {
    expect(codeText('PAIR_UPGRADE_REQUIRED')).toMatch(/Diğer cihaz eski sürümde/);
    expect(codeText('UPGRADE_REQUIRED')).toMatch(/eski biçimde/);
    setLang('en');
    expect(codeText('PAIR_UPGRADE_REQUIRED')).toMatch(/older version/);
    expect(codeText('UPGRADE_REQUIRED')).toMatch(/older format/);
    setLang('tr');
  });

  it('/public/usage bağlamı: 422 ve saatlik 400 yalnız ipucuyla, genel metin bozulmaz', () => {
    const v = new ApiError(422, { code: 'VALIDATION', detail: 'x' });
    const q = new ApiError(400, { code: 'QUERY_INVALID', detail: 'x' });
    expect(describeError(v, { publicUsage: {} })).toMatch(/aralık çok büyük/);
    expect(describeError(q, { publicUsage: { group: 'hour' } })).toMatch(/31 gün/);
    expect(describeError(q, { publicUsage: { group: 'total' } })).not.toMatch(/31 gün/);
    expect(describeError(v)).toMatch(/özeti hazırlanamadı/);
    expect(describeError(q)).not.toMatch(/31 gün/);
    expect(publicUsageText(500, 'X')).toBeNull();
    setLang('en');
    expect(describeError(v, { publicUsage: {} })).toMatch(/too large/);
    expect(describeError(q, { publicUsage: { group: 'hour' } })).toMatch(/31 days/);
    setLang('tr');
  });
});

describe('İngilizce metinlerde "VDS" yok (TR kalır)', () => {
  it('hata kodu metinleri ve VDS ekranı metinleri "your server" der', async () => {
    const { vdsErrorText, fingerprintNames } = await import('../pages/vds/vdsText');
    const { NAV } = await import('../shell/nav');
    try {
      setLang('en');
      for (const c of KNOWN_ERROR_CODES) expect(codeText(c) ?? '', c).not.toMatch(/VDS/);
      expect(codeText('PANEL_GRANT_NO_VDS')).toBe('This computer is not connected to your server, so there is no server panel to open.');
      expect(codeText('COPY_SERVER')).toBe('Data held on your server is the group’s data, not a copy; it cannot be deleted here.');
      expect(fingerprintNames.server()).toBe('Your server’s fingerprint');
      expect(vdsErrorText({ code: 'PUSH_NETWORK' })).not.toMatch(/VDS/);
      expect(NAV.find((n) => n.path === '/vds')!.label).toBe('Server');
      setLang('tr');
      expect(codeText('COPY_SERVER')).toMatch(/^VDS’te tutulan/);
      expect(NAV.find((n) => n.path === '/vds')!.label).toBe('VDS');
    } finally {
      setLang('tr');
    }
  });
});
