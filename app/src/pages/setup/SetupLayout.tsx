import type { ReactNode } from 'react';
import { L } from '../../lib/i18n';
import { LangSwitch, ThemeSwitch } from '../../shell/Toggles';
import './setup.css';

const base = import.meta.env.BASE_URL;

/**
 * Kabuğun dışında tam ekran çerçeve. Geniş ekranda solda adım şeridi (logo, adımlar, güven notu), sağda adımın
 * kendisi; dar ekranda şerit üstte yatay ilerleme çubuğuna döner. Arka planda kategori renklerinden yumuşak bir ışık.
 */
export function SetupLayout({ steps, children }: { steps?: ReactNode; children: ReactNode }) {
  return (
    <div className="k-setup" data-rail={steps ? 'true' : undefined}>
      <div className="k-setup-glow" aria-hidden="true" />
      <header className="k-setup-top">
        <div className="k-setup-brand">
          <img className="k-logo k-logo--dark" src={`${base}logo-dark.svg`} alt="kapi" />
          <img className="k-logo k-logo--light" src={`${base}logo-light.svg`} alt="kapi" />
          <span className="k-setup-brand__tag">{L('kurulum', 'setup')}</span>
        </div>
        <div className="k-setup-tools">
          <LangSwitch />
          <ThemeSwitch />
        </div>
      </header>
      <div className="k-setup-body">
        {steps && (
          <aside className="k-setup-rail">
            {steps}
            <p className="k-setup-rail__note">
              {L('İstediğin an bırakabilirsin; kapi kaldığın adımdan sürer. Verin bu bilgisayardan şifresiz çıkmaz.', 'You can stop at any time; kapi resumes from the step you left. Your data never leaves this computer unencrypted.')}
            </p>
          </aside>
        )}
        <main className="k-setup-main" aria-label={L('Kurulum', 'Setup')}>
          {children}
        </main>
      </div>
    </div>
  );
}
