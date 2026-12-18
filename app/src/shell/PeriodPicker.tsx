import { ChevronLeft, ChevronRight, Ellipsis, Sparkles } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { Link, useLocation } from 'react-router';
import { wrappedPath } from '../lib/wrapped';
import { KIND_LABEL, PERIOD_KINDS, periodShortLabel } from '../lib/period';
import { PHONE_QUERY, useMediaQuery } from './useMediaQuery';
import { usePeriod, type PeriodState } from './usePeriod';
import { L } from '../lib/i18n';

function Kinds({ p }: { p: PeriodState }) {
  // Tek türlü sayfada (Yıl özeti) tür seçimi yok.
  if (p.kinds.length < 2) return null;
  return (
    <div className="k-seg" role="group" aria-label={L('Dönem türü', 'Period type')}>
      {PERIOD_KINDS.filter((k) => p.kinds.includes(k)).map((k) => (
        <button key={k} type="button" className="k-seg__btn" aria-pressed={p.kind === k} onClick={() => p.setKind(k)}>
          {KIND_LABEL[k]}
        </button>
      ))}
    </div>
  );
}

function Stepper({ p, today, short = false }: { p: PeriodState; today: boolean; short?: boolean }) {
  return (
    <div className="k-period__nav">
      <button type="button" className="k-iconbtn" aria-label={L('Önceki dönem', 'Previous period')} disabled={!p.canPrev} onClick={() => p.shift(-1)}>
        <ChevronLeft size={18} />
      </button>
      <span className="k-period__label" aria-live="polite" title={p.label}>
        {short ? periodShortLabel(p.key) : p.label}
      </span>
      <button type="button" className="k-iconbtn" aria-label={L('Sonraki dönem', 'Next period')} disabled={!p.canNext} onClick={() => p.shift(1)}>
        <ChevronRight size={18} />
      </button>
      {today && (
        <button type="button" className="k-btn k-btn--sm" disabled={p.isCurrent} onClick={p.today}>
          {L('Bugün', 'Today')}
        </button>
      )}
    </div>
  );
}

function CompareSwitch({ p }: { p: PeriodState }) {
  return (
    <label className="k-switch">
      <input type="checkbox" checked={p.compare} onChange={(e) => p.setCompare(e.target.checked)} />
      <span className="k-switch__track" aria-hidden="true" />
      <span className="k-switch__text">{L('Karşılaştır', 'Compare')}</span>
    </label>
  );
}

/** Yıl seçiliyken o yılın Wrapped sunumuna bağlantı (sorgu dizesindeki harness/senaryo parametreleri korunur). */
export function WrappedLink({ p, onClick }: { p: PeriodState; onClick?: () => void }) {
  const { search } = useLocation();
  if (p.kind !== 'year') return null;
  const year = p.parsed.start.getUTCFullYear();
  return (
    <Link className="k-btn k-btn--sm k-period__wrapped" to={wrappedPath(year, search)} onClick={onClick} aria-label={L(`${year} yılının özet sunumu (Wrapped)`, `${year} Wrapped`)}>
      <Sparkles size={14} aria-hidden="true" /><span className="k-period__wrapped-text">Wrapped</span>
    </Link>
  );
}

/** Telefon: ikincil denetimler (Bugün, Karşılaştır) ⋯ açılır menüsünde. */
function MoreMenu({ p, onOpenChange }: { p: PeriodState; onOpenChange: (open: boolean) => void }) {
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  const change = (v: boolean) => {
    setOpen(v);
    onOpenChange(v);
  };
  useEffect(() => {
    if (!open) return;
    const onDown = (e: Event) => {
      if (ref.current && !ref.current.contains(e.target as Node)) {
        setOpen(false);
        onOpenChange(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        setOpen(false);
        onOpenChange(false);
      }
    };
    document.addEventListener('pointerdown', onDown);
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('pointerdown', onDown);
      document.removeEventListener('keydown', onKey);
    };
  }, [open, onOpenChange]);
  return (
    <div className="k-period__more" ref={ref}>
      <button type="button" className="k-iconbtn" aria-label={L('Dönem seçenekleri', 'Period options')} aria-haspopup="true" aria-expanded={open} onClick={() => change(!open)}>
        <Ellipsis size={20} />
      </button>
      {open && (
        <div className="k-popover" role="group" aria-label={L('Dönem seçenekleri', 'Period options')}>
          <CompareSwitch p={p} />
          <button type="button" className="k-btn k-btn--sm" disabled={p.isCurrent} onClick={() => { p.today(); change(false); }}>
            {L('Bugün', 'Today')}
          </button>
          <WrappedLink p={p} onClick={() => change(false)} />
        </div>
      )}
    </div>
  );
}

/** Gün/Hafta/Ay/Yıl sekmesi, ‹ ›, "Bugün" ve karşılaştırma anahtarı. Durum URL'dedir. Telefonda tek satır + ⋯ menüsü. */
export function PeriodPicker({ onMenuOpenChange }: { onMenuOpenChange?: (open: boolean) => void } = {}) {
  const p = usePeriod();
  const phone = useMediaQuery(PHONE_QUERY);
  if (phone) {
    return (
      <div className="k-period" data-compact="true">
        <Kinds p={p} />
        <Stepper p={p} today={false} short />
        <MoreMenu p={p} onOpenChange={onMenuOpenChange ?? (() => {})} />
      </div>
    );
  }
  return (
    <div className="k-period">
      <Kinds p={p} />
      <Stepper p={p} today />
      <CompareSwitch p={p} />
      <WrappedLink p={p} />
    </div>
  );
}
