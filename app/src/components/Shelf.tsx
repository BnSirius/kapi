import { ChevronLeft, ChevronRight } from 'lucide-react';
import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react';
import { SectionHeader } from './SectionHeader';
import { L } from '../lib/i18n';

export interface ShelfProps {
  title: string;
  subtitle?: string;
  /** Başlığın sağındaki bağlantı vb. (oklardan önce). */
  action?: ReactNode;
  /** Raf öğeleri; her biri `.k-shelf__item` genişliğini kendi belirler. */
  children: ReactNode;
  className?: string;
}

/** Başlıklı yatay raf: snap kaydırma ve ok düğmeleri (uçlarda devre dışı). */
export function Shelf({ title, subtitle, action, children, className }: ShelfProps) {
  const track = useRef<HTMLDivElement>(null);
  const [edge, setEdge] = useState({ start: true, end: true });

  const measure = useCallback(() => {
    const el = track.current;
    if (!el) return;
    setEdge({ start: el.scrollLeft <= 2, end: el.scrollLeft + el.clientWidth >= el.scrollWidth - 2 });
  }, []);

  useEffect(() => {
    measure();
    const el = track.current;
    if (!el || typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [measure, children]);

  const scrollBy = (dir: -1 | 1) => {
    const el = track.current;
    if (el) el.scrollBy({ left: dir * el.clientWidth * 0.8, behavior: 'smooth' });
  };

  return (
    <section className={['k-shelf', className].filter(Boolean).join(' ')} aria-label={title}>
      <SectionHeader
        title={title}
        subtitle={subtitle}
        action={
          <>
            {action}
            <div className="k-shelf__arrows">
              <button type="button" className="k-iconbtn" aria-label={L('Geri kaydır', 'Scroll back')} disabled={edge.start} onClick={() => scrollBy(-1)}>
                <ChevronLeft size={18} />
              </button>
              <button type="button" className="k-iconbtn" aria-label={L('İleri kaydır', 'Scroll forward')} disabled={edge.end} onClick={() => scrollBy(1)}>
                <ChevronRight size={18} />
              </button>
            </div>
          </>
        }
      />
      <div className="k-shelf__track" ref={track} onScroll={measure} tabIndex={0}>
        {children}
      </div>
    </section>
  );
}

/** Rafta tek öğe sarmalayıcısı (genişlik: `--shelf-item`, varsayılan 160px). */
export function ShelfItem({ children, width }: { children: ReactNode; width?: number }) {
  return (
    <div className="k-shelf__item" style={width ? { ['--shelf-item' as string]: `${width}px` } : undefined}>
      {children}
    </div>
  );
}
