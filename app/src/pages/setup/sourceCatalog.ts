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
  /** Kayıtlı ayar yoksa gövdede hiçbir alan zorunlu değil (AW). */
}

const none = (): HistoryOption => ({ id: 'none', mode: 'none', get label() { return L('Yalnız bundan sonrası', 'From now on only'); } });
const year = (): HistoryOption => ({ id: 'year', mode: 'days', days: 365, get label() { return L('Son 1 yıl', 'Last year'); } });
const all = (): HistoryOption => ({ id: 'all', mode: 'all', get label() { return L('Tüm geçmiş (uzun sürebilir)', 'Entire history (may take long)'); } });
const month = (): HistoryOption => ({ id: 'month', mode: 'days', days: 30, get label() { return L('Son 30 gün', 'Last 30 days'); } });

const text = (name: string, o: Partial<FieldDef> & { label: string }): FieldDef => ({ name, kind: 'text', required: true, maxLength: 256, ...o });
const secret = (name: string, o: Partial<FieldDef> & { label: string }): FieldDef => ({ name, kind: 'secret', required: true, maxLength: 512, ...o });

/** Sihirbazda listelenen kaynaklar (sıra: müzik, izleme, oyun, kitap, kullanım, çalışma, medya). Metinler getter. */
export function sourceCatalog(): SourceDef[] {
  return [
    {
      key: 'lastfm', kind: 'source', group: 'music', music: true, title: 'Last.fm',
      blurb: L('Dinleme geçmişin ve çalan şarkı. Hesabına yazma yetkisi istemez.', 'Your listening history and current track. No write access to your account.'),
      fields: [
        text('username', { label: L('Kullanıcı adı', 'Username'), maxLength: 15, pattern: /^[A-Za-z0-9_-]{2,15}$/ }),
        secret('api_key', { label: L('API anahtarı', 'API key'), maxLength: 32, pattern: /^[A-Fa-f0-9]{32}$/, hint: L('Last.fm API hesabından aldığın 32 karakterlik anahtar.', 'The 32-character key from your Last.fm API account.') }),
      ],
      testFields: ['username', 'api_key'], history: [none(), year(), all()],
    },
    {
      key: 'listenbrainz', kind: 'source', group: 'music', music: true, title: 'ListenBrainz',
      blurb: L('Herkese açık dinlemelerin; anahtar gerekmez.', 'Your public listens; no key needed.'),
      fields: [
        text('username', { label: L('Kullanıcı adı', 'Username'), maxLength: 64 }),
        text('user_agent', {
          label: 'User-Agent', maxLength: 256, placeholder: 'kapi/1.0 (ad@ornek.org)',
          hint: L('ListenBrainz, iletişim kurulabilecek bir adres ister: `kapi/1.0 (e-posta ya da https adresi)` biçiminde yaz.', 'ListenBrainz wants a contact address: write it as `kapi/1.0 (email or https address)`.'),
        }),
      ],
      testFields: ['username', 'user_agent'], history: [none(), year(), all()],
    },
    {
      key: 'maloja', kind: 'source', group: 'music', music: true, title: 'Maloja',
      blurb: L('Kendi Maloja sunucundaki dinlemeler.', 'Listens from your own Maloja server.'),
      fields: [
        text('base_url', { label: L('Sunucu adresi', 'Server address'), kind: 'url', placeholder: 'https://maloja.ornek.org' }),
        secret('api_key', { label: L('API anahtarı (varsa)', 'API key (if any)'), required: false }),
      ],
      testFields: ['base_url', 'api_key'], history: [none(), year(), all()],
    },
    {
      key: 'koito', kind: 'source', group: 'music', music: true, title: 'Koito',
      blurb: L('Kendi Koito sunucundaki dinlemeler.', 'Listens from your own Koito server.'),
      fields: [
        text('base_url', { label: L('Sunucu adresi', 'Server address'), kind: 'url', placeholder: 'https://koito.ornek.org' }),
        secret('api_key', { label: L('API anahtarı (varsa)', 'API key (if any)'), required: false }),
      ],
      testFields: ['base_url', 'api_key'], history: [none(), year(), all()],
    },
    {
      key: 'trakt', kind: 'source', group: 'watch', device: true, title: 'Trakt',
      blurb: L('Film ve dizi izleme geçmişin, puanların, izleme listen.', 'Your movie and TV history, ratings and watchlist.'),
      fields: [secret('client_id', { label: 'Client ID', hint: L('Trakt’ta oluşturduğun uygulamanın Client ID değeri (Client Secret gerekmez).', 'The Client ID of the app you created on Trakt (no Client Secret needed).') })],
      testFields: ['client_id'], history: [none(), year(), all()],
    },
    {
      key: 'steam', kind: 'source', group: 'games', title: 'Steam',
      blurb: L('Oyun süren ve başarımların (profilin herkese açık olmalı).', 'Your play time and achievements (your profile must be public).'),
      fields: [
        secret('api_key', { label: L('Steam Web API anahtarı', 'Steam Web API key'), maxLength: 32, pattern: /^[A-Fa-f0-9]{32}$/ }),
        text('steamid64', { label: 'SteamID64', maxLength: 17, pattern: /^\d{17}$/, hint: L('17 haneli sayı.', 'A 17-digit number.') }),
      ],
      testFields: ['api_key', 'steamid64'], history: null,
    },
    {
      key: 'hardcover', kind: 'source', group: 'books', title: 'Hardcover',
      blurb: L('Okuduğun ve bitirdiğin kitaplar.', 'Books you read and finished.'),
      fields: [secret('token', { label: L('API belirteci', 'API token'), maxLength: 4096 })],
      testFields: ['token'], history: null,
    },
    {
      key: 'activitywatch', kind: 'source', group: 'usage', check: 'activitywatch', title: 'ActivityWatch',
      blurb: L('Uygulama ve site kullanımın. ActivityWatch bu bilgisayarda çalışıyor olmalı.', 'Your app and website usage. ActivityWatch has to be running on this computer.'),
      fields: [], testFields: [], history: [none(), month()],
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
      blurb: L('Keşif sayfası, afişler ve dizi takvimi için. Anahtar yoksa Keşif boş kalır.', 'For the Discover page, posters and the show calendar. Without a key Discover stays empty.'),
      fields: [secret('tmdb_token', { label: L('TMDB API okuma belirteci', 'TMDB API read token'), maxLength: 4096 })],
      testFields: [], history: null,
    },
  ];
}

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
