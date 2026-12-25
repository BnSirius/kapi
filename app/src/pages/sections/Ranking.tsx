import { useMemo, useState } from 'react';
import { useStatsTop, type RankingRow, type StatsDetail } from '../../api';
import { useDiscoverFollows } from '../../api/hooks';
import { EmptyState, ErrorState, initialOf, Poster, SectionHeader, Shelf, ShelfItem, Skeleton, type MediaDetailTarget } from '../../components';
import { formatPercent } from '../../lib/format';
import type { SourceKey } from '../../lib/sources';
import { primaryText, RANK_PAGE, rankValue, secondaryText, splitName, TOP_COUNT, type RankSpec } from './model';
import { L } from '../../lib/i18n';
import { FollowButton } from '../FollowButton';

/** Takip edilen başlıkların `tür:kimlik` kümesi (yok: liste henüz gelmedi ya da alınamadı). */
type Followed = ReadonlySet<string> | undefined;
export type OpenDetailFn = (target: MediaDetailTarget, triggerEl: HTMLElement | null) => void;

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
    <ol className={['k-rank', className].filter(Boolean).join(' ')} data-source={source} aria-label={label}>
      {rows.map((row, i) => {
        const { title, sub } = splitName(row.name, spec.split);
        const v = rankValue(row, spec);
        const w = top > 0 ? Math.max(0.02, v / top) : 0;
        const second = secondaryText(row, spec);
        const canOpen = Boolean(onOpenDetail && spec.detailScope && row.image_event);
        return (
          <li
            key={`${row.id ?? row.name}|${startAt + i}`}
            className={canOpen ? 'k-rank__row k-rank__row--interactive' : 'k-rank__row'}
            style={{ ['--i' as string]: Math.min(i, 14) }}
          >
            <span className="k-rank__n k-num">{startAt + i}</span>
            {spec.visual === 'poster' ? (
              <span className="k-rank__thumb" data-ratio={spec.ratio ?? '2:3'} data-round={spec.round || undefined}>
                <Poster title={title} source={source} ratio={spec.ratio ?? '2:3'} eventId={row.image_event} hover={false} />
              </span>
            ) : (
              <span className="k-rank__chip" aria-hidden="true">{initialOf(title)}</span>
            )}
            <span className="k-rank__main">
              {canOpen ? (
                <button
                  type="button"
                  className="k-rank__trigger"
                  aria-label={L(`Ayrıntılar: ${row.name}`, `Details: ${row.name}`)}
                  onClick={(e) => onOpenDetail!({ eventId: row.image_event!, scope: spec.detailScope, fallbackTitle: title, source }, e.currentTarget)}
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
            <span className="k-rank__val k-num">
              <strong>{primaryText(row, spec)}</strong>
              {total && total > 0 ? (
                <small>{formatPercent((v / total) * 100)}</small>
              ) : (
                second && <small>{second}</small>
              )}
            </span>
            <span className="k-rank__bar" aria-hidden="true">
              <i style={{ ['--w' as string]: w }} />
            </span>
          </li>
        );
      })}
    </ol>
  );
}

function Shelfcards({ rows, spec, source, followed, onOpenDetail }: { rows: RankingRow[]; spec: RankSpec; source: SourceKey; followed: Followed; onOpenDetail?: OpenDetailFn }) {
  return (
    <>
      {rows.map((row, i) => {
        const { title, sub } = splitName(row.name, spec.split);
        const second = secondaryText(row, spec);
        const canOpen = Boolean(onOpenDetail && spec.detailScope && row.image_event);
        return (
          <ShelfItem key={`${row.id ?? row.name}|${i}`} width={spec.shelfWidth}>
            <article className={canOpen ? 'k-rankcard k-rankcard--interactive' : 'k-rankcard'} data-round={spec.round || undefined} style={{ ['--i' as string]: i }}>
              <div className="k-rankcard__art">
                <Poster title={title} source={source} ratio={spec.ratio ?? '2:3'} eventId={row.image_event} />
                <span className="k-rankcard__n k-num" aria-hidden="true">{i + 1}</span>
              </div>
              <h3 className="k-rankcard__title" title={row.name}>
                {canOpen ? (
                  <button
                    type="button"
                    className="k-rankcard__trigger"
                    aria-label={L(`Ayrıntılar: ${row.name}`, `Details: ${row.name}`)}
                    onClick={(e) => onOpenDetail!({ eventId: row.image_event!, scope: spec.detailScope, fallbackTitle: title, source }, e.currentTarget)}
                  >
                    {title}
                  </button>
                ) : title}
              </h3>
              {sub && <p className="k-rankcard__sub">{sub}</p>}
              <p className="k-rankcard__val k-num">
                <strong>{primaryText(row, spec)}</strong>
                {second && <span> · {second}</span>}
              </p>
              <RowFollow row={row} spec={spec} followed={followed} title={title} />
            </article>
          </ShelfItem>
        );
      })}
    </>
  );
}

function Rows({ rows, spec, source, scopeLabel, followed, onOpenDetail }: { rows: RankingRow[]; spec: RankSpec; source: SourceKey; scopeLabel: string; followed: Followed; onOpenDetail?: OpenDetailFn }) {
  const [all, setAll] = useState(false);
  if (rows.length === 0) {
    return (
      <EmptyState
        title={L(`${spec.label} için kayıt yok`, `No ${spec.label.toLowerCase()} recorded`)}
        description={L(`${scopeLabel} içinde bu sıralamada satır bulunmuyor.`, `Nothing in this ranking for ${scopeLabel}.`)}
      />
    );
  }
  const max = Math.max(0, ...rows.map((r) => rankValue(r, spec)));
  const poster = spec.visual === 'poster';
  const head = poster ? rows.slice(0, TOP_COUNT) : [];
  const rest = poster ? rows.slice(TOP_COUNT) : rows;
  const shown = all ? rest : rest.slice(0, RANK_PAGE);
  return (
    <>
      {poster && (
        <Shelf title={L(`${spec.label} · ilk ${head.length}`, `${spec.label} · top ${head.length}`)} subtitle={scopeLabel} className="k-rankshelf">
          <Shelfcards rows={head} spec={spec} source={source} followed={followed} onOpenDetail={onOpenDetail} />
        </Shelf>
      )}
      {rest.length > 0 && (
        <section className="k-ranklist" aria-label={L(`${spec.label} listesi`, `${spec.label} list`)}>
          <SectionHeader
            level={poster ? 3 : 2}
            title={poster ? L(`${TOP_COUNT + 1}. sıradan devamı`, `From #${TOP_COUNT + 1} on`) : spec.label}
            subtitle={poster ? undefined : scopeLabel}
          />
          <RankList rows={shown} spec={spec} source={source} startAt={poster ? TOP_COUNT + 1 : 1} max={max} label={L(`${spec.label} sıralaması`, `${spec.label} ranking`)} followed={followed} onOpenDetail={onOpenDetail} />
          {rest.length > RANK_PAGE && (
            <button type="button" className="k-btn k-ranklist__more" onClick={() => setAll((a) => !a)}>
              {all ? L('Daha az göster', 'Show less') : L(`Tümünü göster (${rest.length})`, `Show all (${rest.length})`)}
            </button>
          )}
        </section>
      )}
    </>
  );
}

function TopRows({ spec, source, followed, onOpenDetail }: { spec: RankSpec; source: SourceKey; followed: Followed; onOpenDetail?: OpenDetailFn }) {
  const q = useStatsTop({ kind: spec.kind, period: 'all', limit: 100 });
  if (q.error && !q.data) return <ErrorState error={q.error} onRetry={q.refetch} title={L('Tüm zamanlar alınamadı', 'Could not load all-time data')} />;
  if (!q.data) {
    return (
      <div className="k-rank__skel" aria-busy="true">
        <Skeleton variant="block" height={spec.visual === 'poster' ? 260 : 160} />
        <Skeleton variant="block" height={200} />
      </div>
    );
  }
  return <Rows rows={q.data.items} spec={spec} source={source} scopeLabel={L('Tüm zamanlar', 'All time')} followed={followed} onOpenDetail={onOpenDetail} />;
}

export interface RankingBoardProps {
  detail: StatsDetail;
  specs: RankSpec[];
  source: SourceKey;
  periodLabel: string;
  onOpenDetail?: OpenDetailFn;
}

/** Sıralama sekmeleri + "Tüm zamanlar" anahtarı; dönem verisi detail'den, tüm zamanlar `top?period=all`dan gelir. */
export function RankingBoard({ detail, specs, source, periodLabel, onOpenDetail }: RankingBoardProps) {
  const available = useMemo(() => specs.filter((s) => detail.rankings[s.kind] !== undefined), [specs, detail]);
  const [kind, setKind] = useState<string>(specs[0]?.kind ?? '');
  const [allTime, setAllTime] = useState(false);
  // Takip durumu yalnız takip düğmeli sıralaması olan sayfada (İzle) istenir; tek istek tüm satırlara yeter.
  const follows = useDiscoverFollows({ enabled: specs.some((s) => s.follow) });
  const followed = useMemo<Followed>(() => (follows.data ? new Set(follows.data.items.map((i) => `${i.kind}:${i.tmdb_id}`)) : undefined), [follows.data]);
  const spec = available.find((s) => s.kind === kind) ?? available[0];
  if (!spec) return null;
  return (
    <section className="k-board" aria-label={L('Sıralamalar', 'Rankings')} data-source={source}>
      <div className="k-board__bar">
        {available.length > 1 ? (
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
        ) : (
          <h2 className="k-board__title">{spec.label}</h2>
        )}
        <label className="k-switch">
          <input type="checkbox" checked={allTime} onChange={(e) => setAllTime(e.target.checked)} />
          <span className="k-switch__track" aria-hidden="true" />
          <span className="k-switch__text">{L('Tüm zamanlar', 'All time')}</span>
        </label>
      </div>
      <div className="k-board__panel" id="k-board-panel" role="tabpanel" aria-labelledby={available.length > 1 ? `k-board-tab-${spec.kind}` : undefined} key={`${spec.kind}|${allTime}`}>
        {allTime ? (
          <TopRows spec={spec} source={source} followed={followed} onOpenDetail={onOpenDetail} />
        ) : (
          <Rows rows={detail.rankings[spec.kind] ?? []} spec={spec} source={source} scopeLabel={periodLabel} followed={followed} onOpenDetail={onOpenDetail} />
        )}
      </div>
    </section>
  );
}
