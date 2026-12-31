import {
  BookOpen, Clapperboard, Disc3, Globe, Lock, Music, Search, Star, TriangleAlert, Tv, User, Gamepad2, X,
} from 'lucide-react';
import { useEffect, useId, useMemo, useRef, useState, type FormEvent } from 'react';
import { Link, useSearchParams } from 'react-router';
import { useCatalogSearch } from '../api/hooks';
import type { CatalogMediaKind, CatalogSearchItem, ReviewItem, ReviewKind } from '../api/types';
import { EmptyState, ErrorState, Skeleton, SpoilerText } from '../components';
import { L } from '../lib/i18n';
import { formatReviewDate, reviewKindLabel } from '../lib/reviews';
import type { SourceKey } from '../lib/sources';
import './SearchPage.css';

const DEBOUNCE_MS = 250;
const MUSIC_KINDS: ReadonlySet<string> = new Set(['artist', 'album', 'track']);
const VALID_BACKEND_KINDS: ReadonlySet<string> = new Set([
  'show', 'season', 'episode', 'movie', 'game', 'book', 'artist', 'album', 'track',
]);

type FilterValue = 'all' | 'movie' | 'show' | 'game' | 'book' | 'music' | 'artist' | 'album' | 'track';

function parseFilter(raw: string | null): FilterValue {
  if (!raw) return 'all';
  if (raw === 'music' || raw === 'movie' || raw === 'show' || raw === 'game' || raw === 'book' || raw === 'artist' || raw === 'album' || raw === 'track') {
    return raw;
  }
  return 'all';
}

function sourceForKind(kind: string): SourceKey {
  switch (kind) {
    case 'movie':
    case 'show':
    case 'season':
    case 'episode':
      return 'watch';
    case 'game':
      return 'games';
    case 'book':
      return 'books';
    case 'music':
    case 'artist':
    case 'album':
    case 'track':
      return 'music';
    default:
      return 'watch';
  }
}

function kindMeta(kind: string) {
  switch (kind) {
    case 'show': return { label: L('Dizi', 'Show'), Icon: Tv };
    case 'season': return { label: L('Sezon', 'Season'), Icon: Tv };
    case 'episode': return { label: L('Bölüm', 'Episode'), Icon: Tv };
    case 'movie': return { label: L('Film', 'Movie'), Icon: Clapperboard };
    case 'game': return { label: L('Oyun', 'Game'), Icon: Gamepad2 };
    case 'book': return { label: L('Kitap', 'Book'), Icon: BookOpen };
    case 'artist': return { label: L('Sanatçı', 'Artist'), Icon: User };
    case 'album': return { label: L('Albüm', 'Album'), Icon: Disc3 };
    case 'track': return { label: L('Parça', 'Track'), Icon: Music };
    default: return { label: kind, Icon: Search };
  }
}

function asReviewRecord(raw: Record<string, unknown>): {
  key: string;
  kind: ReviewKind | null;
  title: string;
  rating: number | null;
  body: string;
  spoiler: boolean;
  visibility: 'private' | 'public' | null;
  updatedAt: string;
} {
  const kindRaw = typeof raw.kind === 'string' ? raw.kind : '';
  const kind: ReviewKind | null = kindRaw === 'show' || kindRaw === 'movie' || kindRaw === 'game' || kindRaw === 'book' ? kindRaw : null;
  const itemKey = typeof raw.item_key === 'string' ? raw.item_key : '';
  const title = typeof raw.title === 'string' && raw.title.trim() ? raw.title : L('İnceleme', 'Review');
  const rating = typeof raw.rating === 'number' && Number.isFinite(raw.rating) ? raw.rating : null;
  const body = typeof raw.body === 'string' ? raw.body : '';
  const spoiler = raw.spoiler === true;
  const visibility = raw.visibility === 'public' || raw.visibility === 'private' ? raw.visibility : null;
  const updatedAt = typeof raw.updated_at === 'string' ? raw.updated_at : '';
  return {
    key: `${kindRaw}:${itemKey}:${title}`,
    kind,
    title,
    rating,
    body,
    spoiler,
    visibility,
    updatedAt,
  };
}

function SearchReviewCard({
  raw,
  revealed,
  onToggleSpoiler,
}: {
  raw: Partial<ReviewItem> & Record<string, unknown>;
  revealed: boolean;
  onToggleSpoiler: () => void;
}) {
  const bodyId = useId();
  const r = asReviewRecord(raw);
  const src = r.kind ? sourceForKind(r.kind) : 'watch';
  const dateText = r.updatedAt ? formatReviewDate(r.updatedAt) : '';
  return (
    <article className="srch-review" data-source={src}>
      <div className="srch-review__head">
        <div className="srch-review__intro">
          <div className="srch-review__meta">
            {r.kind && <span className="srch-badge srch-badge--kind">{reviewKindLabel(r.kind)}</span>}
            {r.visibility && (
              <span className={`srch-badge ${r.visibility === 'public' ? 'srch-badge--public' : ''}`}>
                {r.visibility === 'public' ? <Globe size={11} aria-hidden="true" /> : <Lock size={11} aria-hidden="true" />}
                {r.visibility === 'public' ? L('Herkese açık', 'Public') : L('Özel', 'Private')}
              </span>
            )}
            {r.spoiler && (
              <span className="srch-badge srch-badge--spoiler">
                <TriangleAlert size={11} aria-hidden="true" />
                {L('Spoiler', 'Spoiler')}
              </span>
            )}
            {dateText && <time dateTime={r.updatedAt}>{dateText}</time>}
          </div>
          <h4 className="srch-review__title">{r.title}</h4>
        </div>
        {r.rating !== null && (
          <span className="srch-rating k-num" aria-label={L(`Puan: ${r.rating} / 10`, `Rating: ${r.rating} / 10`)}>
            <Star size={12} aria-hidden="true" />
            <span>{r.rating}/10</span>
          </span>
        )}
      </div>
      {r.body && (
        <SpoilerText
          body={r.body}
          spoiler={r.spoiler}
          revealed={revealed}
          bodyId={bodyId}
          toggleAriaLabel={revealed
            ? L(`Spoilerı gizle: ${r.title}`, `Hide spoiler: ${r.title}`)
            : L(`Spoiler içerir — görmek için tıkla: ${r.title}`, `Contains spoiler — click to reveal: ${r.title}`)}
          onToggle={onToggleSpoiler}
        />
      )}
      <div className="srch-review__foot">
        <Link to="/incelemeler" className="srch-review__link">
          {L('İncelemelerde aç', 'Open in Reviews')}
        </Link>
      </div>
    </article>
  );
}

function SearchItemCard({ item }: { item: CatalogSearchItem }) {
  const { label, Icon } = kindMeta(item.kind);
  const src = sourceForKind(item.kind);
  return (
    <Link
      to={`/katalog/${encodeURIComponent(item.id)}`}
      className="srch-item"
      data-source={src}
    >
      <div className="srch-item__icon" aria-hidden="true">
        <Icon size={20} />
      </div>
      <div className="srch-item__body">
        <div className="srch-item__meta">
          <span className="srch-badge srch-badge--kind">{label}</span>
          {item.release_year !== null && (
            <span className="srch-item__year k-num">{item.release_year}</span>
          )}
        </div>
        <h4 className="srch-item__title">{item.title}</h4>
        {item.subtitle && <p className="srch-item__sub">{item.subtitle}</p>}
      </div>
    </Link>
  );
}

export function SearchPage() {
  const [searchParams, setSearchParams] = useSearchParams();
  const initialQ = searchParams.get('q') ?? '';
  const initialFilter = parseFilter(searchParams.get('kind'));

  const [input, setInput] = useState(initialQ);
  const [debouncedQ, setDebouncedQ] = useState(initialQ.trim());
  const [filter, setFilter] = useState<FilterValue>(initialFilter);
  const [revealedKeys, setRevealedKeys] = useState<ReadonlySet<string>>(() => new Set());
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    const paramQ = searchParams.get('q') ?? '';
    const paramFilter = parseFilter(searchParams.get('kind'));
    if (paramQ !== input && paramQ.trim() !== debouncedQ) {
      setInput(paramQ);
      setDebouncedQ(paramQ.trim());
    }
    if (paramFilter !== filter) {
      setFilter(paramFilter);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [searchParams]);

  useEffect(() => {
    const trimmed = input.trim();
    if (trimmed === debouncedQ) return;
    const id = window.setTimeout(() => {
      setDebouncedQ(trimmed);
      setSearchParams((prev) => {
        const next = new URLSearchParams(prev);
        if (trimmed) next.set('q', trimmed);
        else next.delete('q');
        return next;
      }, { replace: true });
    }, DEBOUNCE_MS);
    return () => window.clearTimeout(id);
  }, [input, debouncedQ, setSearchParams]);

  const applyFilter = (nextFilter: FilterValue) => {
    setFilter(nextFilter);
    setSearchParams((prev) => {
      const next = new URLSearchParams(prev);
      if (nextFilter === 'all') next.delete('kind');
      else next.set('kind', nextFilter);
      return next;
    }, { replace: true });
  };

  const handleSubmit = (e: FormEvent) => {
    e.preventDefault();
    const trimmed = input.trim();
    setDebouncedQ(trimmed);
    setSearchParams((prev) => {
      const next = new URLSearchParams(prev);
      if (trimmed) next.set('q', trimmed);
      else next.delete('q');
      return next;
    }, { replace: true });
  };

  const clearQuery = () => {
    setInput('');
    setDebouncedQ('');
    setSearchParams((prev) => {
      const next = new URLSearchParams(prev);
      next.delete('q');
      return next;
    }, { replace: true });
    inputRef.current?.focus();
  };

  const backendKind: CatalogMediaKind | undefined =
    VALID_BACKEND_KINDS.has(filter) ? (filter as CatalogMediaKind) : undefined;
  const searchLimit = filter === 'all' || filter === 'music' ? 50 : 30;

  const query = useCatalogSearch(
    debouncedQ.length > 0 ? { q: debouncedQ, kind: backendKind, limit: searchLimit } : null,
  );

  const visibleItems = useMemo(() => {
    const items = query.data?.items ?? [];
    if (filter === 'music') return items.filter((it) => MUSIC_KINDS.has(it.kind));
    return items;
  }, [query.data?.items, filter]);

  const visibleReviews = useMemo(() => {
    if (filter === 'music' || filter === 'artist' || filter === 'album' || filter === 'track') {
      return [];
    }
    return query.data?.reviews ?? [];
  }, [query.data?.reviews, filter]);

  const toggleSpoiler = (key: string) => {
    setRevealedKeys((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  };

  const isMusicGroupActive = filter === 'music' || filter === 'artist' || filter === 'album' || filter === 'track';
  const mainChips: Array<{ value: FilterValue; label: string; active: boolean }> = [
    { value: 'all', label: L('Tümü', 'All'), active: filter === 'all' },
    { value: 'movie', label: L('Film', 'Movies'), active: filter === 'movie' },
    { value: 'show', label: L('Dizi', 'Shows'), active: filter === 'show' },
    { value: 'game', label: L('Oyun', 'Games'), active: filter === 'game' },
    { value: 'book', label: L('Kitap', 'Books'), active: filter === 'book' },
    { value: 'music', label: L('Müzik', 'Music'), active: isMusicGroupActive },
  ];

  const hasResults = visibleItems.length > 0 || visibleReviews.length > 0;

  return (
    <div className="k-page srch-page">
      <header className="srch-head">
        <div className="srch-head__text">
          <h2 className="srch-head__title">{L('Katalogda ara', 'Search catalog')}</h2>
          <p className="srch-head__sub">
            {L(
              'Kayıtlı film, dizi, oyun, kitap, müzik ve incelemelerinde yerel arama yap.',
              'Search locally across your movies, shows, games, books, music, and reviews.',
            )}
          </p>
        </div>

        <form className="srch-form" role="search" onSubmit={handleSubmit}>
          <label htmlFor="catalog-search-input" className="k-vh">
            {L('Arama sorgusu', 'Search query')}
          </label>
          <Search size={18} className="srch-form__icon" aria-hidden="true" />
          <input
            ref={inputRef}
            id="catalog-search-input"
            type="search"
            className="srch-form__input"
            value={input}
            maxLength={200}
            autoComplete="off"
            placeholder={L('Film, dizi, oyun, kitap, sanatçı veya inceleme ara…', 'Search movies, shows, games, books, artists, or reviews…')}
            onChange={(e) => setInput(e.target.value)}
          />
          {input.length > 0 && (
            <button
              type="button"
              className="k-iconbtn srch-form__clear"
              onClick={clearQuery}
              aria-label={L('Aramayı temizle', 'Clear search')}
            >
              <X size={16} aria-hidden="true" />
            </button>
          )}
          <kbd className="srch-form__kbd" aria-hidden="true">Ctrl+K</kbd>
        </form>

        <div className="srch-filters">
          <div className="srch-tabs" role="group" aria-label={L('Tür filtresi', 'Kind filter')}>
            {mainChips.map((chip) => (
              <button
                key={chip.value}
                type="button"
                className="srch-tab"
                data-source={chip.value === 'all' ? undefined : sourceForKind(chip.value)}
                aria-pressed={chip.active}
                onClick={() => applyFilter(chip.value)}
              >
                {chip.label}
              </button>
            ))}
          </div>

          {isMusicGroupActive && (
            <div className="srch-tabs srch-tabs--sub" data-source="music" role="group" aria-label={L('Müzik alt filtresi', 'Music sub-filter')}>
              {([
                ['music', L('Tümü', 'All')],
                ['artist', L('Sanatçı', 'Artists')],
                ['album', L('Albüm', 'Albums')],
                ['track', L('Parça', 'Tracks')],
              ] as const).map(([value, label]) => (
                <button
                  key={value}
                  type="button"
                  className="srch-tab"
                  aria-pressed={filter === value}
                  onClick={() => applyFilter(value)}
                >
                  {label}
                </button>
              ))}
            </div>
          )}
        </div>
      </header>

      {debouncedQ.length === 0 ? (
        <EmptyState
          icon={Search}
          title={L('Bir başlık, sanatçı ya da inceleme ara', 'Search for a title, artist, or review')}
          description={L(
            'Sonuçlar yazarken otomatik gelir. Kısayol olarak istediğin yerden Ctrl+K / Cmd+K kullanabilirsin.',
            'Results appear automatically as you type. Press Ctrl+K / Cmd+K from anywhere to jump here.',
          )}
          action={(
            <div className="srch-quick">
              <Link className="k-btn k-btn--sm" to="/izleme"><Tv size={14} aria-hidden="true" /><span>{L('İzleme', 'Watching')}</span></Link>
              <Link className="k-btn k-btn--sm" to="/muzik"><Music size={14} aria-hidden="true" /><span>{L('Müzik', 'Music')}</span></Link>
              <Link className="k-btn k-btn--sm" to="/oyunlar"><Gamepad2 size={14} aria-hidden="true" /><span>{L('Oyunlar', 'Games')}</span></Link>
              <Link className="k-btn k-btn--sm" to="/kitaplar"><BookOpen size={14} aria-hidden="true" /><span>{L('Kitaplar', 'Books')}</span></Link>
            </div>
          )}
        />
      ) : query.loading ? (
        <div className="srch-grid" aria-busy="true" aria-label={L('Aranıyor', 'Searching')}>
          {[0, 1, 2, 3].map((i) => <Skeleton key={i} variant="block" height={96} />)}
        </div>
      ) : query.error !== undefined ? (
        <ErrorState
          error={query.error}
          title={L('Arama yapılamadı', 'Could not run search')}
          onRetry={() => query.refetch()}
        />
      ) : !hasResults ? (
        <EmptyState
          icon={Search}
          title={L('Sonuç bulunamadı', 'No results found')}
          description={L(
            `"${debouncedQ}" için eşleşen katalog öğesi veya inceleme yok. Farklı bir kelime ya da tür filtresi dene.`,
            `No matching catalog items or reviews for "${debouncedQ}". Try a different term or kind filter.`,
          )}
        />
      ) : (
        <div className="srch-results">
          {visibleItems.length > 0 && (
            <section className="srch-section" aria-label={L('Katalog sonuçları', 'Catalog results')}>
              <div className="srch-section__head">
                <h3 className="srch-section__title">{L('Katalog', 'Catalog')}</h3>
                <span className="srch-section__count k-num">{visibleItems.length}</span>
              </div>
              <div className="srch-grid">
                {visibleItems.map((item) => (
                  <SearchItemCard key={item.id} item={item} />
                ))}
              </div>
            </section>
          )}

          {visibleReviews.length > 0 && (
            <section className="srch-section" aria-label={L('Eşleşen incelemeler', 'Matching reviews')}>
              <div className="srch-section__head">
                <h3 className="srch-section__title">{L('İncelemeler', 'Reviews')}</h3>
                <Link to="/incelemeler" className="srch-section__link">
                  {L('Tüm incelemeler', 'All reviews')}
                </Link>
              </div>
              <div className="srch-review-list">
                {visibleReviews.map((raw, idx) => {
                  const rec = asReviewRecord(raw);
                  const key = `${rec.key}:${idx}`;
                  return (
                    <SearchReviewCard
                      key={key}
                      raw={raw}
                      revealed={revealedKeys.has(key)}
                      onToggleSpoiler={() => toggleSpoiler(key)}
                    />
                  );
                })}
              </div>
            </section>
          )}
        </div>
      )}
    </div>
  );
}
