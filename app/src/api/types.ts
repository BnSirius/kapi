// spec/openapi/kapi.json (components.schemas) şemalarından elle, birebir yazıldı.
// Zaman damgaları Pydantic biçimidir: `2026-11-19T13:00:00Z` (mikrosaniye yalnız sıfır değilse).

export type Timestamp = string;

export interface ApiErrorBody {
  code: string;
  detail: string;
  /** İsteğe bağlı kararlı neden (snake_case; örn. `lastfm_username_required`, FIELD_INVALID için). */
  reason?: string;
}

export interface JobPending {
  job_id: string;
  status: 'pending';
}

/**
 * `GET /v1/app/session`. `read_only` yalnız oturum açıkken gelir: `owner` → false; `view` ve `local`
 * (masaüstü uygulamasının parolasız oturumu, API-SOZLESMESI §5.12a) → true. Salt okunur oturumda yönetim
 * uçları `403 PASSWORD_REQUIRED` döner.
 */
export interface AppSession {
  authenticated: boolean;
  /** `setup`: masaüstü ilk açılış sihirbazının tek kullanımlık oturumu (7.4a); yönetim uçlarından yalnız dar kümeyi açar. */
  kind: 'owner' | 'view' | 'local' | 'setup' | null;
  locked: boolean;
  read_only?: boolean;
}

// ---- /v1/now -------------------------------------------------------------------------------

export interface NowApp { name: string; since: Timestamp }
/** `image_event`: `/v1/image/events/{id}` için olay kimliği (opsiyonel; yoksa görselsiz yedek gösterilir). */
export interface NowGame { image_event?: string; name: string; since: Timestamp }
export interface Listening { album: string | null; artist: string; image_event?: string; since: Timestamp; title: string }
export interface Watching {
  episode: string | null;
  episode_number: number | null;
  expires_at: Timestamp | null;
  image_event?: string;
  season: number | null;
  show: string | null;
  since: Timestamp;
  started_at: Timestamp | null;
  title: string;
  type: 'movie' | 'episode' | null;
}
/** Görünümde olmayan ya da gizleme kuralıyla eşleşen slotlar `null`. */
export interface NowState {
  app: NowApp | null;
  game: NowGame | null;
  listening: Listening | null;
  updated_at: Timestamp;
  watching: Watching | null;
}

// ---- İstatistik ----------------------------------------------------------------------------

export type PeriodBucket = 'hour' | 'day' | 'week' | 'month';

export interface StatsPeriod {
  bucket: PeriodBucket | null;
  end: Timestamp;
  key: string | null;
  kind: 'day' | 'week' | 'month' | 'year' | 'range';
  start: Timestamp;
  /** Dönem sınırlarının hesaplandığı IANA saat dilimi. */
  timezone: string;
}

export interface Total {
  count: number;
  duration_known_count: number;
  /** Bilinmeyen süre null'dır (uydurulmaz). */
  duration_s: number | null;
  estimated_count: number;
}

/**
 * `totals.watch`: ana toplam + film / bölüm / diğer kırılımı. API üçünü de hep döner (sıfır sayılı nesne);
 * değişmez: `movies + episodes + other == watch` (`distinct_count` hariç). `other` = `show`, türsüz veya bilinmeyen izlemeler.
 */
/** `totals.watch.movies`: `distinct_count` = farklı film (aynı film iki kez izlendiyse `count` 2, `distinct_count` 1). */
export interface MovieTotal extends Total { distinct_count: number }

export interface WatchTotal extends Total {
  /** Dönemde en az bir bölümü/izlemesi olan farklı dizi sayısı (`rankings.shows` kimliği; limitten bağımsız). */
  shows_count: number;
  movies: MovieTotal;
  episodes: Total;
  other: Total;
}

export type TotalKind = 'listen' | 'watch' | 'read' | 'game' | 'achievement' | 'rating' | 'work';
export type Totals = Partial<Record<Exclude<TotalKind, 'watch'>, Total>> & { watch?: WatchTotal };

export interface UsageSeconds { app: number; domain: number }

export interface RankingRow {
  count: number;
  estimated_count: number;
  /** Yalnız tasks, projects ve devices için dolu (görsel kimliği DEĞİL). */
  id?: string;
  /**
   * `/v1/image/events/{id}` için olay kimliği: grubun dönemdeki, görünümün izin verdiği en yeni olayı.
   * Yalnız /v1/stats/* satırlarında ve görselli türlerde (tracks, artists, albums, movies, shows, episodes,
   * books, games, achievements) vardır; /v1/summary hiç taşımaz.
   */
  image_event?: string;
  name: string;
  seconds: number | null;
  /**
   * TMDB kimliği: yalnız /v1/stats/* `movies` ve `shows` satırlarında ve kimliği bilinen başlıklarda vardır
   * (dizide `show_tmdb_id`); bilinmiyorsa alan yoktur. `/v1/summary` taşımaz. Takip düğmesi için.
   */
  tmdb_id?: number;
}

export type RankingKind =
  | 'tracks' | 'artists' | 'albums' | 'movies' | 'shows' | 'episodes' | 'books'
  | 'games' | 'achievements' | 'apps' | 'domains' | 'devices' | 'tasks' | 'projects';

/** `devices` yalnız görünüm `show_device_names` veriyorsa vardır. */
export type Rankings = Partial<Record<RankingKind, RankingRow[]>>;

export type SeriesCountKey = TotalKind;
export type SeriesSecondsKey = 'listen' | 'watch' | 'read' | 'game' | 'app' | 'domain' | 'work';

export interface StatsSeriesRow {
  counts: Partial<Record<SeriesCountKey, number>>;
  date: string;
  end: Timestamp;
  key: string;
  seconds: Partial<Record<SeriesSecondsKey, number | null>>;
  start: Timestamp;
}

export interface StatsComparison {
  /** `true`: süren dönem önceki dönemin yalnız aynı uzunluktaki başıyla karşılaştırıldı (`period` kısalmıştır). */
  partial?: boolean;
  period: StatsPeriod;
  totals?: Totals;
  usage?: UsageSeconds;
}

export interface StatsSummary {
  comparison: StatsComparison | null;
  period: StatsPeriod;
  rankings: Rankings;
  series: StatsSeriesRow[];
  totals: Totals;
  usage: UsageSeconds;
}

export type DetailSection = 'music' | 'watch' | 'games' | 'books' | 'usage' | 'work';

/** `usage` bölümünde `totals` yoktur; diğerlerinde `usage` yoktur. */
export interface StatsDetail {
  comparison: StatsComparison | null;
  period: StatsPeriod;
  rankings: Rankings;
  section: DetailSection;
  series: StatsSeriesRow[];
  totals?: Totals;
  usage?: UsageSeconds;
}

export interface StatsSeries {
  period: StatsPeriod;
  series: StatsSeriesRow[];
}

export interface StatsTop {
  items: RankingRow[];
  kind: RankingKind;
  limit: number;
  period: StatsPeriod;
  total: { unit: 'count' | 'seconds'; value: number | null };
}

/** /v1/summary (4.1) */
export interface SummaryPeriod {
  end: Timestamp;
  month: number | null;
  start: Timestamp;
  timezone: string;
  year: number;
}
export interface SummarySeriesRow {
  counts: Partial<Record<SeriesCountKey, number>>;
  date: string;
  seconds: Partial<Record<SeriesSecondsKey, number | null>>;
}
export interface SummaryResult {
  comparison: { period: SummaryPeriod; totals: Totals; usage: UsageSeconds };
  period: SummaryPeriod;
  rankings: Pick<Rankings, 'albums' | 'apps' | 'artists' | 'books' | 'domains' | 'games' | 'movies' | 'projects' | 'shows' | 'tasks' | 'tracks'>;
  series: SummarySeriesRow[];
  totals: Totals;
  usage: UsageSeconds;
}

// ---- Keşif ---------------------------------------------------------------------------------

/**
 * `poster_path` TMDB dosya adı referansıdır (ham URL yoktur; afiş için yalnız "var mı" bilgisidir).
 * `image_event`: başlığın görünüme göre en yeni izleme olayının kimliği (`/v1/image/events/{id}`); yoksa `null` ve
 * `poster_path` doluysa afiş `/v1/image/discover/{kind}/{tmdb_id}` ile gelir (takip listesindeki izlenmemiş dizi, film).
 * `followed`: başlık açıkça takip listesinde mi (geçmişten gelen takvim satırı için `false` olabilir).
 */
export interface ShowRef { followed: boolean; image_event: string | null; name: string; poster_path: string | null; tmdb_id: number }
export interface NextEpisode { air_date: string | null; episode: number; season: number }
export interface ContinueItem {
  last_watched: { episode: number; season: number; watched_at: string };
  next: NextEpisode | null;
  show: ShowRef;
  state: 'ready' | 'upcoming' | 'unknown';
}
export interface ContinueResponse { enriched: boolean; items: ContinueItem[] }
export interface CalendarEpisode {
  air_date: string;
  episode: number;
  episode_name: string | null;
  kind: 'episode';
  season: number;
  show: ShowRef;
}
/** Takip edilen filmin TMDB çıkış tarihi (7.2). `movie.followed` hep true. */
export interface CalendarMovie { air_date: string; kind: 'movie'; movie: ShowRef }
export type CalendarItem = CalendarEpisode | CalendarMovie;
export interface CalendarResponse { from: string; items: CalendarItem[]; partial: boolean; to: string }

/** Takip listesi satırı (`GET /v1/discover/follows`). `name` bilinmiyorsa `null`. */
export interface FollowItem {
  added_at: string;
  image_event: string | null;
  kind: 'movie' | 'show';
  name: string | null;
  poster_path: string | null;
  tmdb_id: number;
}
export interface FollowList { enriched: boolean; items: FollowItem[] }
export interface FollowState { followed: boolean; kind: 'movie' | 'show'; tmdb_id: number }
/** `poster_path` dolu ise afiş `/v1/image/discover/{kind}/{tmdb_id}` ile gelir (önce bu sonuç listesi istenmiş olmalı). */
export interface TitleResult {
  followed: boolean;
  genres: string[];
  kind: 'movie' | 'show';
  overview: string;
  poster_path: string | null;
  title: string;
  tmdb_id: number;
  year: number | null;
}
export interface TitleList {
  results: TitleResult[];
  seed: { kind: 'movie' | 'show'; title: string | null; tmdb_id: number } | null;
}

// ---- Wrapped (/v1/wrapped/{year}, docs/WRAPPED.md) -----------------------------------------

export interface WrappedMusic {
  total: Total;
  distinct_artists: number;
  /** Bu yıl dinlenen ve önceki geçmişte hiç dinlenmemiş sanatçı sayısı (adlar yok). */
  new_artists: number;
  top_tracks: RankingRow[];
  top_artists: RankingRow[];
  top_albums: RankingRow[];
  busiest_month: { month: string; count: number } | null;
  busiest_day: { date: string; count: number } | null;
  longest_streak: { days: number; start: string; end: string } | null;
}
export interface WrappedWatch { total: WatchTotal; top_shows: RankingRow[]; top_movies: RankingRow[] }
/** `books` en çok 50 satır; `truncated` daha fazlası var demektir. Sıra tarih sırası değildir. */
export interface WrappedBooks { total: Total; truncated: boolean; books: RankingRow[] }
/** `achievements` görünüm başarımı kapatmışsa null. */
export interface WrappedGames { total: Total; achievements: Total | null; top_games: RankingRow[] }
/** ActivityWatch uygulama süreleri (domain yok); `top_apps` satırlarında `image_event` yoktur. */
export interface WrappedUsage { app_seconds: number; top_apps: RankingRow[] }

/**
 * Yıllık öne çıkanlar. Görünümün kapattığı bölüm `null`dır (kart hiç gösterilmez); veri yoksa bölüm sıfır
 * sayılı ve boş listelidir. `partial` yalnız içinde bulunulan yıl için true, `through` verinin geldiği an.
 */
export interface Wrapped {
  year: number;
  period: StatsPeriod;
  partial: boolean;
  through: Timestamp | null;
  music: WrappedMusic | null;
  watch: WrappedWatch | null;
  books: WrappedBooks | null;
  games: WrappedGames | null;
  usage: WrappedUsage | null;
}

// ---- Wrapped ek belgeleri (K19; ayrı uçlar, docs/WRAPPED.md) --------------------------------

/** Ortak başlık: `partial`/`through` ana belgedeki gibi; kapalı bölüm `null`dır. */
interface WrappedPartHead {
  year: number;
  period: StatsPeriod;
  partial: boolean;
  through: Timestamp | null;
}
/** Yılın 12 yerel ayı (`YYYY-MM`), her biri için ilk 5; verisiz ay boş listedir. */
export interface WrappedMonthly extends WrappedPartHead {
  music: { months: { month: string; top_artists: RankingRow[]; top_tracks: RankingRow[] }[] } | null;
  watch: { months: { month: string; top_shows: RankingRow[]; top_movies: RankingRow[] }[] } | null;
  /** Ay sınırını aşan süre için satırın `count` değeri 0 olabilir. */
  games: { months: { month: string; top_games: RankingRow[] }[] } | null;
  usage: { months: { month: string; top_apps: RankingRow[] }[] } | null;
}
export type DayPartName = 'night' | 'morning' | 'afternoon' | 'evening';
export interface DayPartCounts { total: number; parts: { part: DayPartName; count: number }[] }
export interface WrappedDayParts extends WrappedPartHead {
  day_parts: { part: DayPartName; start_hour: number; end_hour: number }[];
  music: DayPartCounts | null;
  watch: DayPartCounts | null;
  games: DayPartCounts | null;
  usage: { total: number; parts: { part: DayPartName; seconds: number }[] } | null;
}
/** Bölüm başına en yoğun 5 yerel gün; `usage` günleri saniyedir. */
export interface WrappedBusiestDays extends WrappedPartHead {
  music: { days: { date: string; count: number }[] } | null;
  watch: { days: { date: string; count: number }[] } | null;
  games: { days: { date: string; count: number }[] } | null;
  usage: { days: { date: string; seconds: number }[] } | null;
}
/** `coverage`: `events_with_genres / events` (0..1; olay yoksa null). `available`: en az 5 olay ve en az %10 kapsam, değilse `top_genres` boş. `share`: türün `events_with_genres` içindeki payı (0..1; paylar 1'e toplanmaz). */
export interface WrappedGenreSection {
  events: number;
  events_with_genres: number;
  coverage: number | null;
  available: boolean;
  top_genres: { name: string; count: number; share: number }[];
}
/** `available` false: kayıtlı olaylarda tür bilgisi yok (sağlayıcıdan sorgulanmaz, uydurulmaz). */
export interface WrappedGenres extends WrappedPartHead {
  available: boolean;
  music: WrappedGenreSection | null;
  watch: WrappedGenreSection | null;
}

/** `GET /v1/update` ve `POST /v1/update/check` (7.5): önbellekteki imzalı sürüm denetimi. `security`: yeni sürüm güvenlik düzeltmesi içeriyor. */
export type UpdateErrorCode = 'no_key' | 'fetch' | 'too_large' | 'signature' | 'manifest' | 'expired' | 'rollback';
export interface UpdateStatus {
  checked_at: number | null;
  current: string;
  enabled: boolean;
  error: UpdateErrorCode | null;
  hint: { command: string | null; apply_supported: boolean };
  latest: string | null;
  notes_url: string | null;
  package: 'aur' | 'deb' | 'rpm' | 'appimage' | 'tarball' | 'docker' | 'unknown';
  released: string | null;
  security: boolean;
  update_available: boolean;
}

// ---- İncelemeler (/v1/reviews, spec/openapi/kapi.json) -------------------------------------

export type ReviewKind = 'show' | 'movie' | 'game' | 'book';
export type ReviewVisibility = 'private' | 'public';
export type ReviewSort = 'updated' | 'rating';

export interface ReviewItem {
  body: string;
  created_at: Timestamp;
  item_key: string;
  kind: ReviewKind;
  rating: number | null;
  spoiler: boolean;
  title: string;
  updated_at: Timestamp;
  visibility: ReviewVisibility;
}

export interface ReviewList {
  items: ReviewItem[];
  next_cursor: string | null;
}

export interface ReviewPutBody {
  body?: string;
  rating?: number | null;
  spoiler?: boolean;
  title: string;
  visibility?: ReviewVisibility;
}

// ---- Medya ayrıntısı (/v1/media/events/{event_id}/detail) ----------------------------------

export type MediaDetailType = 'show' | 'movie' | 'episode' | 'game' | 'book';

export interface MediaDetailMetadata {
  provider: string | null;
  overview: string | null;
  show_overview: string | null;
  tagline: string | null;
  episode_name: string | null;
  season: number | null;
  episode: number | null;
  release_year: number | null;
  developer: string | null;
  genres: string[];
  duration_s: number | null;
  seasons_count: number | null;
  episodes_count: number | null;
  author: string | null;
  platform: string | null;
  attribution: string | null;
}

export interface MediaDetailHistoryItem {
  at: Timestamp;
  duration_s: number | null;
  label: string | null;
}

export interface MediaDetailHistory {
  count: number;
  total_seconds: number | null;
  first_at: Timestamp | null;
  last_at: Timestamp | null;
  recent: MediaDetailHistoryItem[];
}

export interface MediaReviewTarget {
  kind: ReviewKind;
  item_key: string;
  title: string;
}

export interface MediaEventDetail {
  event_id: string;
  media_type: MediaDetailType;
  title: string;
  subtitle: string | null;
  image_event: string | null;
  tmdb_id: number | null;
  metadata: MediaDetailMetadata;
  history: MediaDetailHistory;
  review_target: MediaReviewTarget | null;
  review: ReviewItem | null;
}

// ---- Birleşik medya kataloğu ve yerel arama (/v1/search, /v1/media/{id}*) -------------------

export type CatalogMediaKind =
  | 'show'
  | 'season'
  | 'episode'
  | 'movie'
  | 'game'
  | 'book'
  | 'artist'
  | 'album'
  | 'track';

export interface CatalogSearchItem {
  id: string;
  kind: string;
  title: string;
  subtitle: string | null;
  release_year: number | null;
}

export interface CatalogSearchResult {
  query: string;
  items: CatalogSearchItem[];
  reviews: (Partial<ReviewItem> & Record<string, unknown>)[];
}

export interface MediaItemIdentifier {
  scheme: string;
  value: string;
}

export interface MediaItemHistorySummary {
  count: number;
  total_seconds: number;
  first_at: Timestamp | null;
  last_at: Timestamp | null;
}

export interface MediaItemChildrenSummary {
  season_count?: number;
  episode_count?: number;
  track_count?: number;
  album_count?: number;
  [key: string]: unknown;
}

export interface MediaItemDetail {
  id: string;
  kind: CatalogMediaKind;
  title: string;
  subtitle: string | null;
  release_year: number | null;
  identifiers: MediaItemIdentifier[];
  metadata: Record<string, unknown>;
  children_summary: MediaItemChildrenSummary;
  history_summary: MediaItemHistorySummary;
  review: (Partial<ReviewItem> & Record<string, unknown>) | null;
  created_at: number;
  updated_at: number;
}

export interface MediaItemChild {
  id: string;
  kind: string;
  title: string;
  subtitle: string | null;
  release_year: number | null;
  position: number | null;
  play_count: number;
  total_seconds: number;
  last_at: Timestamp | null;
}

export interface MediaItemChildren {
  parent_id: string;
  season: number | null;
  items: MediaItemChild[];
}

export interface MediaItemHistoryEntry {
  id: string;
  type: string;
  source: string;
  title: string;
  subtitle: string | null;
  started_at: Timestamp;
  duration_s: number | null;
}

export interface MediaItemHistory {
  media_item_id: string;
  items: MediaItemHistoryEntry[];
  next_cursor: string | null;
}
