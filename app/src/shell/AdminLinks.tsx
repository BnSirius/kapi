import { ExternalLink, KeyRound, Lock } from 'lucide-react';
import { LOGIN_PATH } from '../api/client';
import { useReadOnly } from '../api/hooks';
import { L } from '../lib/i18n';

/**
 * Menünün yönetim bağlantıları. Salt okunur oturumda (masaüstünün parolasız `local` oturumu, KARARLAR §10.7)
 * panel bağlantısı "parola gerekir" diye işaretlenir ve parolayla giriş bağlantısı eklenir; yönetim işleri
 * (kaynaklar, token, dışa aktarma …) yalnız parolayla açılır.
 */
export function AdminLinks({ collapsed = false }: { collapsed?: boolean }) {
  const readOnly = useReadOnly();
  const label = L('Yönetim paneli', 'Admin panel');
  const note = L('parola gerekir', 'password required');
  if (!readOnly) {
    return (
      <a className="k-navlink" href="/panel/" title={collapsed ? label : undefined}>
        <ExternalLink size={20} />
        <span className="k-navlink__text">{label}</span>
      </a>
    );
  }
  const login = L('Parolayla giriş', 'Sign in with password');
  return (
    <>
      <a className="k-navlink" href="/panel/" data-locked="true" aria-label={`${label}, ${note}`} title={collapsed ? `${label} · ${note}` : L('Yönetim işleri parola ister.', 'Management needs your password.')}>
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
