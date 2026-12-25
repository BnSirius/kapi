import { useMemo } from 'react';
import { formatNumber } from '../lib/format';
import { L } from '../lib/i18n';
import { SOURCES } from '../lib/sources';
import { SectionPage, type SectionConfig } from './sections/SectionPage';

/**
 * `/v1/stats/detail/books`: `totals.read`, `rankings.books` (bitirme sayısı), seri `read` (adet).
 * Şemada süre, ilerleme yüzdesi ve ayrı yazar sıralaması yoktur; gösterilmez.
 */
const config = (): SectionConfig => ({
  source: 'books',
  section: 'books',
  icon: SOURCES.books.icon,
  title: L('Kitaplar', 'Books'),
  leaderLabel: L('Dönemin öne çıkan kitabı', 'Book of the period'),
  average: false,
  peakNoun: L('dönem', 'period'),
  rankings: [{ kind: 'books', label: L('Kitaplar', 'Books'), visual: 'poster', ratio: '2:3', rank: 'count', countLabel: L('bitirme', 'finishes'), countOne: 'finish', split: true, detailScope: 'event' }],
  stats: (d) => {
    const t = d.totals?.read;
    const p = d.comparison?.totals?.read;
    return [{ label: L('Bitirilen kitap', 'Books finished'), current: t?.count, previous: p?.count, fmt: formatNumber }];
  },
  series: [{ label: L('Kitap', 'Books'), metric: { kind: 'counts', key: 'read' }, unit: 'count' }],
});

export function BooksPage() {
  const c = useMemo(config, []);
  return <SectionPage config={c} />;
}
