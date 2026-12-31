import { PanelLeftClose, PanelLeftOpen } from 'lucide-react';
import { NavLink, useLocation } from 'react-router';
import { AdminLinks } from './AdminLinks';
import { useNavItems } from './nav';
import { L } from '../lib/i18n';

const base = import.meta.env.BASE_URL;

export interface SidebarProps {
  collapsed: boolean;
  onToggle: () => void;
}

export function Sidebar({ collapsed, onToggle }: SidebarProps) {
  const { search } = useLocation();
  const navItems = useNavItems();
  const groups = [
    { key: 'primary', label: '' },
    { key: 'library', label: L('Kütüphane', 'Library') },
    { key: 'telemetry', label: L('Telemetri', 'Telemetry') },
  ];
  return (
    <aside className="k-sidebar" data-collapsed={collapsed}>
      <div className="k-sidebar__brand">
        <img className="k-logo k-logo--dark" src={`${base}${collapsed ? 'icon' : 'logo-dark'}.svg`} alt="kapi" />
        <img className="k-logo k-logo--light" src={`${base}${collapsed ? 'icon' : 'logo-light'}.svg`} alt="kapi" />
        <button type="button" className="k-sidebar__collapse" onClick={onToggle} aria-label={collapsed ? L('Menüyü genişlet', 'Expand menu') : L('Menüyü daralt', 'Collapse menu')} aria-expanded={!collapsed}>
          {collapsed ? <PanelLeftOpen size={16} /> : <PanelLeftClose size={16} />}
        </button>
      </div>
      <nav className="k-sidebar__nav" aria-label={L('Ana menü', 'Main menu')}>
        {groups.map(({ key, label }) => {
          const items = navItems.filter((n) => (n.group ?? 'primary') === key);
          if (items.length === 0) return null;
          return (
            <div key={key} className="k-navgroup">
              {label && (collapsed
                ? <span className="k-navgroup__rule" aria-hidden="true" />
                : <span className="k-navgroup__label">{label}</span>)}
              {items.map((n) => (
                <NavLink
                  key={n.path}
                  to={{ pathname: n.path, search }}
                  end
                  className="k-navlink"
                  data-source={n.source}
                  aria-label={collapsed ? n.label : undefined}
                  title={collapsed ? n.label : undefined}
                >
                  <n.icon size={18} aria-hidden="true" />
                  <span className="k-navlink__text">{n.label}</span>
                  <span className="k-navlink__dot" aria-hidden="true" />
                </NavLink>
              ))}
            </div>
          );
        })}
      </nav>
      <div className="k-sidebar__foot">
        {!collapsed && (
          <div className="k-vault-pill">
            <span className="k-vault-pill__dot" aria-hidden="true" />
            <span>{L('Yerel Kasa · Şifreli', 'Local Vault · Encrypted')}</span>
          </div>
        )}
        <AdminLinks compact collapsed={collapsed} />
      </div>
    </aside>
  );
}
