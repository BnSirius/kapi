import { useId } from 'react';
import { Area, AreaChart, Bar, BarChart, CartesianGrid, ResponsiveContainer, Tooltip, XAxis, YAxis } from 'recharts';
import type { ChartPoint } from '../lib/series';
import type { SourceKey } from '../lib/sources';

export interface SeriesChartProps {
  data: ChartPoint[];
  source?: SourceKey;
  height?: number;
  /** Tooltip ve erişilebilir değer biçimi (ör. `formatDuration`). */
  formatValue?: (v: number) => string;
  ariaLabel?: string;
  className?: string;
}

interface TipLike { active?: boolean; payload?: Array<{ payload?: ChartPoint }> }

function ChartTooltip({ active, payload, formatValue }: TipLike & { formatValue: (v: number) => string }) {
  const p = active ? payload?.[0]?.payload : undefined;
  if (!p) return null;
  return (
    <div className="k-tooltip">
      <strong>{p.key}</strong>
      <span>{formatValue(p.value)}</span>
    </div>
  );
}

const axisTick = { fill: 'var(--text-3)', fontSize: 11 };
const margin = { top: 8, right: 6, bottom: 0, left: 6 };

function frame(source: SourceKey | undefined, className: string | undefined, ariaLabel: string | undefined, height: number, child: React.ReactElement) {
  return (
    <div className={['k-chart', className].filter(Boolean).join(' ')} data-source={source} role="img" aria-label={ariaLabel}>
      <ResponsiveContainer width="100%" height={height} minWidth={0}>
        {child}
      </ResponsiveContainer>
    </div>
  );
}

/** Kaynak rengini alan alan grafiği (bir değer serisi). */
export function AreaSeries({ data, source, height = 220, formatValue = String, ariaLabel, className }: SeriesChartProps) {
  const gid = `k-area-${useId().replace(/[^a-zA-Z0-9]/g, '')}`;
  return frame(
    source, className, ariaLabel, height,
    <AreaChart data={data} margin={margin}>
      <defs>
        <linearGradient id={gid} x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stopColor="var(--src, var(--accent))" stopOpacity={0.42} />
          <stop offset="100%" stopColor="var(--src, var(--accent))" stopOpacity={0} />
        </linearGradient>
      </defs>
      <CartesianGrid vertical={false} stroke="var(--border)" />
      <XAxis dataKey="label" tickLine={false} axisLine={false} tick={axisTick} interval="preserveStartEnd" minTickGap={18} />
      <YAxis hide domain={[0, 'auto']} />
      <Tooltip cursor={{ stroke: 'var(--border-strong)' }} content={(p) => <ChartTooltip {...(p as unknown as TipLike)} formatValue={formatValue} />} />
      <Area type="monotone" dataKey="value" stroke="var(--src, var(--accent))" strokeWidth={2} fill={`url(#${gid})`} isAnimationActive={false} />
    </AreaChart>,
  );
}

/** Kaynak rengini alan çubuk grafiği. */
export function BarSeries({ data, source, height = 220, formatValue = String, ariaLabel, className }: SeriesChartProps) {
  return frame(
    source, className, ariaLabel, height,
    <BarChart data={data} margin={margin}>
      <CartesianGrid vertical={false} stroke="var(--border)" />
      <XAxis dataKey="label" tickLine={false} axisLine={false} tick={axisTick} interval="preserveStartEnd" minTickGap={14} />
      <YAxis hide domain={[0, 'auto']} />
      <Tooltip cursor={{ fill: 'var(--cell-empty)' }} content={(p) => <ChartTooltip {...(p as unknown as TipLike)} formatValue={formatValue} />} />
      <Bar dataKey="value" fill="var(--src, var(--accent))" radius={[4, 4, 0, 0]} maxBarSize={28} isAnimationActive={false} />
    </BarChart>,
  );
}
