// Uygulama ile VDS paneli aynı eşleştirmeyi anlatır: parmak izi adları, düğme adları ve biçim birebir aynı olmalı.
// Panel kaynağı yalnız metin olarak okunur (yapay veri; servis yok).
import { afterEach, describe, expect, it } from 'vitest';
import panel from '../../../../panel/assets/views/connect-computer.js?raw';
import panelSyncPage from '../../../../panel/assets/views/sync.js?raw';
import panelWizard from '../../../../panel/assets/views/onboarding.js?raw';
import panelSync from '../../../../panel/assets/views/sync-text.js?raw';
import { setLang } from '../../lib/i18n';
import { fingerprintNames, groupFingerprint, panelNames } from './vdsText';

afterEach(() => setLang('tr'));

describe('uygulama ve panel aynı kavram adlarını taşır', () => {
  for (const lang of ['tr', 'en'] as const) {
    it(`parmak izi ve düğme adları panelde de var (${lang})`, () => {
      setLang(lang);
      for (const name of [fingerprintNames.device(), fingerprintNames.server(), panelNames.create(), panelNames.approve()]) expect(panel, name).toContain(`'${name}'`);
      // Bölüm adı: Senkron sayfasındaki kart ve sihirbaz adımı.
      expect(panelSyncPage, panelNames.section()).toContain(`'${panelNames.section()}'`);
      expect(panelWizard, panelNames.section()).toContain(`'${panelNames.section()}'`);
    });
  }

  it('biçim: 8’li gruplar, büyük harf (panelin groupFingerprint’iyle aynı kural)', () => {
    expect(groupFingerprint('abcdef0123456789')).toBe('ABCDEF01 23456789');
    expect(groupFingerprint('ab12 cd34 ef56 7890')).toBe('AB12CD34 EF567890');
    expect(groupFingerprint(undefined)).toBe('—');
    expect(panelSync).toContain('/.{1,8}/g');
    expect(panelSync).toContain('toUpperCase()');
  });
});
