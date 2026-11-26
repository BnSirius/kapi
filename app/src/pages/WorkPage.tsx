import { useMemo } from 'react';
import { formatDecimal, formatDuration, formatNumber } from '../lib/format';
import { L } from '../lib/i18n';
import { SOURCES } from '../lib/sources';
import { SectionPage, type SectionConfig } from './sections/SectionPage';

/**
 * `/v1/stats/detail/work`: `totals.work` (`count` görev-gün), `rankings.{projects,tasks}` (süre sıralı,
 * `id` görev/proje kimliğidir, görsel değildir), günlük seri `work` (sn ve görev-gün).
 */
const config = (): SectionConfig => ({
  source: 'work',
  section: 'work',
  icon: SOURCES.work.icon,
  title: L('Çalışma', 'Work'),
  leaderLabel: L('Dönemin en çok çalışılan projesi', 'Top project of the period'),
  seriesTitle: L('Günlük çalışma', 'Daily work'),
  rankings: [
    { kind: 'projects', label: L('Projeler', 'Projects'), visual: 'bars', rank: 'seconds', countLabel: L('görev-gün', 'task-days'), countOne: 'task-day' },
    { kind: 'tasks', label: L('Görevler', 'Tasks'), visual: 'bars', rank: 'seconds', countLabel: L('görev-gün', 'task-days'), countOne: 'task-day' },
  ],
  stats: (d) => {
    const t = d.totals?.work;
    const p = d.comparison?.totals?.work;
    return [
      { label: L('Çalışma süresi', 'Work time'), current: t?.duration_s, previous: p?.duration_s, fmt: (n) => formatDuration(n) },
      { label: L('Görev-gün', 'Task-days'), current: t?.count, previous: p?.count, fmt: formatNumber, avgFmt: formatDecimal },
    ];
  },
  series: [
    { label: L('Süre', 'Time'), metric: { kind: 'seconds', key: 'work' }, unit: 'duration' },
    { label: L('Görev-gün', 'Task-days'), metric: { kind: 'counts', key: 'work' }, unit: 'count' },
  ],
});

export function WorkPage() {
  const c = useMemo(config, []);
  return <SectionPage config={c} />;
}
