// Wrapped sunum ekranı (`/app/wrapped/:year`): hikâye gibi tam ekran kartlar. Kabuğun dışında, tembel parça.
// Geçiş: klavye (← → ↑ ↓, PageUp/Down, Boşluk, Home/End, Esc), fare tekerleği ve dokunma (sol üçte bir geri,
// kalanı ileri; kaydırma). `prefers-reduced-motion`'da yalnız solma, sayaç animasyonsuz.
import './wrapped.css';
import { ChevronLeft, ChevronRight, ImageDown, Info, LoaderCircle, RotateCcw, TriangleAlert, X } from 'lucide-react';
import { motion, useReducedMotion } from 'motion/react';
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { Link, Navigate, useLocation, useParams } from 'react-router';
import { eventImageUrl, getWrapped, getWrappedBusiestDays, getWrappedDayParts, getWrappedGenres } from '../../api/endpoints';
import { describeError, isApiError, isPasswordRequired } from '../../api/errors';
import { LOGIN_PATH } from '../../api/client';
import { useQuery } from '../../api/useQuery';
import { CountUp } from '../../components/CountUp';
import { Poster } from '../../components/Poster';
import { L } from '../../lib/i18n';
import { SOURCES } from '../../lib/sources';
import { exitPath, keptSearch, wrappedPath } from '../../lib/wrapped';
import { buildWrapped, type WrappedChart, type WrappedExtras, type WrappedList, type WrappedModel, type WrappedSlide } from './model';
import { ShareSheet } from './ShareSheet';

export const FIRST_YEAR = 1970;
export const currentYear = (now: Date = new Date()) => now.getFullYear();

/** Yol parçası geçerli bir yıl mı (sunucuyla aynı kural: 4 rakam, 1970 ile bu yıl arası)? */
export function parseYear(raw: string | undefined, now: Date = new Date()): number | null {
  if (!raw || !/^\d{4}$/.test(raw)) return null;
  const y = Number(raw);
  return y >= FIRST_YEAR && y <= currentYear(now) ? y : null;
}

// ---- veri -------------------------------------------------------------------------------------------

function useWrapped(year: number | null) {
  const key = year === null ? null : `wrapped|${year}`;
  const [pendingKey, setPendingKey] = useState<string | null>(null);
  const q = useQuery(key, (signal) => {
    setPendingKey(null);
    return getWrapped(year!, { signal, onPending: () => setPendingKey(key) });
  }, { staleMs: 30_000 });
  return { ...q, computing: q.loading && pendingKey === key && key !== null };
}

/**
 * Ek kart verileri (günün bölümleri, en yoğun günler, türler): üç ayrı uç. Hata ya da boş yanıt yalnız o kartı
 * düşürür (`null`), Wrapped'in geri kalanı bozulmaz. Deste kurulmadan önce üçünün de sonuçlanması beklenir
 * (kart sırası sonradan kaymasın).
 */
function useWrappedExtras(year: number | null): { loading: boolean; extras: WrappedExtras } {
  const k = (part: string) => (year === null ? null : `wrapped|${part}|${year}`);
  const opts = { staleMs: 30_000 };
  const dp = useQuery(k('day-parts'), (signal) => getWrappedDayParts(year!, { signal, onPending: () => undefined }), opts);
  const bd = useQuery(k('busiest-days'), (signal) => getWrappedBusiestDays(year!, { signal, onPending: () => undefined }), opts);
  const ge = useQuery(k('genres'), (signal) => getWrappedGenres(year!, { signal, onPending: () => undefined }), opts);
  const extras = useMemo<WrappedExtras>(() => ({ dayParts: dp.data ?? null, busiestDays: bd.data ?? null, genres: ge.data ?? null }), [dp.data, bd.data, ge.data]);
  return { loading: dp.loading || bd.loading || ge.loading, extras };
}

// ---- gezinme ------------------------------------------------------------------------------------------

const WHEEL_LOCK_MS = 650;
const SWIPE_PX = 48;

function isInteractive(t: EventTarget | null): boolean {
  return t instanceof Element && !!t.closest('a, button, input, select, textarea, [role="dialog"], canvas');
}

function useDeck(count: number, onExit: () => void, paused: boolean, interceptNext: { current: (() => boolean) | null }) {
  const [index, setIndex] = useState(0);
  const [dir, setDir] = useState<1 | -1>(1);
  const go = useCallback((n: number) => {
    setIndex((i) => {
      const next = Math.max(0, Math.min(count - 1, n));
      if (next !== i) setDir(next > i ? 1 : -1);
      return next;
    });
  }, [count]);
  const rawStep = useCallback((d: 1 | -1) => setIndex((i) => {
    const next = Math.max(0, Math.min(count - 1, i + d));
    if (next !== i) setDir(d);
    return next;
  }), [count]);
  /** İleri hareketi önce karta sorulur: kapalı bir "tahmin et" varsa onu açar, kart değişmez. */
  const step = useCallback((d: 1 | -1) => {
    if (d === 1 && interceptNext.current?.()) return;
    rawStep(d);
  }, [rawStep, interceptNext]);

  useEffect(() => {
    if (paused) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.altKey || e.ctrlKey || e.metaKey) return;
      if (e.key === 'Escape') return onExit();
      if (isInteractive(e.target) && (e.key === ' ' || e.key === 'Enter')) return; // düğmenin kendi eylemi
      const next = ['ArrowRight', 'ArrowDown', 'PageDown', ' '].includes(e.key);
      const prev = ['ArrowLeft', 'ArrowUp', 'PageUp'].includes(e.key);
      if (next || prev) {
        e.preventDefault();
        step(next ? 1 : -1);
      } else if (e.key === 'Home') {
        e.preventDefault();
        go(0);
      } else if (e.key === 'End') {
        e.preventDefault();
        go(count - 1);
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [paused, step, go, count, onExit]);

  const wheelAt = useRef(0);
  const onWheel = useCallback((e: React.WheelEvent<HTMLElement>) => {
    if (paused) return;
    const d = Math.abs(e.deltaY) >= Math.abs(e.deltaX) ? e.deltaY : e.deltaX;
    if (Math.abs(d) < 24) return;
    // Kart ekrana sığmıyorsa (küçük ekran) önce kartın kendisi kayar; kenara gelince sonraki karta geçilir.
    const el = e.currentTarget;
    if (Math.abs(e.deltaY) >= Math.abs(e.deltaX) && el.scrollHeight > el.clientHeight + 1) {
      const atTop = el.scrollTop <= 0;
      const atBottom = el.scrollTop + el.clientHeight >= el.scrollHeight - 1;
      if ((d > 0 && !atBottom) || (d < 0 && !atTop)) return;
    }
    const now = Date.now();
    if (now - wheelAt.current < WHEEL_LOCK_MS) return;
    wheelAt.current = now;
    step(d > 0 ? 1 : -1);
  }, [paused, step]);

  const down = useRef<{ x: number; y: number; type: string } | null>(null);
  const onPointerDown = useCallback((e: React.PointerEvent) => {
    down.current = isInteractive(e.target) ? null : { x: e.clientX, y: e.clientY, type: e.pointerType };
  }, []);
  const onPointerUp = useCallback((e: React.PointerEvent<HTMLElement>) => {
    const start = down.current;
    down.current = null;
    if (!start || paused) return;
    const dx = e.clientX - start.x;
    const dy = e.clientY - start.y;
    if (Math.abs(dx) > SWIPE_PX && Math.abs(dx) > Math.abs(dy)) return step(dx < 0 ? 1 : -1);
    if (Math.abs(dy) > SWIPE_PX) return step(dy < 0 ? 1 : -1);
    // Dokunma (fare değil): sol üçte bir geri, kalanı ileri.
    if (start.type === 'mouse' || Math.abs(dx) > 10 || Math.abs(dy) > 10) return;
    const rect = e.currentTarget.getBoundingClientRect();
    step(e.clientX - rect.left < rect.width / 3 ? -1 : 1);
  }, [paused, step]);

  return { index, dir, go, step, onWheel, onPointerDown, onPointerUp };
}

// ---- kart parçaları -----------------------------------------------------------------------------------

function Big({ slide }: { slide: WrappedSlide }) {
  if (!slide.big) return slide.title ? <h2 className="wr-title">{slide.title}</h2> : null;
  const { value, format, unit } = slide.big;
  return (
    <h2 className="wr-big">
      <span className="wr-big__num"><CountUp value={value} format={format} duration={1200} /></span>
      <span className="wr-big__unit">{unit}</span>
    </h2>
  );
}

function List({ list }: { list: WrappedList }) {
  return (
    <section className="wr-list" data-images={list.images}>
      <h3 className="wr-list__title">{list.title}</h3>
      {/* Satırlar sondan başa belirir (5 → 1): en sevilen en son gelir. */}
      <ol className="wr-list__rows" style={{ ['--n' as string]: list.rows.length }}>
        {list.rows.map((r, i) => (
          <li key={`${i}-${r.name}`} className="wr-row" style={{ ['--i' as string]: i }}>
            <span className="wr-row__no" aria-hidden="true">{i + 1}</span>
            {list.images && (
              <span className="wr-row__art" data-ratio={list.ratio}>
                <Poster eventId={r.eventId} title={r.name} ratio={list.ratio} hover={false} />
              </span>
            )}
            <span className="wr-row__text">
              <span className="wr-row__name" title={r.name}>{r.name}</span>
              {r.meta && <span className="wr-row__meta">{r.meta}</span>}
            </span>
          </li>
        ))}
      </ol>
      {list.more && <p className="wr-list__more">{list.more}</p>}
    </section>
  );
}

function Chart({ chart }: { chart: WrappedChart }) {
  return (
    <section className="wr-chart" data-source={chart.source}>
      <h3 className="wr-list__title">{chart.title}</h3>
      <ul className="wr-chart__rows" style={{ ['--n' as string]: chart.bars.length }}>
        {chart.bars.map((b, i) => (
          <li key={`${i}-${b.label}`} className="wr-bar-row" style={{ ['--i' as string]: i }}>
            <span className="wr-bar-row__label" title={b.label}>{b.label}</span>
            <span className="wr-bar-row__value">{b.value}</span>
            <span className="wr-bar-row__track" aria-hidden="true">
              <span className="wr-bar-row__fill" style={{ ['--p' as string]: Math.round(b.ratio * 1000) / 10 }} />
            </span>
          </li>
        ))}
      </ul>
    </section>
  );
}

function SlideBody({ slide, model, onShare, onRestart, onNext, hidden, onReveal, guess }: {
  slide: WrappedSlide; model: WrappedModel; onShare: () => void; onRestart: () => void; onNext: () => void;
  /** Öne çıkan henüz kapalı ("tahmin et"). */
  hidden: boolean; onReveal: (guess?: string) => void;
  /** Kullanıcının seçtiği tahmin (seçenekle açıldıysa). */
  guess?: string;
}) {
  const intro = slide.id === 'intro';
  const outro = slide.id === 'outro';
  const sources = useMemo(() => [...new Set(model.slides.flatMap((s) => (s.source ? [s.source] : [])))], [model]);
  return (
    <div className="wr-card" data-kind={intro ? 'intro' : outro ? 'outro' : slide.id === 'music-persona' ? 'persona' : 'section'} data-feature={slide.feature ? 'true' : 'false'}>
      <div className="wr-card__main">
        <p className="wr-eyebrow">
          {slide.source && <span className="wr-eyebrow__dot" aria-hidden="true" />}
          {slide.eyebrow}
        </p>
        {intro ? <h2 className="wr-year">{slide.title}</h2> : <Big slide={slide} />}
        {slide.big && slide.title && <p className="wr-sub">{slide.title}</p>}
        {slide.lead && <p className="wr-lead">{slide.lead}</p>}
        {intro && (
          <ul className="wr-chips" aria-label={L('Bu yılın bölümleri', 'Sections this year')}>
            {sources.map((s) => (
              <li key={s} className="wr-chip" data-source={s}>{SOURCES[s].label}</li>
            ))}
          </ul>
        )}
        {slide.facts.length > 0 && (
          <dl className={outro ? 'wr-facts wr-facts--recap' : 'wr-facts'}>
            {slide.facts.map((f, i) => (
              <div key={`${i}-${f.label}`} className="wr-fact" data-source={outro ? model.share.stats[i]?.source : undefined}>
                <dt>{f.label}</dt>
                <dd>{f.value}</dd>
              </div>
            ))}
          </dl>
        )}
        {slide.lists.length > 0 && (
          <div className="wr-lists" data-count={slide.lists.length}>
            {slide.lists.map((l) => <List key={l.title} list={l} />)}
          </div>
        )}
        {slide.charts && slide.charts.length > 0 && (
          <div className="wr-charts" data-count={slide.charts.length}>
            {slide.charts.map((c) => <Chart key={c.source} chart={c} />)}
          </div>
        )}
        {slide.notes.length > 0 && (
          <ul className="wr-notes">
            {slide.notes.map((n) => (
              <li key={n}><Info size={14} aria-hidden="true" />{n}</li>
            ))}
          </ul>
        )}
        {intro && (
          <button type="button" className="k-btn wr-cta" onClick={onNext}>
            {L('Başla', 'Start')} <ChevronRight size={16} aria-hidden="true" />
          </button>
        )}
        {outro && (
          <div className="wr-actions">
            <button type="button" className="k-btn wr-cta" onClick={onShare}>
              <ImageDown size={16} aria-hidden="true" /> {L('Paylaşım görseli', 'Share image')}
            </button>
            <button type="button" className="k-btn" onClick={onRestart}>
              <RotateCcw size={16} aria-hidden="true" /> {L('Baştan izle', 'Watch again')}
            </button>
          </div>
        )}
      </div>
      {slide.feature && hidden && (
        <figure className="wr-feature" data-ratio={slide.feature.ratio} data-hidden="true">
          <button type="button" className="wr-feature__art wr-feature__guess" onClick={() => onReveal()} aria-label={L(`${slide.feature.label}: göster`, `${slide.feature.label}: reveal`)}>
            <span className="wr-feature__q" aria-hidden="true">?</span>
          </button>
          <figcaption>
            <span className="wr-feature__label">{slide.feature.label}</span>
            <strong className="wr-feature__name">{L('Tahmin et…', 'Take a guess…')}</strong>
            {slide.feature.choices ? (
              <div className="wr-choices" role="group" aria-label={L('Seçenekler', 'Choices')}>
                {slide.feature.choices.map((c) => (
                  <button key={c.name} type="button" className="wr-choice" onClick={() => onReveal(c.name)}>{c.name}</button>
                ))}
              </div>
            ) : (
              <span className="wr-feature__meta">{L('Göstermek için dokun ya da ileri', 'Tap or go forward to reveal')}</span>
            )}
          </figcaption>
        </figure>
      )}
      {slide.feature && !hidden && (
        <figure className="wr-feature" data-ratio={slide.feature.ratio} data-revealed={slide.reveal ? 'true' : undefined}>
          <div className="wr-feature__art">
            <Poster eventId={slide.feature.row.eventId} title={slide.feature.row.name} ratio={slide.feature.ratio} hover={false} />
          </div>
          <figcaption>
            <span className="wr-feature__label">{slide.feature.label}</span>
            <strong className="wr-feature__name">{slide.feature.row.name}</strong>
            {slide.feature.row.meta && <span className="wr-feature__meta">{slide.feature.row.meta}</span>}
            {guess !== undefined && <GuessResult guess={guess} feature={slide.feature} />}
          </figcaption>
        </figure>
      )}
    </div>
  );
}

function GuessResult({ guess, feature }: { guess: string; feature: NonNullable<WrappedSlide['feature']> }) {
  const right = guess === feature.row.name;
  const rank = feature.choices?.find((c) => c.name === guess)?.rank;
  return (
    <span className="wr-guess" data-right={right} role="status">
      {right
        ? L('Bildin!', 'You got it!')
        : rank ? L(`Değil: ${guess} ${rank}. sıradaydı.`, `Not quite: ${guess} came ${rank}${rank === 2 ? 'nd' : rank === 3 ? 'rd' : 'th'}.`) : L('Değil.', 'Not quite.')}
    </span>
  );
}

// ---- çerçeve ve durum ekranları -----------------------------------------------------------------------

function YearNav({ year, search }: { year: number; search: string }) {
  const prev = year > FIRST_YEAR ? year - 1 : null;
  const next = year < currentYear() ? year + 1 : null;
  return (
    <nav className="wr-yearnav" aria-label={L('Yıl', 'Year')}>
      {prev !== null ? (
        <Link className="k-iconbtn" to={wrappedPath(prev, search)} aria-label={L(`${prev} yılı`, `Year ${prev}`)}><ChevronLeft size={18} /></Link>
      ) : <span className="k-iconbtn" aria-hidden="true" data-disabled="true"><ChevronLeft size={18} /></span>}
      <span className="wr-yearnav__label">{year}</span>
      {next !== null ? (
        <Link className="k-iconbtn" to={wrappedPath(next, search)} aria-label={L(`${next} yılı`, `Year ${next}`)}><ChevronRight size={18} /></Link>
      ) : <span className="k-iconbtn" aria-hidden="true" data-disabled="true"><ChevronRight size={18} /></span>}
    </nav>
  );
}

function Frame({ year, search, children, top }: { year: number | null; search: string; children: ReactNode; top?: ReactNode }) {
  return (
    <div className="wr">
      <div className="wr-glow" aria-hidden="true" />
      <header className="wr-bar">
        <Link className="k-iconbtn wr-close" to={exitPath(year ?? currentYear(), search)} aria-label={L('Kapat', 'Close')}>
          <X size={20} />
        </Link>
        {year !== null && <YearNav year={year} search={search} />}
        <div className="wr-bar__end">{top}</div>
      </header>
      {children}
    </div>
  );
}

function StateScreen({ kind, title, text, children }: { kind: string; title: string; text?: ReactNode; children?: ReactNode }) {
  const Icon = kind === 'computing' || kind === 'loading' ? LoaderCircle : kind === 'empty' ? Info : TriangleAlert;
  return (
    <main className="wr-state" data-state={kind} role={kind === 'error' || kind === 'budget' || kind === 'invalid' ? 'alert' : 'status'} aria-live="polite">
      <span className="wr-state__icon" aria-hidden="true"><Icon size={28} /></span>
      <h1 className="wr-state__title">{title}</h1>
      {text && <p className="wr-state__text">{text}</p>}
      {kind === 'computing' && (
        <span className="wr-state__bars" aria-hidden="true"><i /><i /><i /><i /><i /></span>
      )}
      {children && <div className="wr-state__actions">{children}</div>}
    </main>
  );
}

function Deck({ model, search }: { model: WrappedModel; search: string }) {
  const reduce = useReducedMotion();
  const [sharing, setSharing] = useState(false);
  const exitRef = useRef<HTMLAnchorElement | null>(null);
  const location = useLocation();
  const onExit = useCallback(() => exitRef.current?.click(), []);
  const total = model.slides.length;
  const [revealed, setRevealed] = useState<ReadonlySet<string>>(() => new Set());
  const interceptRef = useRef<(() => boolean) | null>(null);
  const deck = useDeck(total, onExit, sharing, interceptRef);
  const slide = model.slides[deck.index]!;
  const hidden = !!slide.reveal && !revealed.has(slide.id);
  const [guesses, setGuesses] = useState<Readonly<Record<string, string>>>({});
  const reveal = useCallback((id: string, guess?: string) => {
    if (guess !== undefined) setGuesses((g) => ({ ...g, [id]: guess }));
    setRevealed((r) => new Set(r).add(id));
  }, []);
  interceptRef.current = hidden ? () => { reveal(slide.id); return true; } : null;
  const stageRef = useRef<HTMLDivElement>(null);
  useEffect(() => { stageRef.current?.focus({ preventScroll: true }); }, [location.pathname]);
  useEffect(() => { stageRef.current?.scrollTo?.({ top: 0 }); }, [deck.index]);
  const backdrop = slide.feature?.row.eventId;
  // Yalnız giriş animasyonu (kart anahtarla yeniden kurulur): AnimatePresence ortak motion parçasını büyütürdü.
  const initial = reduce ? { opacity: 0 } : { opacity: 0, x: deck.dir * 56, scale: 0.98 };
  return (
    <div className="wr" data-source={slide.source}>
      <div className="wr-glow" aria-hidden="true" />
      {backdrop && <BackdropImage key={backdrop} eventId={backdrop} />}
      <header className="wr-bar">
        <Link ref={exitRef} className="k-iconbtn wr-close" to={exitPath(model.year, search)} aria-label={L('Kapat', 'Close')}>
          <X size={20} />
        </Link>
        <YearNav year={model.year} search={search} />
        <div className="wr-bar__end">
          <button type="button" className="k-iconbtn" onClick={() => setSharing(true)} aria-label={L('Paylaşım görseli', 'Share image')} title={L('Paylaşım görseli', 'Share image')}>
            <ImageDown size={18} />
          </button>
        </div>
      </header>
      <div className="wr-progress" role="tablist" aria-label={L('Kartlar', 'Cards')}>
        {model.slides.map((s, i) => (
          <button
            key={s.id} type="button" role="tab" className="wr-progress__seg" data-state={i < deck.index ? 'done' : i === deck.index ? 'active' : 'todo'}
            aria-selected={i === deck.index} aria-label={L(`${i + 1}. kart: ${s.eyebrow}`, `Card ${i + 1}: ${s.eyebrow}`)} onClick={() => deck.go(i)}
          />
        ))}
      </div>
      <div
        ref={stageRef}
        className="wr-stage"
        tabIndex={-1}
        aria-roledescription={L('kart dizisi', 'card deck')}
        aria-label={L(`${model.year} yılın özeti`, `${model.year} in review`)}
        onWheel={deck.onWheel}
        onPointerDown={deck.onPointerDown}
        onPointerUp={deck.onPointerUp}
      >
        <motion.section
          key={slide.id}
          className="wr-slide"
          data-source={slide.source}
          role="group"
          aria-roledescription={L('kart', 'card')}
          aria-label={`${deck.index + 1} / ${total}: ${slide.eyebrow}`}
          initial={initial}
          animate={{ opacity: 1, x: 0, scale: 1 }}
          transition={{ duration: reduce ? 0.15 : 0.42, ease: [0.22, 1, 0.36, 1] }}
        >
          <SlideBody slide={slide} model={model} onShare={() => setSharing(true)} onRestart={() => deck.go(0)} onNext={() => deck.step(1)} hidden={hidden} onReveal={(g) => reveal(slide.id, g)} guess={guesses[slide.id]} />
        </motion.section>
      </div>
      <footer className="wr-foot">
        <button type="button" className="k-iconbtn" onClick={() => deck.step(-1)} disabled={deck.index === 0} aria-label={L('Önceki kart', 'Previous card')}>
          <ChevronLeft size={20} />
        </button>
        <span className="wr-foot__count" aria-live="polite">{deck.index + 1} / {total}</span>
        <button type="button" className="k-iconbtn" onClick={() => deck.step(1)} disabled={deck.index === total - 1} aria-label={L('Sonraki kart', 'Next card')}>
          <ChevronRight size={20} />
        </button>
      </footer>
      {sharing && <ShareSheet summary={model.share} onClose={() => setSharing(false)} />}
    </div>
  );
}

function BackdropImage({ eventId }: { eventId: string }) {
  const [failed, setFailed] = useState(false);
  if (failed) return null;
  return (
    <div className="wr-backdrop" aria-hidden="true">
      <img src={eventImageUrl(eventId)} alt="" decoding="async" onError={() => setFailed(true)} />
    </div>
  );
}

// ---- sayfa ----------------------------------------------------------------------------------------------

export function WrappedPage() {
  const { year: raw } = useParams();
  const { search } = useLocation();
  const year = parseYear(raw);
  const q = useWrapped(year);
  const ex = useWrappedExtras(year);
  const model = useMemo(() => (q.data ? buildWrapped(q.data, ex.extras) : null), [q.data, ex.extras]);

  if (year === null) {
    return (
      <Frame year={null} search={search}>
        <StateScreen kind="invalid" title={L('Bu yıl için özet yok', 'No recap for this year')} text={L(`Yıl 1970 ile ${currentYear()} arasında olmalı.`, `The year must be between 1970 and ${currentYear()}.`)}>
          <Link className="k-btn" to={wrappedPath(currentYear(), search)}>{L(`${currentYear()} yılına git`, `Go to ${currentYear()}`)}</Link>
        </StateScreen>
      </Frame>
    );
  }
  if (q.computing) {
    return (
      <Frame year={year} search={search}>
        <StateScreen kind="computing" title={L(`${year} hesaplanıyor`, `Crunching ${year}`)} text={L('Bütün yılın kayıtları taranıyor; büyük kasalarda biraz sürebilir. Sayfayı açık bırakman yeterli.', 'Going through the whole year; on a large vault this can take a little while. Just keep this page open.')} />
      </Frame>
    );
  }
  // Ana belge geldi ama ek uçlar sürüyorsa kart sırası kaymasın diye yükleniyor ekranı sürer.
  if (q.loading || (q.data && ex.loading)) {
    return (
      <Frame year={year} search={search}>
        <StateScreen kind="loading" title={L('Yükleniyor', 'Loading')} />
      </Frame>
    );
  }
  if (q.error) {
    const e = q.error;
    const status = isApiError(e) ? e.status : 0;
    if (status === 422) {
      return (
        <Frame year={year} search={search}>
          <StateScreen kind="budget" title={L('Bu yıl tek seferde hesaplanamadı', 'This year was too big to compute at once')} text={L('Kayıtlar hesap bütçesini aştı; yarım özet gösterilmez. Yıllık görünümde ay ay bakabilirsin.', 'The records went over the compute budget, and a partial recap is never shown. You can still browse the year month by month.')}>
            <button type="button" className="k-btn" onClick={q.refetch}>{L('Yeniden dene', 'Try again')}</button>
            <Link className="k-btn" to={`/ozetler${keptSearch(search, { period: String(year) })}`}>{L('Yıllık görünüme git', 'Open the year view')}</Link>
          </StateScreen>
        </Frame>
      );
    }
    if (status === 400) {
      return (
        <Frame year={year} search={search}>
          <StateScreen kind="invalid" title={L('Bu yıl için özet yok', 'No recap for this year')} text={describeError(e)}>
            <Link className="k-btn" to={wrappedPath(currentYear(), search)}>{L(`${currentYear()} yılına git`, `Go to ${currentYear()}`)}</Link>
          </StateScreen>
        </Frame>
      );
    }
    return (
      <Frame year={year} search={search}>
        <StateScreen kind="error" title={L('Özet alınamadı', 'Could not load the recap')} text={describeError(e)}>
          {isPasswordRequired(e)
            ? <a className="k-btn" href={LOGIN_PATH}>{L('Parolayla giriş yap', 'Sign in with password')}</a>
            : <button type="button" className="k-btn" onClick={q.refetch}>{L('Yeniden dene', 'Try again')}</button>}
        </StateScreen>
      </Frame>
    );
  }
  if (!model) return null;
  if (model.empty) {
    return (
      <Frame year={year} search={search}>
        <StateScreen kind="empty" title={L(`${year} için kayıt yok`, `Nothing recorded in ${year}`)} text={model.partialNote ?? L('Bu yıl hiçbir kaynaktan veri gelmemiş (ya da görünüm bu bölümleri gizliyor). Başka bir yıla geçebilirsin.', 'No source has data for this year (or the view hides these sections). Try another year.')} />
      </Frame>
    );
  }
  return <Deck key={year} model={model} search={search} />;
}

/** `/wrapped` → içinde bulunulan yıl. */
export function WrappedIndex() {
  const { search } = useLocation();
  return <Navigate to={wrappedPath(currentYear(), search)} replace />;
}
