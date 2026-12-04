import { describe, expect, it } from 'vitest';
import codes from '../../../spec/openapi/error-codes.json';
import { codeText, KNOWN_ERROR_CODES } from './errorText';
import { ApiError, describeError } from './errors';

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
});
