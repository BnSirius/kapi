import { lazy, Suspense } from 'react';
import type { MultiAreaSeriesProps, SeriesChartProps } from './ChartsImpl';
import { Skeleton } from './Skeleton';

export type { MultiAreaSeriesProps, SeriesChartProps } from './ChartsImpl';

// recharts ayrı bir parçada yaşar; yalnız grafik gösteren sayfalar yüklerken indirilir.
const Area = lazy(() => import('./ChartsImpl').then((m) => ({ default: m.AreaSeries })));
const Bar = lazy(() => import('./ChartsImpl').then((m) => ({ default: m.BarSeries })));

function Fallback({ height = 220 }: { height?: number }) {
  return <Skeleton variant="block" height={height} />;
}

/** Kaynak rengini alan alan grafiği (bir değer serisi); recharts tembel yüklenir. */
export function AreaSeries(props: SeriesChartProps) {
  return <Suspense fallback={<Fallback height={props.height} />}><Area {...props} /></Suspense>;
}

/** Kaynak rengini alan çubuk grafiği; recharts tembel yüklenir. */
export function BarSeries(props: SeriesChartProps) {
  return <Suspense fallback={<Fallback height={props.height} />}><Bar {...props} /></Suspense>;
}

const MultiArea = lazy(() => import('./ChartsImpl').then((m) => ({ default: m.MultiAreaSeries })));

export function MultiAreaSeries(props: MultiAreaSeriesProps) {
  return <Suspense fallback={<Fallback height={props.height} />}><MultiArea {...props} /></Suspense>;
}
