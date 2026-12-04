import { ExternalLink, KeyRound, Lock } from 'lucide-react';
import { LOGIN_PATH } from '../api/client';
import { useReadOnly } from '../api/hooks';
import { L } from '../lib/i18n';

/**
 * Menünün yönetim bağlantıları. Salt okunur oturumda (masaüstünün parolasız `local` oturumu, KARARLAR §10.7)
 * panel bağlantısı "parola gerekir" diye işaretlenir ve parolayla giriş bağlantısı eklenir; yönetim işleri
 * (kaynaklar, token, dışa aktarma …) yalnız parolayla açılır.
 */
/** Yönetim panelinin Kaynaklar sayfası (panel yönlendirmesi `#/kaynaklar`). Parolasız yerel oturumda panel parola ister. */
export const PANEL_SOURCES_PATH = '/panel/#/kaynaklar';

/** Yönetim panelinin ne işe yaradığını tek cümlede söyler. */
export const panelExplain = (): string =>
  L('Yönetim paneli, kaynaklarını bağladığın ve token, dışa aktarma gibi ayarları yaptığın sayfadır; parola ister.', 'The admin panel is where you connect your sources and manage settings such as tokens and export; it asks for your password.');

/** Kaynaklar sayfasına bağlantı: salt okunur oturumda "(parola ister)" notuyla. */
export function SourcesLink({ className = 'k-btn' }: { className?: string }) {
  const readOnly = useReadOnly();
  return (
    <a className={className} href={PANEL_SOURCES_PATH} title={panelExplain()}>
      <ExternalLink size={15} aria-hidden="true" />
      {readOnly ? L('Kaynakları bağla (parola ister)', 'Connect sources (asks for password)') : L('Kaynakları bağla', 'Connect sources')}
    </a>
  );
}

export function AdminLinks({ collapsed = false }: { collapsed?: boolean }) {
  const readOnly = useReadOnly();
  const label = L('Kaynakları bağla ve ayarla', 'Connect sources and settings');
  const kind = L('yönetim paneli', 'admin panel');
  const note = L('parola gerekir', 'password required');
  if (!readOnly) {
    return (
      <a className="k-navlink" href="/panel/" aria-label={`${label}, ${kind}`} title={collapsed ? `${label} · ${kind}` : panelExplain()}>
        <ExternalLink size={20} />
        <span className="k-navlink__text">
          {label}
          <small className="k-navlink__note">{kind}</small>
        </span>
      </a>
    );
  }
  const login = L('Parolayla giriş', 'Sign in with password');
  return (
    <>
      <a className="k-navlink" href="/panel/" data-locked="true" aria-label={`${label}, ${note}`} title={collapsed ? `${label} · ${note}` : panelExplain()}>
        <Lock size={20} />
        <span className="k-navlink__text">
          {label}
          <small className="k-navlink__note">{note}</small>
        </span>
      </a>
      <a className="k-navlink" href={LOGIN_PATH} title={collapsed ? login : L('Salt okuma kipindesin; parolayla girersen yönetim de açılır.', 'You are in read-only mode; sign in with your password to manage too.')}>
        <KeyRound size={20} />
        <span className="k-navlink__text">{login}</span>
      </a>
    </>
  );
}
