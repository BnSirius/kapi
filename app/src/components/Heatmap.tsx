import { useMemo, useRef, useState } from 'react';
import { addDays, dayLabel, formatDayKey, isoWeekday, monthShort, parseDayKey, weekdaysShortMonFirst } from '../lib/period';
import type { SourceKey } from '../lib/sources';
import { L } from '../lib/i18n';

export interface HeatmapDay { date: string; value: number }

export interface HeatmapProps {
  /** `YYYY-MM-DD` + değer; eksik günler 0 sayılır. */
  days: HeatmapDay[];
  source?: SourceKey;
  /** Aralık (dahil) — verilmezse `days`'in ilk/son günü. */
  from?: string;
  to?: string;
  formatValue?: (v: number) => string;
  className?: string;
}

const CELL = 12;
const GAP = 3;
const STEP = CELL + GAP;
const LEFT = 28;
const TOP = 18;

/** Yıl boyu gün ızgarası (GitHub tarzı, Pazartesi başlangıçlı); 5 kademe, tooltip'li. */
export function Heatmap({ days, source, from, to, formatValue = String, className }: HeatmapProps) {
  const wrap = useRef<HTMLDivElement>(null);
  const [tip, setTip] = useState<{ x: number; y: number; date: string; value: number } | null>(null);

  const model = useMemo(() => {
    const map = new Map(days.map((d) => [d.date, d.value]));
    const dates = days.map((d) => d.date).sort();
    const start = parseDayKey(from ?? dates[0] ?? '');
    const end = parseDayKey(to ?? dates[dates.length - 1] ?? '');
    if (!start || !end || end < start) return null;
    const gridStart = addDays(start, -(isoWeekday(start) - 1));
    const cells: Array<{ date: string; col: number; row: number; value: number; level: number }> = [];
    const max = Math.max(0, ...days.map((d) => d.value));
    const labels: Array<{ col: number; text: string }> = [];
    let lastMonth = -1;
    for (let d = start, i = 0; d <= end; d = addDays(d, 1), i++) {
      const offset = Math.round((d.getTime() - gridStart.getTime()) / 86_400_000);
      const col = Math.floor(offset / 7);
      const row = offset % 7;
      const value = map.get(formatDayKey(d)) ?? 0;
      const ratio = max > 0 ? value / max : 0;
      const level = value <= 0 ? 0 : ratio > 0.75 ? 4 : ratio > 0.5 ? 3 : ratio > 0.25 ? 2 : 1;
      cells.push({ date: formatDayKey(d), col, row, value, level });
      if (d.getUTCMonth() !== lastMonth && (row === 0 || i === 0 || d.getUTCDate() <= 7)) {
        lastMonth = d.getUTCMonth();
        labels.push({ col, text: monthShort(lastMonth) });
      }
    }
    const cols = Math.floor((Math.round((end.getTime() - gridStart.getTime()) / 86_400_000)) / 7) + 1;
    return { cells, cols, labels };
  }, [days, from, to]);

  if (!model) return null;
  const width = LEFT + model.cols * STEP;
  const height = TOP + 7 * STEP;

  const show = (e: React.SyntheticEvent<SVGRectElement>, c: { date: string; value: number }) => {
    const box = wrap.current?.getBoundingClientRect();
    const r = e.currentTarget.getBoundingClientRect();
    if (box) setTip({ x: r.left - box.left + r.width / 2, y: r.top - box.top, date: c.date, value: c.value });
  };

  return (
    <div className={['k-heat', className].filter(Boolean).join(' ')} data-source={source} ref={wrap}>
      <div className="k-heat__scroll">
        <svg viewBox={`0 0 ${width} ${height}`} width={width} height={height} role="img" aria-label={L('Günlük etkinlik ısı haritası', 'Daily activity heatmap')}>
          {model.labels.map((l) => (
            <text key={`${l.col}-${l.text}`} className="k-heat__label" x={LEFT + l.col * STEP} y={10}>
              {l.text}
            </text>
          ))}
          {[0, 2, 4].map((r) => (
            <text key={r} className="k-heat__label" x={0} y={TOP + r * STEP + CELL - 2}>
              {weekdaysShortMonFirst()[r]}
            </text>
          ))}
          {model.cells.map((c) => (
            <rect
              key={c.date}
              className="k-heat__cell"
              data-level={c.level}
              x={LEFT + c.col * STEP}
              y={TOP + c.row * STEP}
              width={CELL}
              height={CELL}
              rx={3}
              onMouseEnter={(e) => show(e, c)}
              onMouseLeave={() => setTip(null)}
            >
              <title>{`${dayLabel(parseDayKey(c.date)!)}: ${formatValue(c.value)}`}</title>
            </rect>
          ))}
        </svg>
      </div>
      {tip && (
        <div className="k-tooltip k-heat__tip" style={{ left: tip.x, top: tip.y }} role="tooltip">
          <strong>{dayLabel(parseDayKey(tip.date)!)}</strong>
          <span>{formatValue(tip.value)}</span>
        </div>
      )}
      <div className="k-heat__legend" aria-hidden="true">
        <span>{L('Az', 'Less')}</span>
        {[0, 1, 2, 3, 4].map((l) => (
          <svg key={l} width={CELL} height={CELL}>
            <rect className="k-heat__cell" data-level={l} width={CELL} height={CELL} rx={3} />
          </svg>
        ))}
        <span>{L('Çok', 'More')}</span>
      </div>
    </div>
  );
}
