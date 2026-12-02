import type { ReactNode } from 'react';
import { L } from '../../lib/i18n';
import { LangSwitch, ThemeSwitch } from '../../shell/Toggles';
import './setup.css';

const base = import.meta.env.BASE_URL;

/** Kabuğun dışında tam ekran çerçeve: üstte logo, dil ve tema anahtarı; ortada dar sütun. */
export function SetupLayout({ steps, children }: { steps?: ReactNode; children: ReactNode }) {
  return (
    <div className="k-setup">
      <header className="k-setup-top">
        <div>
          <img className="k-logo k-logo--dark" src={`${base}logo-dark.svg`} alt="kapi" />
          <img className="k-logo k-logo--light" src={`${base}logo-light.svg`} alt="kapi" />
        </div>
        <div className="k-setup-tools">
          <LangSwitch />
          <ThemeSwitch />
        </div>
      </header>
      <main className="k-setup-main" aria-label={L('Kurulum', 'Setup')}>
        {steps}
        {children}
      </main>
    </div>
  );
}
