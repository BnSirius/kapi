import { useMemo } from 'react';
import { formatDecimal, formatDuration, formatNumber } from '../lib/format';
import { L } from '../lib/i18n';
import { SOURCES } from '../lib/sources';
import { SectionPage, type SectionConfig } from './sections/SectionPage';

/**
 * `/v1/stats/detail/games`: `totals.{game,achievement}`, `rankings.{games,achievements}`, seri `game`
 * (sn ve oturum) ile `achievement` (adet). Oturum sayısı Steam'de tahminîdir (`estimated_count`).
 */
const config = (): SectionConfig => ({
  source: 'games',
  section: 'games',
  icon: SOURCES.games.icon,
  title: L('Oyunlar', 'Games'),
  leaderLabel: L('Dönemin en çok oynanan oyunu', 'Top game of the period'),
  rankings: [
    { kind: 'games', label: L('Oyunlar', 'Games'), visual: 'poster', ratio: '16:9', rank: 'seconds', countLabel: L('oturum', 'sessions'), countOne: 'session', shelfWidth: 300, detailScope: 'event' },
    { kind: 'achievements', label: L('Başarımlar', 'Achievements'), visual: 'poster', ratio: '16:9', rank: 'count', countLabel: L('başarım', 'achievements'), countOne: 'achievement', shelfWidth: 300 },
  ],
  stats: (d) => {
    const g = d.totals?.game;
    const pg = d.comparison?.totals?.game;
    const a = d.totals?.achievement;
    const pa = d.comparison?.totals?.achievement;
    return [
      { label: L('Oyun süresi', 'Play time'), current: g?.duration_s, previous: pg?.duration_s, fmt: (n) => formatDuration(n) },
      {
        label: L('Oturum', 'Sessions'),
        current: g?.count,
        previous: pg?.count,
        fmt: formatNumber,
        avgFmt: formatDecimal,
        hint: g && g.estimated_count > 0 ? L(`${formatNumber(g.estimated_count)} tanesi tahmini`, `${formatNumber(g.estimated_count)} estimated`) : undefined,
      },
      ...(a ? [{ label: L('Açılan başarım', 'Achievements unlocked'), current: a.count, previous: pa?.count, fmt: formatNumber }] : []),
    ];
  },
  series: [
    { label: L('Süre', 'Time'), metric: { kind: 'seconds', key: 'game' }, unit: 'duration' },
    { label: L('Oturum', 'Sessions'), metric: { kind: 'counts', key: 'game' }, unit: 'count' },
    { label: L('Başarım', 'Achievements'), metric: { kind: 'counts', key: 'achievement' }, unit: 'count' },
  ],
});

export function GamesPage() {
  const c = useMemo(config, []);
  return <SectionPage config={c} />;
}
