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
  return (
    <aside className="k-sidebar" data-collapsed={collapsed}>
      <div className="k-sidebar__brand">
        <img className="k-logo k-logo--dark" src={`${base}${collapsed ? 'icon' : 'logo-dark'}.svg`} alt="kapi" />
        <img className="k-logo k-logo--light" src={`${base}${collapsed ? 'icon' : 'logo-light'}.svg`} alt="kapi" />
      </div>
      <nav className="k-sidebar__nav" aria-label={L('Ana menü', 'Main menu')}>
        {navItems.map((n) => (
          <NavLink
            key={n.path}
            to={{ pathname: n.path, search }}
            end
            className="k-navlink"
            data-source={n.source}
            title={collapsed ? n.label : undefined}
          >
            <n.icon size={20} />
            <span className="k-navlink__text">{n.label}</span>
          </NavLink>
        ))}
      </nav>
      <div className="k-sidebar__foot">
        <AdminLinks collapsed={collapsed} />
        <button type="button" className="k-navlink k-sidebar__collapse" onClick={onToggle} aria-label={collapsed ? L('Menüyü genişlet', 'Expand menu') : L('Menüyü daralt', 'Collapse menu')} aria-expanded={!collapsed}>
          {collapsed ? <PanelLeftOpen size={20} /> : <PanelLeftClose size={20} />}
          <span className="k-navlink__text">{L('Daralt', 'Collapse')}</span>
        </button>
      </div>
    </aside>
  );
}
