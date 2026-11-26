import { weekdaysShortMonFirst } from '../lib/period';
import type { SourceKey } from '../lib/sources';
import { L } from '../lib/i18n';

export interface RhythmDotsProps {
  /** 7 satır (Pzt…Paz) × 24 sütun (saat); bkz. `buildRhythm`. */
  grid: number[][];
  source?: SourceKey;
  /** Hücre kenarı (px, SVG birimi). */
  cell?: number;
  /** Değer biçimleyici (tooltip). */
  formatValue?: (v: number) => string;
  className?: string;
}

/** 7 gün × 24 saat nokta ızgarası; yoğunluk nokta boyutu ve opaklığıyla gösterilir. */
export function RhythmDots({ grid, source, cell = 18, formatValue = String, className }: RhythmDotsProps) {
  const max = Math.max(0, ...grid.flat());
  const left = 34;
  const top = 18;
  const width = left + 24 * cell;
  const height = top + 7 * cell;
  return (
    <svg
      className={['k-rhythm', className].filter(Boolean).join(' ')}
      data-source={source}
      viewBox={`0 0 ${width} ${height}`}
      role="img"
      aria-label={L('Haftanın günü ve saate göre yoğunluk', 'Activity by weekday and hour')}
    >
      {[0, 6, 12, 18].map((h) => (
        <text key={h} className="k-rhythm__label" x={left + h * cell + cell / 2} y={10} textAnchor="middle">
          {String(h).padStart(2, '0')}
        </text>
      ))}
      {weekdaysShortMonFirst().map((d, i) => (
        <text key={d} className="k-rhythm__label" x={0} y={top + i * cell + cell / 2 + 4}>
          {d}
        </text>
      ))}
      {grid.map((row, r) =>
        row.map((v, h) => {
          const ratio = max > 0 ? v / max : 0;
          const radius = cell * (0.1 + 0.36 * Math.sqrt(ratio));
          return (
            <circle
              key={`${r}-${h}`}
              className="k-rhythm__dot"
              cx={left + h * cell + cell / 2}
              cy={top + r * cell + cell / 2}
              r={radius}
              fillOpacity={v > 0 ? 0.3 + 0.7 * ratio : 0.12}
              data-empty={v <= 0}
            >
              <title>{`${weekdaysShortMonFirst()[r]} ${String(h).padStart(2, '0')}:00 · ${formatValue(v)}`}</title>
            </circle>
          );
        }),
      )}
    </svg>
  );
}
