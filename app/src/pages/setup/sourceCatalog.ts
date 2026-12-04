// Sihirbazın kaynak listesi (ILK-ACILIS §6.1): ad, açıklama, alanlar ve geçmiş seçenekleri. Yeni kaynak mantığı yok;
// her alan mevcut `PUT /v1/sources/{ad}` / `POST …/test` alanlarıdır (spec/openapi/kapi.json `x-kapi-settings-by-source`).
// Metinler getter'dır (dil değişince doğru dili okur). Sır alanları yalnız yazılır, yanıtta `*_set` döner.
import type { SourceKey } from '../../lib/sources';
import { L } from '../../lib/i18n';

export type FieldKind = 'text' | 'secret' | 'url';

export interface FieldDef {
  /** Gövdedeki alan adı (`username`, `api_key` …). */
  name: string;
  kind: FieldKind;
  required: boolean;
  maxLength: number;
  /** İstemci tarafı kaba biçim denetimi (sunucu asıl denetimi yapar). */
  pattern?: RegExp;
  label: string;
  hint?: string;
  placeholder?: string;
  /** Çoğu kişinin dokunmayacağı isteğe bağlı alan: kartta "Gelişmiş" başlığı altında durur. */
  advanced?: boolean;
}

/** "Nereden alırım?": resmî sayfa (kabuk yalnız tam bu adresleri dış tarayıcıda açar, shell/tauri/src/url_policy.rs) ve kısa adımlar. */
export interface SourceHelp {
  url: string;
  linkLabel: string;
  steps: string[];
  /** Adımda aynen yazılması gereken değer (kopyalanabilir). */
  copy?: { label: string; value: string };
}

export type HistoryMode = 'none' | 'days' | 'all';
export interface HistoryOption { id: string; mode: HistoryMode; days?: number; label: string }

export interface SourceDef {
  /** `GET /v1/sources` adı; TMDB için `tmdb` (medya ayarı, kaynak değil). */
  key: string;
  kind: 'source' | 'tmdb';
  group: SourceKey;
  title: string;
  blurb: string;
  fields: FieldDef[];
  /** `POST …/test` gövdesine girebilen alanlar (başkası sunucuda `400`). Boş: test gövdesiz. */
  testFields: string[];
  /** Kaynak geçmişi seçenekleri (S11 b); `null`: kaynak geçmiş çekmez. İlki varsayılan (`none`). */
  history: HistoryOption[] | null;
  /** Müzik kaynakları: aynı anda yalnız biri açık olabilir. */
  music?: boolean;
  /** Trakt: Client ID'den sonra cihaz kodu akışı. */
  device?: boolean;
  /** AW/SP: ortam ipucu (`GET /v1/setup/environment`) ve "denetle" düğmesi. */
  check?: 'activitywatch' | 'superproductivity';
  /** Ilk bakışta gösterilen yaygın kaynak (sırası `COMMON_ORDER`); diğerleri "Daha fazla kaynak" altında. */
  common?: boolean;
  /** Kendi sunucunu (kendin barındırdığın servis) gerektirir. */
  needsServer?: boolean;
  help?: SourceHelp;
  /** Kayıtlı ayar yoksa gövdede hiçbir alan zorunlu değil (AW). */
}

const none = (): HistoryOption => ({ id: 'none', mode: 'none', get label() { return L('Yalnız bundan sonrası', 'From now on only'); } });
const awNone = (): HistoryOption => ({ id: 'none', mode: 'none', get label() { return L('Bundan sonrası', 'From now on'); } });
const awAll = (): HistoryOption => ({ id: 'all', mode: 'all', get label() { return L('Hepsi (ActivityWatch’ta ne kadar geçmiş varsa)', 'All (as much history as ActivityWatch has)'); } });
const year = (): HistoryOption => ({ id: 'year', mode: 'days', days: 365, get label() { return L('Son 1 yıl', 'Last year'); } });
const all = (): HistoryOption => ({ id: 'all', mode: 'all', get label() { return L('Tüm geçmiş (uzun sürebilir)', 'Entire history (may take long)'); } });

const text = (name: string, o: Partial<FieldDef> & { label: string }): FieldDef => ({ name, kind: 'text', required: true, maxLength: 256, ...o });
const secret = (name: string, o: Partial<FieldDef> & { label: string }): FieldDef => ({ name, kind: 'secret', required: true, maxLength: 512, ...o });

/** Sihirbazda listelenen kaynaklar (sıra: müzik, izleme, oyun, kitap, kullanım, çalışma, medya). Metinler getter. */
export function sourceCatalog(): SourceDef[] {
  return [
    {
      key: 'lastfm', kind: 'source', group: 'music', music: true, common: true, title: 'Last.fm',
      blurb: L(
        'Dinleme geçmişin ve çalan şarkı. Hesabına yazma yetkisi istemez. Last.fm API’si Aralık 2026’dan beri Pro üyelik ister; ücretsiz yol ListenBrainz.',
        'Your listening history and current track. No write access to your account. Since December 2026 the Last.fm API needs a Pro membership; the free option is ListenBrainz.',
      ),
      help: {
        url: 'https://www.last.fm/api/account/create', linkLabel: L('Last.fm API sayfasını aç', 'Open the Last.fm API page'),
        steps: [
          L('Last.fm’e giriş yap ve sayfayı aç.', 'Sign in to Last.fm and open the page.'),
          L('Uygulama adına “kapi” yaz; diğer kutular boş kalabilir.', 'Type “kapi” as the application name; the other boxes can stay empty.'),
          L('Oluşunca gösterilen 32 karakterlik “API key” değerini aşağıya yapıştır.', 'Paste the 32-character “API key” shown afterwards below.'),
        ],
      },
      fields: [
        text('username', { label: L('Kullanıcı adı', 'Username'), maxLength: 15, pattern: /^[A-Za-z0-9_-]{2,15}$/ }),
        secret('api_key', { label: L('Erişim anahtarı (API key)', 'Access key (API key)'), maxLength: 32, pattern: /^[A-Fa-f0-9]{32}$/, hint: L('32 karakterlik anahtar. Parola gibi gizli tut.', 'A 32-character key. Keep it private like a password.') }),
      ],
      testFields: ['username', 'api_key'], history: [none(), year(), all()],
    },
    {
      key: 'listenbrainz', kind: 'source', group: 'music', music: true, common: true, title: 'ListenBrainz',
      blurb: L('Herkese açık dinlemelerin; ücretsiz, anahtar gerekmez. Yalnız kullanıcı adın yeter.', 'Your public listens; free, no key needed. Just your username.'),
      fields: [
        text('username', { label: L('Kullanıcı adı', 'Username'), maxLength: 64 }),
        text('user_agent', {
          label: L('User-Agent (isteğe bağlı)', 'User-Agent (optional)'), maxLength: 256, required: false, advanced: true, placeholder: 'kapi/1.0 (ad@ornek.org)',
          hint: L('Boş bırakırsan kapi kendi varsayılan iletişim bilgisini gönderir. Kendin yazmak istersen `kapi/1.0 (e-posta ya da https adresi)` biçimini kullan.', 'Leave it empty and kapi sends its own default contact. To set your own, use `kapi/1.0 (email or https address)`.'),
        }),
      ],
      testFields: ['username', 'user_agent'], history: [none(), year(), all()],
    },
    {
      key: 'maloja', kind: 'source', group: 'music', music: true, needsServer: true, title: 'Maloja',
      blurb: L('Kendi Maloja sunucundaki dinlemeler. Kendi sunucun gerekir.', 'Listens from your own Maloja server. You need your own server.'),
      fields: [
        text('base_url', { label: L('Sunucu adresi', 'Server address'), kind: 'url', placeholder: 'https://maloja.ornek.org' }),
        secret('api_key', { label: L('Erişim anahtarı (varsa)', 'Access key (if any)'), required: false }),
      ],
      testFields: ['base_url', 'api_key'], history: [none(), year(), all()],
    },
    {
      key: 'koito', kind: 'source', group: 'music', music: true, needsServer: true, title: 'Koito',
      blurb: L('Kendi Koito sunucundaki dinlemeler. Kendi sunucun gerekir.', 'Listens from your own Koito server. You need your own server.'),
      fields: [
        text('base_url', { label: L('Sunucu adresi', 'Server address'), kind: 'url', placeholder: 'https://koito.ornek.org' }),
        secret('api_key', { label: L('Erişim anahtarı (varsa)', 'Access key (if any)'), required: false }),
      ],
      testFields: ['base_url', 'api_key'], history: [none(), year(), all()],
    },
    {
      key: 'trakt', kind: 'source', group: 'watch', device: true, common: true, title: 'Trakt',
      help: {
        url: 'https://trakt.tv/oauth/applications/new', linkLabel: L('Trakt uygulama sayfasını aç', 'Open the Trakt app page'),
        steps: [
          L('Trakt’a giriş yap ve sayfayı aç; Name kutusuna “kapi” yaz.', 'Sign in to Trakt and open the page; type “kapi” in the Name box.'),
          L('Redirect URI kutusuna aşağıdaki değeri aynen yaz (diğer kutular boş kalabilir) ve kaydet.', 'Put the value below in the Redirect URI box exactly (other boxes can stay empty) and save.'),
          L('Çıkan Client ID değerini aşağıya yapıştır (Client Secret gerekmez).', 'Paste the Client ID shown afterwards below (no Client Secret needed).'),
        ],
        copy: { label: 'Redirect URI', value: 'urn:ietf:wg:oauth:2.0:oob' },
      },
      blurb: L('Film ve dizi izleme geçmişin, puanların, izleme listen.', 'Your movie and TV history, ratings and watchlist.'),
      fields: [secret('client_id', { label: 'Client ID', hint: L('Trakt’ta oluşturduğun uygulamanın Client ID değeri (Client Secret gerekmez).', 'The Client ID of the app you created on Trakt (no Client Secret needed).') })],
      testFields: ['client_id'], history: [none(), year(), all()],
    },
    {
      key: 'steam', kind: 'source', group: 'games', common: true, title: 'Steam',
      help: {
        url: 'https://steamcommunity.com/dev/apikey', linkLabel: L('Steam anahtar sayfasını aç', 'Open the Steam key page'),
        steps: [
          L('Steam’e giriş yap ve sayfayı aç.', 'Sign in to Steam and open the page.'),
          L('Alan adı kutusuna “localhost” yaz, onay kutusunu işaretleyip kaydet.', 'Type “localhost” in the domain box, tick the checkbox and register.'),
          L('Çıkan 32 karakterlik anahtarı aşağıya yapıştır. Profilin herkese açık olmalı.', 'Paste the 32-character key shown below. Your profile must be public.'),
        ],
      },
      blurb: L('Oyun süren ve başarımların (profilin herkese açık olmalı).', 'Your play time and achievements (your profile must be public).'),
      fields: [
        secret('api_key', { label: L('Erişim anahtarı (Steam Web API)', 'Access key (Steam Web API)'), maxLength: 32, pattern: /^[A-Fa-f0-9]{32}$/, hint: L('Parola gibi gizli tut.', 'Keep it private like a password.') }),
        text('steamid64', { label: 'SteamID64', maxLength: 17, pattern: /^\d{17}$/, hint: L('17 haneli sayı. Steam’de hesap ayrıntıları sayfasında “Steam kimliği” olarak yazar.', 'A 17-digit number, shown as your Steam ID on the Steam account details page.') }),
      ],
      testFields: ['api_key', 'steamid64'], history: null,
    },
    {
      key: 'hardcover', kind: 'source', group: 'books', title: 'Hardcover',
      help: {
        url: 'https://hardcover.app/account/api', linkLabel: L('Hardcover API sayfasını aç', 'Open the Hardcover API page'),
        steps: [
          L('Hardcover’a giriş yap ve sayfayı aç.', 'Sign in to Hardcover and open the page.'),
          L('Sayfadaki API belirtecini (token) kopyala.', 'Copy the API token shown on the page.'),
          L('Aşağıya yapıştır.', 'Paste it below.'),
        ],
      },
      blurb: L('Okuduğun ve bitirdiğin kitaplar.', 'Books you read and finished.'),
      fields: [secret('token', { label: L('Erişim anahtarı (API belirteci)', 'Access key (API token)'), maxLength: 4096, hint: L('Parola gibi gizli tut.', 'Keep it private like a password.') })],
      testFields: ['token'], history: null,
    },
    {
      key: 'activitywatch', kind: 'source', group: 'usage', check: 'activitywatch', common: true, title: 'ActivityWatch',
      blurb: L('Uygulama ve site kullanımın. ActivityWatch bu bilgisayarda çalışıyor olmalı.', 'Your app and website usage. ActivityWatch has to be running on this computer.'),
      fields: [], testFields: [], history: [awNone(), awAll()],
    },
    {
      key: 'superproductivity', kind: 'source', group: 'work', check: 'superproductivity', title: 'Super Productivity',
      blurb: L('Görevlerde ve projelerde çalışma süren.', 'Time spent on tasks and projects.'),
      fields: [secret('token', {
        label: L('Yerel REST belirteci', 'Local REST token'), maxLength: 4096,
        hint: L('Super Productivity’de “Enable local REST API”yi aç ve belirteci kopyala.', 'In Super Productivity, turn on “Enable local REST API” and copy the token.'),
      })],
      testFields: ['token'], history: null,
    },
    {
      key: 'tmdb', kind: 'tmdb', group: 'watch', title: 'TMDB',
      help: {
        url: 'https://www.themoviedb.org/settings/api', linkLabel: L('TMDB API sayfasını aç', 'Open the TMDB API page'),
        steps: [
          L('TMDB hesabına giriş yap (yoksa ücretsiz aç) ve sayfayı aç.', 'Sign in to TMDB (free to create) and open the page.'),
          L('“API Okuma Erişim Belirteci” (API Read Access Token) yazan uzun metni kopyala.', 'Copy the long text labelled “API Read Access Token”.'),
          L('Aşağıya yapıştır.', 'Paste it below.'),
        ],
      },
      blurb: L('Keşif sayfası, afişler ve dizi takvimi için. Anahtar yoksa Keşif boş kalır.', 'For the Discover page, posters and the show calendar. Without a key Discover stays empty.'),
      fields: [secret('tmdb_token', { label: L('Erişim anahtarı (API okuma belirteci)', 'Access key (API read token)'), maxLength: 4096, hint: L('Parola gibi gizli tut.', 'Keep it private like a password.') })],
      testFields: [], history: null,
    },
  ];
}

/** İlk bakışta gösterilen kaynaklar, bu sırayla. */
export const COMMON_ORDER: readonly string[] = ['activitywatch', 'lastfm', 'listenbrainz', 'trakt', 'steam'];

/** Ekranda gruplar için başlık sırası. */
export const GROUP_ORDER: readonly SourceKey[] = ['music', 'watch', 'games', 'books', 'usage', 'work'];

export type Values = Record<string, string>;

/** Zorunlu alanlar dolu ve (varsa) biçimleri uyuyor mu? Boş isteğe bağlı alan geçerlidir. */
export function fieldErrors(def: SourceDef, values: Values): string[] {
  const bad: string[] = [];
  for (const f of def.fields) {
    const v = (values[f.name] ?? '').trim();
    if (!v) {
      if (f.required) bad.push(f.name);
    } else if (f.pattern && !f.pattern.test(v)) {
      bad.push(f.name);
    } else if (f.kind === 'url' && !/^https?:\/\/\S+$/i.test(v)) {
      bad.push(f.name);
    }
  }
  return bad;
}

/** `POST …/test` gövdesi: yalnız dolu aday alanlar (boş gövde = kayıtlı ayarlar). */
export function testBody(def: SourceDef, values: Values): Record<string, unknown> | undefined {
  const body: Record<string, unknown> = {};
  for (const name of def.testFields) {
    const v = (values[name] ?? '').trim();
    if (v) body[name] = v;
  }
  return Object.keys(body).length ? body : undefined;
}

/** `PUT /v1/sources/{ad}` gövdesi: açar + dolu alanlar + geçmiş seçimi (+ başka müzik kaynağını kapatma bayrağı). */
export function saveBody(def: SourceDef, values: Values, history: HistoryOption | undefined, replaceMusic: boolean): Record<string, unknown> {
  const body: Record<string, unknown> = { enabled: true };
  for (const f of def.fields) {
    const v = (values[f.name] ?? '').trim();
    if (v) body[f.name] = v;
  }
  if (def.history && history) {
    body.backfill_on_first_enable = history.mode;
    if (history.mode === 'days') body.backfill_days = history.days;
  }
  if (def.music && replaceMusic) body.replace_music_source = true;
  return body;
}
