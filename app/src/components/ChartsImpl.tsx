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
          <stop offset="0%" stopColor="var(--src, var(--accent))" stopOpacity={0.34} />
          <stop offset="50%" stopColor="var(--src, var(--accent))" stopOpacity={0.1} />
          <stop offset="100%" stopColor="var(--src, var(--accent))" stopOpacity={0} />
        </linearGradient>
      </defs>
      <CartesianGrid vertical={false} stroke="var(--border)" strokeDasharray="3 3" />
      <XAxis dataKey="label" tickLine={false} axisLine={false} tick={axisTick} interval="preserveStartEnd" minTickGap={18} />
      <YAxis hide domain={[0, 'auto']} />
      <Tooltip cursor={{ stroke: 'var(--border-strong)' }} content={(p) => <ChartTooltip {...(p as unknown as TipLike)} formatValue={formatValue} />} />
      <Area type="monotone" dataKey="value" stroke="var(--src, var(--accent))" strokeWidth={2.2}
        activeDot={{ r: 5, fill: 'var(--src, var(--accent))', stroke: 'var(--surface)', strokeWidth: 2 }}
        fill={`url(#${gid})`} fillOpacity={1} isAnimationActive={false} />
    </AreaChart>,
  );
}

/** Kaynak rengini alan çubuk grafiği. */
export function BarSeries({ data, source, height = 220, formatValue = String, ariaLabel, className }: SeriesChartProps) {
  return frame(
    source, className, ariaLabel, height,
    <BarChart data={data} margin={margin}>
      <CartesianGrid vertical={false} stroke="var(--border)" strokeDasharray="3 3" />
      <XAxis dataKey="label" tickLine={false} axisLine={false} tick={axisTick} interval="preserveStartEnd" minTickGap={14} />
      <YAxis hide domain={[0, 'auto']} />
      <Tooltip cursor={{ fill: 'var(--src, var(--accent))', fillOpacity: 0.08 }} content={(p) => <ChartTooltip {...(p as unknown as TipLike)} formatValue={formatValue} />} />
      <Bar dataKey="value" fill="var(--src, var(--accent))" radius={[6, 6, 0, 0]} maxBarSize={28} isAnimationActive={false} />
    </BarChart>,
  );
}

export interface MultiAreaSeriesProps {
  data: Array<Record<string, string | number>>;
  series: Array<{ key: string; label: string; color: string }>;
  height?: number;
  formatValue?: (v: number) => string;
  ariaLabel?: string;
  className?: string;
}

export function MultiAreaSeries({ data, series, height = 220, formatValue = String, ariaLabel, className }: MultiAreaSeriesProps) {
  const id = 'k-multi-' + useId().replace(/[^a-zA-Z0-9]/g, '');
  return frame(undefined, className, ariaLabel, height,
    <AreaChart data={data} margin={margin}>
      <defs>
        {series.map(({ key, color }, i) => (
          <linearGradient key={key} id={id + '-' + i} x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stopColor={color} stopOpacity={0.26} />
            <stop offset="70%" stopColor={color} stopOpacity={0.04} />
            <stop offset="100%" stopColor={color} stopOpacity={0} />
          </linearGradient>
        ))}
      </defs>
      <CartesianGrid vertical={false} stroke="var(--border)" />
      <XAxis dataKey="label" tickLine={false} axisLine={false} tick={axisTick} minTickGap={6} />
      <YAxis hide domain={[0, 'auto']} />
      <Tooltip cursor={{ stroke: 'var(--border-strong)' }} content={({ active, payload }) => {
        const row = active ? payload?.[0]?.payload as MultiAreaSeriesProps['data'][number] | undefined : undefined;
        if (!row) return null;
        const visible = series.filter(({ key }) => Number(row[key]) > 0);
        if (!visible.length) return null;
        return <div className="k-tooltip ov-tooltip">
          <strong>{row.key ?? row.label}</strong>
          {visible.map(({ key, color, label }) => (
            <span key={key}><svg width="10" height="10" aria-hidden="true"><circle cx="5" cy="5" r="4" fill={color} /></svg>
              {label} <b>{formatValue(Number(row[key]))}</b>
            </span>
          ))}
        </div>;
      }} />
      {series.map(({ key, color, label }, i) => (
        <Area key={key} type="monotone" dataKey={key} name={label} stroke={color} strokeWidth={2}
          fill={'url(#' + id + '-' + i + ')'} fillOpacity={1} isAnimationActive={false} />
      ))}
    </AreaChart>,
  );
}
