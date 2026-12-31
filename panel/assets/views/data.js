import { L } from '../i18n.js';
import { el, heading } from './ui.js';
import { timezoneCard, exportCard } from './data-settings.js';
import { systemCard, backupsCard } from './system-backups.js';

// "Veri": kasa genelindeki saat dilimi ayarı, dışa aktarma, sistem tanılama ve şifreli yedekler.
export function dataView(ctx) {
  const tz = timezoneCard(ctx);
  const exp = exportCard(ctx);
  const system = systemCard(ctx);
  const backups = backupsCard(ctx);
  const node = el('div', { class: 'page panel-grid data-page' },
    heading(L('Veri', 'Data'), L('Dönem sınırları için saat dilimini seç, kasandaki veriyi dışa aktar, sistem durumunu izle ve şifreli yedekleri yönet.', 'Choose the time zone for period boundaries, export your vault data, check system health and manage encrypted backups.'), '10'),
    tz.node, exp.node, system.node, backups.node);
  return { node, dispose() { tz.dispose?.(); exp.dispose?.(); system.dispose?.(); backups.dispose?.(); } };
}
