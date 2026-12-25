import { useMemo } from 'react';
import { formatDuration, formatNumber } from '../lib/format';
import { L, plural } from '../lib/i18n';
import { SOURCES } from '../lib/sources';
import { SectionPage, type SectionConfig } from './sections/SectionPage';

const n = (v: number, tr: string, one: string, many: string) => `${formatNumber(v)} ${L(tr, plural(v, one, many))}`;

/** `/v1/stats/detail/watch`: `totals.watch`, `rankings.{shows,movies,episodes}`, seri `watch` (sn ve adet). */
const config = (): SectionConfig => ({
  source: 'watch',
  section: 'watch',
  icon: SOURCES.watch.icon,
  title: L('İzleme', 'Watching'),
  leaderLabel: L('Dönemin en çok izlenen dizisi', 'Top show of the period'),
  rankings: [
    { kind: 'shows', label: L('Diziler', 'Shows'), visual: 'poster', ratio: '2:3', rank: 'count', countLabel: L('bölüm', 'episodes'), countOne: 'episode', follow: 'show', detailScope: 'show' },
    { kind: 'movies', label: L('Filmler', 'Movies'), visual: 'poster', ratio: '2:3', rank: 'count', countLabel: L('izleme', 'watches'), countOne: 'watch', follow: 'movie', detailScope: 'event' },
    { kind: 'episodes', label: L('Bölümler', 'Episodes'), visual: 'poster', ratio: '2:3', rank: 'count', countLabel: L('izleme', 'watches'), countOne: 'watch', split: true, detailScope: 'event' },
  ],
  stats: (d) => {
    const t = d.totals?.watch;
    const p = d.comparison?.totals?.watch;
    return [
      { label: L('İzleme süresi', 'Watch time'), current: t?.duration_s, previous: p?.duration_s, fmt: (v) => formatDuration(v) },
      {
        label: L('Film', 'Movies'), current: t?.movies?.distinct_count, previous: p?.movies?.distinct_count, fmt: formatNumber,
        hint: t && t.movies.count > t.movies.distinct_count ? n(t.movies.count, 'izleme', 'watch', 'watches') : t?.movies?.duration_s ? formatDuration(t.movies.duration_s) : undefined,
      },
      { label: L('Dizi', 'Shows'), current: t?.shows_count, previous: p?.shows_count, fmt: formatNumber, hint: t?.episodes?.count ? n(t.episodes.count, 'bölüm', 'episode', 'episodes') : undefined },
      { label: L('Bölüm', 'Episodes'), current: t?.episodes?.count, previous: p?.episodes?.count, fmt: formatNumber, hint: t?.episodes?.duration_s ? formatDuration(t.episodes.duration_s) : undefined },
      {
        label: L('Toplam izleme', 'Total watches'), current: t?.count, previous: p?.count, fmt: formatNumber,
        hint: (t?.other?.count ?? 0) > 0
          ? L(`${formatNumber(t!.other.count)} başka içerik dahil`, `incl. ${formatNumber(t!.other.count)} other`)
          : L('film ve bölüm toplamı', 'movies and episodes combined'),
      },
    ];
  },
  series: [
    { label: L('Süre', 'Time'), metric: { kind: 'seconds', key: 'watch' }, unit: 'duration' },
    { label: L('İzleme', 'Watches'), metric: { kind: 'counts', key: 'watch' }, unit: 'count' },
  ],
});

export function WatchPage() {
  const c = useMemo(config, []);
  return <SectionPage config={c} />;
}
