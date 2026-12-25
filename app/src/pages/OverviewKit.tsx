// Genel bakış, Keşif ve Özetler sayfalarının ortak küçük bileşenleri.
import { motion, useReducedMotion } from 'motion/react';
import type { ReactNode } from 'react';
import { useLocation } from 'react-router';
import type { RankingRow, StatsSummary } from '../api/types';
import { CountUp, Poster, type PosterRatio } from '../components';
import { formatDuration, formatNumber } from '../lib/format';
import type { SourceKey } from '../lib/sources';
import { periodPhrase, rankLabel, sentenceParts } from './OverviewLib';
import { isEn, L } from '../lib/i18n';

/** Girişte hafifçe yükselerek belirir (reduced-motion'da animasyonsuz). `delay` sıra gecikmesi (sn). */
export function Reveal({ children, delay = 0, className }: { children: ReactNode; delay?: number; className?: string }) {
  const reduce = useReducedMotion();
  return (
    <motion.div
      className={className}
      initial={reduce ? false : { opacity: 0, y: 16 }}
      animate={{ opacity: 1, y: 0 }}
      transition={{ duration: 0.5, delay: reduce ? 0 : delay, ease: [0.22, 1, 0.36, 1] }}
    >
      {children}
    </motion.div>
  );
}

export interface SegmentOption<T extends string> { value: T; label: string }

/** Kapsül şeklinde tekli seçim (aria-pressed düğmeleri). */
export function Segment<T extends string>({ label, value, options, onChange }: {
  label: string; value: T; options: readonly SegmentOption<T>[]; onChange: (v: T) => void;
}) {
  return (
    <div className="k-seg" role="group" aria-label={label}>
      {options.map((o) => (
        <button key={o.value} type="button" className="k-seg__btn" aria-pressed={o.value === value} onClick={() => onChange(o.value)}>
          {o.label}
        </button>
      ))}
    </div>
  );
}

/** Mevcut sorgu dizesini (dönem, senaryo…) koruyan yol üretici. */
export function useKeepSearch(): (path: string) => string {
  const { search } = useLocation();
  return (path: string) => `${path}${search}`;
}

/** Sıralama satırının "12 dinleme · 38 sa" gibi alt metni. `unitOne`: EN tekil birim (sayı 1 iken). */
export function rankMeta(row: RankingRow, unit: string, unitOne?: string): string {
  const parts = [`${formatNumber(row.count)} ${isEn() && row.count === 1 && unitOne ? unitOne : unit}`];
  if (row.seconds && row.seconds > 0) parts.push(formatDuration(row.seconds));
  return parts.join(' · ');
}

/** Raf kartı: poster (görsel kimliği varsa görsel, yoksa degrade + baş harf), sıra numarası, ad ve alt metin. */
export function RankCard({ row, rank, source, ratio = '2:3', unit, unitOne, onOpen }: {
  row: RankingRow; rank: number; source: SourceKey; ratio?: PosterRatio; unit: string; unitOne?: string;
  onOpen?: (trigger: HTMLElement) => void;
}) {
  return (
    <article className={onOpen ? 'ov-rank ov-rank--interactive' : 'ov-rank'} data-source={source}>
      <div className="ov-rank__art">
        <Poster eventId={row.image_event} title={row.name} source={source} ratio={ratio} />
        <span className="ov-rank__no k-num" aria-hidden="true">{rankLabel(rank)}</span>
      </div>
      <h3 className="ov-rank__name" title={row.name}>
        {onOpen ? (
          <button
            type="button"
            className="ov-rank__btn"
            aria-label={L(`Ayrıntılar: ${row.name}`, `Details: ${row.name}`)}
            onClick={(e) => onOpen(e.currentTarget)}
          >
            {row.name}
          </button>
        ) : row.name}
      </h3>
      <p className="ov-rank__meta k-num">{rankMeta(row, unit, unitOne)}</p>
    </article>
  );
}

/**
 * Dönemin anlatı cümlesi ("Kasım 2026'da 38 sa müzik dinledin, …"). Yalnız Özetler sayfasının kapağında kullanılır:
 * Genel bakış sayıları KPI kartlarında verir, anlatı Özetler'e aittir (iki sayfa aynı şeyi söylemesin).
 */
export function PeriodSentence({ summary, periodKey, className }: { summary: StatsSummary; periodKey: string; className?: string }) {
  const parts = sentenceParts(summary.totals, summary.usage);
  return (
    <p className={['ov-sentence', className].filter(Boolean).join(' ')}>
      {periodPhrase(periodKey)}{L(' ', ' you ')}
      {parts.map((p, i) => (
        <span key={p.source}>
          {p.pre && `${p.pre} `}
          <span className="ov-num" data-source={p.source}><CountUp value={p.value} format={p.fmt} duration={1100} /></span>{p.rest && ` ${p.rest}`}
          {i === parts.length - 1 ? '.' : i === parts.length - 2 ? L(' ve ', ' and ') : ', '}
        </span>
      ))}
    </p>
  );
}
