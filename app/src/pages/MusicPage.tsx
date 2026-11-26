import { useMemo } from 'react';
import { formatDecimal, formatDuration, formatNumber } from '../lib/format';
import { L } from '../lib/i18n';
import { SOURCES } from '../lib/sources';
import { SectionPage, type SectionConfig } from './sections/SectionPage';

/** `/v1/stats/detail/music`: `totals.listen`, `rankings.{artists,albums,tracks}`, seri `listen` (sn ve adet). */
const config = (): SectionConfig => ({
  source: 'music',
  section: 'music',
  icon: SOURCES.music.icon,
  title: L('Müzik', 'Music'),
  leaderLabel: L('Dönemin en çok dinlenen sanatçısı', 'Top artist of the period'),
  rankings: [
    { kind: 'artists', label: L('Sanatçılar', 'Artists'), visual: 'poster', ratio: '1:1', round: true, rank: 'count', countLabel: L('dinleme', 'plays'), countOne: 'play', shelfWidth: 170 },
    { kind: 'albums', label: L('Albümler', 'Albums'), visual: 'poster', ratio: '1:1', rank: 'count', countLabel: L('dinleme', 'plays'), countOne: 'play', split: true, shelfWidth: 170 },
    { kind: 'tracks', label: L('Parçalar', 'Tracks'), visual: 'poster', ratio: '1:1', rank: 'count', countLabel: L('dinleme', 'plays'), countOne: 'play', split: true, shelfWidth: 170 },
  ],
  stats: (d) => {
    const t = d.totals?.listen;
    const p = d.comparison?.totals?.listen;
    return [
      { label: L('Dinleme süresi', 'Listening time'), current: t?.duration_s, previous: p?.duration_s, fmt: (n) => formatDuration(n) },
      { label: L('Dinleme', 'Plays'), current: t?.count, previous: p?.count, fmt: formatNumber, avgFmt: formatDecimal },
    ];
  },
  series: [
    { label: L('Süre', 'Time'), metric: { kind: 'seconds', key: 'listen' }, unit: 'duration' },
    { label: L('Dinleme', 'Plays'), metric: { kind: 'counts', key: 'listen' }, unit: 'count' },
  ],
});

export function MusicPage() {
  const c = useMemo(config, []);
  return <SectionPage config={c} />;
}
