import { useMemo, useState, type ReactNode } from 'react';
import { useStatsTop, type RankingRow, type StatsDetail } from '../../api';
import { useDiscoverFollows } from '../../api/hooks';
import { EmptyState, ErrorState, initialOf, Poster, SectionHeader, Skeleton, detailTargetFor, type OpenMediaDetailFn } from '../../components';
import { formatPercent } from '../../lib/format';
import type { SourceKey } from '../../lib/sources';
import { primaryText, rankValue, secondaryText, splitName, TOP_COUNT, type RankSpec } from './model';
import { L } from '../../lib/i18n';
import { FollowButton } from '../FollowButton';

/** Takip edilen başlıkların `tür:kimlik` kümesi (yok: liste henüz gelmedi ya da alınamadı). */
type Followed = ReadonlySet<string> | undefined;
export type OpenDetailFn = OpenMediaDetailFn;

/** Takip düğmesi: yalnız `follow` türlü sıralamada ve kimliği bilinen satırda. */
function RowFollow({ row, spec, followed, title }: { row: RankingRow; spec: RankSpec; followed: Followed; title: string }) {
  if (!spec.follow || !row.tmdb_id) return null;
  return <FollowButton className="k-rank__follow" kind={spec.follow} tmdbId={row.tmdb_id} title={title} followed={followed?.has(`${spec.follow}:${row.tmdb_id}`) ?? false} />;
}

interface ListProps {
  rows: RankingRow[];
  spec: RankSpec;
  source: SourceKey;
  /** Listenin ilk satırının sıra numarası (raftan sonra 6). */
  startAt?: number;
  /** Çubuk oranının paydası (varsayılan listedeki en büyük değer). */
  max?: number;
  /** Çubuğun yanında bütün içindeki pay yüzdesi gösterilsin (cihaz kırılımı). */
  total?: number;
  className?: string;
  label: string;
  followed?: Followed;
  onOpenDetail?: OpenDetailFn;
}

/** Numaralı yoğun liste: küçük görsel (ya da baş harf), ad, alt bilgi, değer ve oran çubuğu. */
export function RankList({ rows, spec, source, startAt = 1, max, total, className, label, followed, onOpenDetail }: ListProps) {
  const top = max ?? Math.max(0, ...rows.map((r) => rankValue(r, spec)));
  return (
    <ol start={startAt} className={['k-rank', className].filter(Boolean).join(' ')} data-source={source} aria-label={label}>
      {rows.map((row, i) => {
        const { title, sub } = splitName(row.name, spec.split);
        const v = rankValue(row, spec);
        const w = top > 0 ? Math.max(0.02, v / top) : 0;
        const second = secondaryText(row, spec);
        const detailTarget = onOpenDetail ? detailTargetFor(row, spec.detailScope, source, title) : null;
        return (
          <li
            key={`${row.id ?? row.name}|${startAt + i}`}
            className={detailTarget ? 'k-rank__row k-rank__row--interactive' : 'k-rank__row'}
            style={{ ['--i' as string]: Math.min(i, 14) }}
          >
            <span className="k-rank__n k-num" data-top={startAt + i <= 3 || undefined}>{startAt + i}</span>
            {spec.visual === 'poster' ? (
              <span className="k-rank__thumb" data-ratio={spec.ratio ?? '2:3'} data-round={spec.round || undefined}>
                <Poster title={title} source={source} ratio={spec.ratio ?? '2:3'} eventId={row.image_event} hover={false} />
              </span>
            ) : (
              <span className="k-rank__chip" aria-hidden="true">{initialOf(title)}</span>
            )}
            <span className="k-rank__main">
              {onOpenDetail && detailTarget ? (
                <button
                  type="button"
                  className="k-rank__trigger"
                  aria-label={L(`Ayrıntılar: ${row.name}`, `Details: ${row.name}`)}
                  onClick={(e) => onOpenDetail(detailTarget, e.currentTarget)}
                >
                  <span className="k-rank__name" title={row.name}>{title}</span>
                  {sub && <span className="k-rank__sub">{sub}</span>}
                </button>
              ) : (
                <>
                  <span className="k-rank__name" title={row.name}>{title}</span>
                  {sub && <span className="k-rank__sub">{sub}</span>}
                </>
              )}
              <RowFollow row={row} spec={spec} followed={followed} title={title} />
            </span>
            <span className="k-rank__bar" aria-hidden="true">
              <i style={{ ['--w' as string]: w }} />
            </span>
            <span className="k-rank__val k-num">
              <strong>{primaryText(row, spec)}</strong>
              {total && total > 0 ? (
                <small>{formatPercent((v / total) * 100)}</small>
              ) : (
                second && <small>{second}</small>
              )}
            </span>
          </li>
        );
      })}
    </ol>
  );
}

function TopStrip({ rows, spec, source, followed, onOpenDetail }: { rows: RankingRow[]; spec: RankSpec; source: SourceKey; followed: Followed; onOpenDetail?: OpenDetailFn }) {
  return (
    <ol className="k-sec-topstrip" aria-label={spec.label}>
      {rows.map((row, i) => {
        const { title, sub } = splitName(row.name, spec.split);
        const detailTarget = onOpenDetail ? detailTargetFor(row, spec.detailScope, source, title) : null;
        return (
          <li key={`${row.id ?? row.name}|${i}`}>
            <article className={detailTarget ? 'k-rankcard k-rankcard--interactive' : 'k-rankcard'} style={{ ['--i' as string]: i }}>
              <div className="k-rankcard__art">
                <Poster title={title} source={source} ratio={spec.ratio ?? '2:3'} eventId={row.image_event} />
              </div>
              <h3 className="k-rankcard__title" title={row.name}>
                {onOpenDetail && detailTarget ? (
                  <button
                    type="button"
                    className="k-rankcard__trigger"
                    aria-label={L(`Ayrıntılar: ${row.name}`, `Details: ${row.name}`)}
                    onClick={(e) => onOpenDetail(detailTarget, e.currentTarget)}
                  >
                    {title}
                  </button>
                ) : title}
              </h3>
              {sub && <p className="k-rankcard__sub">{sub}</p>}
              <p className="k-rankcard__val k-num">
                <strong>{primaryText(row, spec)}</strong>
              </p>
              <RowFollow row={row} spec={spec} followed={followed} title={title} />
            </article>
          </li>
        );
      })}
    </ol>
  );
}

function rankingTitle(spec: RankSpec) {
  switch (spec.kind) {
    case 'artists': return L('En Çok Dinlenen Sanatçılar', 'Top artists');
    case 'albums': return L('En Çok Dinlenen Albümler', 'Top albums');
    case 'tracks': return L('En Çok Çalınan Parçalar', 'Top tracks');
    default: return spec.label;
  }
}

function DetailList({ rows, spec, source, followed, onOpenDetail, tracks, scopeLabel }: Pick<ListProps, 'rows' | 'spec' | 'source' | 'followed' | 'onOpenDetail'> & {
  tracks?: { spec: RankSpec; rows: RankingRow[] };
  scopeLabel: string;
}) {
  const [expanded, setExpanded] = useState(false);
  const [showTracks, setShowTracks] = useState(true);
  const alternative = showTracks && tracks;
  const current = alternative ? tracks.spec : spec;
  const items = alternative ? tracks.rows : rows;
  const offset = !alternative && spec.visual === 'poster' && items.length > TOP_COUNT ? TOP_COUNT : 0;
  const rest = items.slice(offset);
  return (
    <section className="k-card k-sec-listcard" aria-label={L(`${current.label} listesi`, `${current.label} list`)}>
      <SectionHeader
        title={rankingTitle(current)}
        subtitle={scopeLabel}
        action={tracks && (
          <div className="k-seg" role="group" aria-label={L('Liste türü', 'List type')}>
            {[spec, tracks.spec].map((option) => (
              <button key={option.kind} type="button" className="k-seg__btn" aria-pressed={option === current}
                onClick={() => { setShowTracks(option === tracks.spec); setExpanded(false); }}>
                {option.label}
              </button>
            ))}
          </div>
        )}
      />
      <RankList rows={expanded ? rest : rest.slice(0, TOP_COUNT)} spec={current} source={source}
        startAt={offset + 1} max={Math.max(0, ...items.map((r) => rankValue(r, current)))}
        label={L(`${current.label} sıralaması`, `${current.label} ranking`)} followed={followed} onOpenDetail={onOpenDetail} />
      {rest.length > TOP_COUNT && (
        <button type="button" className="k-btn k-ranklist__more" aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>
          {expanded ? L('Daha az göster', 'Show less') : L(`Tümünü göster (${rest.length})`, `Show all (${rest.length})`)}
        </button>
      )}
    </section>
  );
}

export interface RankingBoardProps {
  detail: StatsDetail;
  specs: RankSpec[];
  source: SourceKey;
  periodLabel: string;
  chart?: ReactNode;
  onOpenDetail?: OpenDetailFn;
}

/** Sıralama sekmeleri + "Tüm zamanlar" anahtarı; dönem verisi detail'den, tüm zamanlar `top?period=all`dan gelir. */
export function RankingBoard({ detail, specs, source, periodLabel, chart, onOpenDetail }: RankingBoardProps) {
  const available = useMemo(() => specs.filter((s) => detail.rankings[s.kind] !== undefined), [specs, detail]);
  const [kind, setKind] = useState<string>(detail.rankings.albums?.length ? 'albums' : specs[0]?.kind ?? '');
  const [allTime, setAllTime] = useState(false);
  // Takip durumu yalnız takip düğmeli sıralaması olan sayfada (İzle) istenir; tek istek tüm satırlara yeter.
  const follows = useDiscoverFollows({ enabled: specs.some((s) => s.follow) });
  const followed = useMemo<Followed>(() => (follows.data ? new Set(follows.data.items.map((i) => `${i.kind}:${i.tmdb_id}`)) : undefined), [follows.data]);
  const spec = available.find((s) => s.kind === kind) ?? available[0];
  const top = useStatsTop(allTime && spec ? { kind: spec.kind, period: 'all', limit: 100 } : null);
  if (!spec) return chart;
  const rows = allTime ? top.data?.items : detail.rankings[spec.kind];
  const scopeLabel = allTime ? L('Tüm zamanlar', 'All time') : periodLabel;
  const trackSpec = available.find((s) => s.kind === 'tracks');
  const tracks = !allTime && spec.kind !== 'tracks' && trackSpec && detail.rankings.tracks?.length
    ? { spec: trackSpec, rows: detail.rankings.tracks } : undefined;
  const shared = { spec, source, followed, onOpenDetail };
  return (
    <section className="k-board" aria-label={L('Sıralamalar', 'Rankings')} data-source={source}>
      <div className="k-board__bar">
        <h2 className="k-board__title">{rankingTitle(spec)}</h2>
        {available.length > 1 && (
          <div className="k-seg k-board__tabs" role="tablist" aria-label={L('Sıralama türü', 'Ranking type')}>
            {available.map((s) => (
              <button
                key={s.kind}
                type="button"
                role="tab"
                id={`k-board-tab-${s.kind}`}
                aria-selected={s.kind === spec.kind}
                aria-controls="k-board-panel"
                className="k-seg__btn"
                onClick={() => setKind(s.kind)}
              >
                {s.label}
              </button>
            ))}
          </div>
        )}
        <label className="k-switch">
          <input type="checkbox" checked={allTime} onChange={(e) => setAllTime(e.target.checked)} />
          <span className="k-switch__track" aria-hidden="true" />
          <span className="k-switch__text">{L('Tüm zamanlar', 'All time')}</span>
        </label>
      </div>
      <div className="k-board__panel" id="k-board-panel" role="tabpanel" aria-labelledby={available.length > 1 ? `k-board-tab-${spec.kind}` : undefined}>
        {spec.visual === 'poster' && !!rows?.length && (
          <TopStrip rows={rows.slice(0, TOP_COUNT)} {...shared} />
        )}
        <div className="k-sec-grid">
          {chart}
          {rows?.length ? (
            <DetailList key={`${spec.kind}|${allTime}|${periodLabel}`} rows={rows} scopeLabel={scopeLabel} tracks={tracks} {...shared} />
          ) : allTime && top.error ? (
            <ErrorState error={top.error} onRetry={top.refetch} title={L('Tüm zamanlar alınamadı', 'Could not load all-time data')} />
          ) : allTime && !rows ? (
            <Skeleton variant="block" height={340} />
          ) : (
            <EmptyState
              title={L(`${spec.label} için kayıt yok`, `No ${spec.label.toLowerCase()} recorded`)}
              description={L(`${scopeLabel} içinde bu sıralamada satır bulunmuyor.`, `Nothing in this ranking for ${scopeLabel}.`)}
            />
          )}
        </div>
      </div>
    </section>
  );
}
