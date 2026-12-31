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

export function AdminLinks({ collapsed = false, compact = false }: { compact?: boolean; collapsed?: boolean }) {
  const readOnly = useReadOnly();
  const label = L('Kaynakları bağla ve ayarla', 'Connect sources and settings');
  const note = readOnly ? L('parola gerekir', 'password required') : L('yönetim paneli', 'admin panel');
  const PanelIcon = readOnly ? Lock : ExternalLink;
  const login = L('Parolayla giriş', 'Sign in with password');
  return (
    <>
      <a className="k-navlink k-adminlink" href="/panel/" data-locked={readOnly || undefined} aria-label={`${label}, ${note}`} title={collapsed ? `${label} · ${note}` : panelExplain()}>
        <PanelIcon size={compact ? 12 : 16} aria-hidden="true" />
        <span className="k-navlink__text">
          {compact ? 'Panel' : label}
          {(!compact || readOnly) && <small className="k-navlink__note">{note}</small>}
        </span>
      </a>
      {readOnly && (
        <a className="k-navlink k-adminlogin" href={LOGIN_PATH} aria-label={login} title={collapsed ? login : L('Salt okuma kipindesin; parolayla girersen yönetim de açılır.', 'You are in read-only mode; sign in with your password to manage too.')}>
          <KeyRound size={compact ? 13 : 16} aria-hidden="true" />
          <span className="k-navlink__text">{login}</span>
        </a>
      )}
    </>
  );
}
