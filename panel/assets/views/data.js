import { L } from '../i18n.js';
import { el, heading } from './ui.js';
import { timezoneCard, exportCard } from './data-settings.js';

// "Veri": kasa genelindeki saat dilimi ayarı ve verinin dışa aktarılması.
export function dataView(ctx) {
  const node = el('div', { class: 'page' },
    heading(L('Veri', 'Data'), L('Dönem sınırları için saat dilimini seç ve kasandaki veriyi dosya olarak indir.', 'Choose the time zone for period boundaries and download your vault data as a file.'), '10'),
    timezoneCard(ctx).node, exportCard(ctx).node);
  return { node, dispose() {} };
}
