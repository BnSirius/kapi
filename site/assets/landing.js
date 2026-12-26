(() => {
  'use strict';

  const LANG_KEY = 'kapi-site-lang';
  const SVG_NS = 'http://www.w3.org/2000/svg';

  const TRANSLATIONS = {
    tr: {
      docTitle: 'kapi — Kendi makinenizde, tek şifreli kişisel arşiv',
      docDescription:
        'Last.fm, Trakt, Steam, Hardcover, ActivityWatch ve Super Productivity geçmişini tek SQLCipher kasasında toplayan, görünüm kapsamlı API ile sunan yerel-öncelikli kişisel arşiv.',
      skip_link: 'İçeriğe geç',
      nav_aria: 'Ana gezinme',
      lang_aria: 'Dil seçimi',
      menu_aria: 'Menüyü aç/kapat',
      nav_what: 'Neler yapar',
      nav_screens: 'Ekranlar',
      nav_privacy: 'Gizlilik',
      nav_guide: 'Rehber',
      nav_github: 'GitHub',
      hero_title: 'Kendi makinenizde, tek şifreli kişisel arşiv.',
      hero_sub:
        'Ne dinlediğini, izlediğini, okuduğunu ve bilgisayarda geçirdiğin zamanı tek şifreli kasada topla; kimin ne göreceğini sen belirle.',
      hero_cta_guide: 'Kurulum rehberi',
      hero_cta_github: 'GitHub',
      period_aria: 'Örnek dönem seçimi',
      period_day: 'Gün',
      period_week: 'Hafta',
      period_month: 'Ay · Kasım 2026',
      period_year: 'Yıl · Wrapped',
      chart_music_label: 'Müzik Dinleme Eğrisi · ListenBrainz',
      chart_music_aria: 'Örnek yapay müzik dinleme eğrisi',
      chart_music_unit: 'Dinleme süresi',
      now_playing_prefix: 'Şu an çalıyor:',
      synthetic_note: 'Örnek yapay veri · Tamamen yerel',
      chart_heat_label: 'Ekran Isı Haritası · ActivityWatch',
      chart_heat_aria: 'Örnek yapay ekran süresi ısı haritası',
      heat_scale_note: 'Dönem içi ölçek',
      heat_less: 'Az',
      heat_more: 'Çok',
      mini_watch_label: 'İzleme',
      mini_games_label: 'Oyun',
      mini_books_label: 'Kitap',
      section_what_title: 'Topla · Sakla · Göster',
      section_what_sub:
        'Tüm kaynaklar siz açana kadar kapalıdır. Her kapi erişim token’ı bir görünüme bağlıdır; kişisel siteniz, masaüstü aracınız veya bir arkadaşınız yalnızca seçtiğiniz alanları görür.',
      pillar_collect_title: 'Topla',
      pillar_collect_body:
        'ActivityWatch, Super Productivity, Last.fm, ListenBrainz, Maloja, Koito, Trakt, Steam, Hardcover ve ListenBrainz uyumlu scrobble kabul ucu; isteğe bağlı TMDB, MusicBrainz ve Cover Art Archive zenginleştirmesi.',
      pillar_keep_title: 'Sakla',
      pillar_keep_body:
        'Diskteki tüm veritabanı SQLCipher ile şifrelenir. Parolanız ve kurtarma anahtarınızla korunur; okunabilir dışa aktarımda bile API sırları asla yer almaz.',
      pillar_show_title: 'Göster',
      pillar_show_body:
        'İkiliye gömülü /app özet uygulaması ve /panel yönetim arayüzü, görünüm kapsamlı /v1/* API uçları, isteğe bağlı /public/* JSON ve Linux sistem tepsisi ile Tauri penceresi.',
      view_demo_title: 'Görünüm Kilidi · Canlı Önizleme',
      view_demo_sub:
        'Aynı GET /v1/now uç noktası, kullanılan kapi erişim token’ının bağlı olduğu görünüme göre alanları otomatik maskeler. (Örnek yapay veri)',
      view_tabs_aria: 'Görünüm kapsamı seçimi',
      view_full: 'Tam Kasa (4/4)',
      view_site: 'Kişisel Site (1/4)',
      view_friend: 'Arkadaş (3/4)',
      view_announce_full: 'Tam Kasa görünümü: 4 alandan 4’ü açık.',
      view_announce_site: 'Kişisel Site görünümü: 4 alandan 1’i açık.',
      view_announce_friend: 'Arkadaş görünümü: 4 alandan 3’ü açık.',
      src_listening: 'Dinleme · Last.fm veya ListenBrainz',
      src_watching: 'İzleme · Trakt',
      src_app: 'Uygulama · ActivityWatch',
      src_game: 'Oyun · Steam',
      json_aria: 'Filtrelenmiş /v1/now yanıtı',
      state_visible: 'Açık',
      state_hidden: 'Gizli',
      section_screens_title: 'Arayüzden Görüntüler',
      section_screens_sub:
        'Özet uygulaması (/app) ve yönetim paneli (/panel) ikilinin içinde gelir; harici CDN olmadan yerel olarak çalışır. Tüm ekran görüntülerindeki veriler yapaydır.',
      screen_tabs_aria: 'Ekran görüntüsü seçimi',
      scr_overview: 'Genel Bakış',
      scr_music: 'Müzik',
      scr_year: 'Yıl Özeti',
      scr_wrapped: 'Wrapped',
      scr_panel: 'Yönetim Paneli',
      scr_overview_cap:
        'Genel Bakış (/app) — Şu an çalan parça, dönemsel özet ve kaynak kartları. Gösterilen veriler yapaydır.',
      open_full_size: 'Tam boyutta aç',
      section_privacy_title: 'Gizlilik ve Mimari',
      section_privacy_sub:
        'Verileriniz kendi makinenizde kalır. Kasa şifrelemesi, cihazlar arası eşitleme ve erken sürüm sınırları açıkça belgelenmiştir.',
      priv_vault_title: 'SQLCipher + Argon2id',
      priv_vault_body:
        'Tek SQLite dosyası disk üzerinde SQLCipher ile şifrelenir. Kasa anahtarı parolanızdan Argon2id ile türetilen anahtar ve oluşturulduğunda bir kez gösterilen kurtarma anahtarıyla sarılır; Secret Service cihaz anahtarı isteğe bağlıdır.',
      priv_sync_title: 'XChaCha20-Poly1305 + Ed25519',
      priv_sync_body:
        'Paylaşılan klasör (Syncthing, Nextcloud, USB) veya kişisel sunucu güvenilmez taşıyıcı sayılır. Veritabanı dosyası doğrudan eşitlenmez; paketler XChaCha20-Poly1305 ile şifrelenir ve cihaz başına Ed25519 ile imzalanır.',
      priv_zero_title: 'Sıfır Telemetri · Sıfır CDN',
      priv_zero_body:
        'Analitik veya izleme yoktur. Sıkı self-only CSP altında harici yazı tipi veya betik yüklenmez. İsteğe bağlı sürüm denetimi yalnızca imzalı latest.json dosyasını indirir ve panelden tamamen kapatılabilir.',
      priv_early_title: 'AGPL-3.0-or-later · Sürüm Adayı 0.9.0-rc.1',
      priv_early_body:
        'Şu an yalnızca Linux için ve kaynak koddan veya Docker ile derlenir; hazır ikili paket henüz yoktur. Kod, testler ve belgeler yapay zekâ kodlama ajanlarıyla üretilmiştir; bağımsız insan güvenlik denetimi yapılmamıştır.',
      section_install_title: 'Kuruluma Başla',
      section_install_sub:
        'Makinenizde, sunucunuzda veya ikisini eşitleyerek çalıştırın. Tüm kurulumlarda bağımlılıklar bir kez yerelleştirilir (cargo vendor).',
      inst_desktop_title: 'Masaüstü (Linux)',
      inst_desktop_body:
        'Kasa makinenizde yaşar; ActivityWatch ve Super Productivity gibi yerel kaynaklar doğrudan toplanır. systemd kullanıcı birimi, sistem tepsisi ve isteğe bağlı Tauri penceresi.',
      inst_docker_title: 'Sunucu (Docker + Caddy)',
      inst_docker_body:
        'Bulut kaynakları ve web paneli için --role server ile TLS ters vekili arkasında çalıştırın. Docker Compose + Caddy otomatik HTTPS sağlar.',
      inst_sync_title: 'Cihaz Eşitleme',
      inst_sync_body:
        'Masaüstündeki yerel verileri sunucuya veya paylaşılan bir klasöre (Syncthing, Nextcloud) imzalı ve şifreli paketler olarak aktarın.',
      inst_cta: 'Adımları gör →',
      footer_nav_aria: 'Alt bilgi bağlantıları',
      footer_home: 'Ana sayfa',
      footer_guide: 'Rehber',
      footer_security: 'Güvenlik',
      footer_license: 'Lisans'
    },
    en: {
      docTitle: 'kapi — Single encrypted personal archive on your own machine',
      docDescription:
        'Local-first personal archive collecting Last.fm, Trakt, Steam, Hardcover, ActivityWatch, and Super Productivity history in one SQLCipher vault with a view-scoped API.',
      skip_link: 'Skip to content',
      nav_aria: 'Primary navigation',
      lang_aria: 'Language selection',
      menu_aria: 'Toggle navigation menu',
      nav_what: 'What it does',
      nav_screens: 'Screens',
      nav_privacy: 'Privacy',
      nav_guide: 'Guide',
      nav_github: 'GitHub',
      hero_title: 'A single encrypted personal archive, on your own machine.',
      hero_sub:
        'Keep what you listen to, watch, read, and work on in one encrypted vault—and choose exactly what each token or site can see.',
      hero_cta_guide: 'Setup guide',
      hero_cta_github: 'GitHub',
      period_aria: 'Sample period selection',
      period_day: 'Day',
      period_week: 'Week',
      period_month: 'Month · Nov 2026',
      period_year: 'Year · Wrapped',
      chart_music_label: 'Listening Curve · ListenBrainz',
      chart_music_aria: 'Sample synthetic music listening curve',
      chart_music_unit: 'Listening time',
      now_playing_prefix: 'Now playing:',
      synthetic_note: 'Synthetic sample data · Fully local',
      chart_heat_label: 'Screen Heatmap · ActivityWatch',
      chart_heat_aria: 'Sample synthetic screen time heatmap',
      heat_scale_note: 'Scaled per period',
      heat_less: 'Less',
      heat_more: 'More',
      mini_watch_label: 'Watch',
      mini_games_label: 'Games',
      mini_books_label: 'Books',
      section_what_title: 'Collect · Keep · Show',
      section_what_sub:
        'All sources stay off until you enable them. Every kapi access token is bound to a view; your personal site, desktop widget, or a friend only sees the fields you allow.',
      pillar_collect_title: 'Collect',
      pillar_collect_body:
        'ActivityWatch, Super Productivity, Last.fm, ListenBrainz, Maloja, Koito, Trakt, Steam, Hardcover, and a ListenBrainz-compatible scrobble intake; optional TMDB, MusicBrainz, and Cover Art Archive enrichment.',
      pillar_keep_title: 'Keep',
      pillar_keep_body:
        'The entire database on disk is encrypted with SQLCipher, wrapped by your password and recovery key; even readable exports never include API secrets.',
      pillar_show_title: 'Show',
      pillar_show_body:
        'Embedded /app overview and /panel admin UI inside the binary, view-scoped /v1/* API endpoints, optional /public/* JSON, plus a Linux system tray and Tauri window.',
      view_demo_title: 'View Lock · Live Preview',
      view_demo_sub:
        'The same GET /v1/now endpoint automatically masks fields based on the view bound to the kapi access token. (Synthetic sample data)',
      view_tabs_aria: 'View scope selection',
      view_full: 'Full Vault (4/4)',
      view_site: 'Personal Site (1/4)',
      view_friend: 'Friend (3/4)',
      view_announce_full: 'Full Vault view: 4 of 4 fields visible.',
      view_announce_site: 'Personal Site view: 1 of 4 fields visible.',
      view_announce_friend: 'Friend view: 3 of 4 fields visible.',
      src_listening: 'Listening · Last.fm or ListenBrainz',
      src_watching: 'Watching · Trakt',
      src_app: 'App · ActivityWatch',
      src_game: 'Game · Steam',
      json_aria: 'Filtered /v1/now response',
      state_visible: 'Visible',
      state_hidden: 'Hidden',
      section_screens_title: 'Interface Previews',
      section_screens_sub:
        'The overview app (/app) and admin panel (/panel) ship inside the binary and run locally with no external CDN. All data shown in screenshots is synthetic.',
      screen_tabs_aria: 'Screenshot selection',
      scr_overview: 'Overview',
      scr_music: 'Music',
      scr_year: 'Year in Review',
      scr_wrapped: 'Wrapped',
      scr_panel: 'Admin Panel',
      scr_overview_cap:
        'Overview (/app) — Now playing track, period summary, and source cards. All displayed data is synthetic.',
      open_full_size: 'Open full size',
      section_privacy_title: 'Privacy & Architecture',
      section_privacy_sub:
        'Your data stays on your own machine. Vault encryption, cross-device sync, and early-release boundaries are documented openly.',
      priv_vault_title: 'SQLCipher + Argon2id',
      priv_vault_body:
        'A single SQLite file is encrypted on disk with SQLCipher. The vault key is wrapped with an Argon2id-derived key and a recovery key shown once at creation; Secret Service device unlock is optional.',
      priv_sync_title: 'XChaCha20-Poly1305 + Ed25519',
      priv_sync_body:
        'A shared folder (Syncthing, Nextcloud, USB) or personal server is treated as untrusted transport. The database file is never synced directly; packets are encrypted with XChaCha20-Poly1305 and signed per device with Ed25519.',
      priv_zero_title: 'Zero Telemetry · Zero CDN',
      priv_zero_body:
        'No analytics or tracking. Under a strict self-only CSP, no external fonts or scripts are loaded. The optional release check only fetches signed latest.json and can be turned off in the panel.',
      priv_early_title: 'AGPL-3.0-or-later · Release Candidate 0.9.0-rc.1',
      priv_early_body:
        'Currently Linux-only and built from source or via Docker; no prebuilt binaries yet. Code, tests, and docs were produced with AI coding agents; no independent human security audit has been performed.',
      section_install_title: 'Start Installing',
      section_install_sub:
        'Run on your desktop, your server, or sync between both. In all setups, dependencies are vendored once (cargo vendor).',
      inst_desktop_title: 'Desktop (Linux)',
      inst_desktop_body:
        'The vault lives on your machine; local sources such as ActivityWatch and Super Productivity are collected directly. systemd user unit, system tray, and optional Tauri window.',
      inst_docker_title: 'Server (Docker + Caddy)',
      inst_docker_body:
        'Run with --role server behind a TLS reverse proxy for cloud sources and the web panel. Docker Compose + Caddy provides automatic HTTPS.',
      inst_sync_title: 'Device Sync',
      inst_sync_body:
        'Ship local desktop data to your server or a shared folder (Syncthing, Nextcloud) as signed, encrypted packets.',
      inst_cta: 'See steps →',
      footer_nav_aria: 'Footer links',
      footer_home: 'Home',
      footer_guide: 'Guide',
      footer_security: 'Security',
      footer_license: 'License'
    }
  };

  const WEEK_LABELS = {
    tr: ['Pzt', 'Sal', 'Çar', 'Per', 'Cum', 'Cmt', 'Paz'],
    en: ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun']
  };

  const MONTH_NAMES = {
    tr: ['Oca', 'Şub', 'Mar', 'Nis', 'May', 'Haz', 'Tem', 'Ağu', 'Eyl', 'Eki', 'Kas', 'Ara'],
    en: ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec']
  };

  const CHART_WIDTH = 740;
  const CHART_Y_MIN = 28;
  const CHART_Y_MAX = 196;

  function computeMusicGeometry(rawPoints) {
    if (!rawPoints || rawPoints.length === 0) {
      return [];
    }
    const minVal = Math.min(...rawPoints.map((pt) => pt.minutes));
    const maxVal = Math.max(...rawPoints.map((pt) => pt.minutes));
    const span = maxVal - minVal;
    const count = rawPoints.length;

    return rawPoints.map((pt, idx) => {
      const x = count === 1 ? CHART_WIDTH / 2 : (idx / (count - 1)) * CHART_WIDTH;
      const norm = span === 0 ? 0.5 : (pt.minutes - minVal) / span;
      const y = CHART_Y_MAX - norm * (CHART_Y_MAX - CHART_Y_MIN);
      return {
        x: Math.round(x * 10) / 10,
        y: Math.round(y * 10) / 10,
        label: pt.label,
        minutes: pt.minutes,
        playsCount: pt.plays
      };
    });
  }

  // Synthetic sample datasets for the interactive hero stage.
  // Music chart geometry and totals derive from each point's `minutes`/`plays`.
  // Screen duration totals and heatmap cell intensities derive from the same `minutes` series.
  const PERIOD_DATA = {
    day: {
      music: {
        // 7 equal 4-hour intervals -> sum = 138 min (2h 18m), 41 plays
        points: computeMusicGeometry([
          { label: { tr: '00:00', en: '00:00' }, minutes: 8, plays: 2 },
          { label: { tr: '04:00', en: '04:00' }, minutes: 4, plays: 1 },
          { label: { tr: '08:00', en: '08:00' }, minutes: 18, plays: 5 },
          { label: { tr: '12:00', en: '12:00' }, minutes: 28, plays: 8 },
          { label: { tr: '16:00', en: '16:00' }, minutes: 22, plays: 7 },
          { label: { tr: '20:00', en: '20:00' }, minutes: 38, plays: 12 },
          { label: { tr: '24:00', en: '24:00' }, minutes: 20, plays: 6 }
        ])
      },
      screen: {
        // 24 hours -> sum = 342 min (5h 42m)
        minutes: [
          0, 0, 0, 0, 0, 0, 0, 0,
          8, 26, 42, 38, 18, 12, 36, 44,
          30, 16, 8, 0, 22, 28, 14, 0
        ],
        cellLabel: (idx) => `${String(idx).padStart(2, '0')}:00`
      },
      mini: {
        watch: { value: { tr: '1 bölüm', en: '1 episode' } },
        games: { value: { tr: '1 sa 15 dk', en: '1h 15m' } },
        books: { value: { tr: '34 sayfa', en: '34 pages' } }
      }
    },
    week: {
      music: {
        // 7 equal days -> sum = 944 min (15h 44m), 428 plays
        points: computeMusicGeometry([
          { label: { tr: 'Pzt', en: 'Mon' }, minutes: 115, plays: 52 },
          { label: { tr: 'Sal', en: 'Tue' }, minutes: 138, plays: 64 },
          { label: { tr: 'Çar', en: 'Wed' }, minutes: 108, plays: 49 },
          { label: { tr: 'Per', en: 'Thu' }, minutes: 174, plays: 79 },
          { label: { tr: 'Cum', en: 'Fri' }, minutes: 152, plays: 68 },
          { label: { tr: 'Cmt', en: 'Sat' }, minutes: 165, plays: 74 },
          { label: { tr: 'Paz', en: 'Sun' }, minutes: 92, plays: 42 }
        ])
      },
      screen: {
        // 7 days -> sum = 1868 min (31h 8m)
        minutes: [245, 290, 215, 318, 275, 310, 215],
        cellLabel: (idx, lang) => WEEK_LABELS[lang][idx] || String(idx + 1)
      },
      mini: {
        watch: { value: { tr: '2 film · 4 bölüm', en: '2 films · 4 ep.' } },
        games: { value: { tr: '8 sa 40 dk', en: '8h 40m' } },
        books: { value: { tr: '2 kitap', en: '2 books' } }
      }
    },
    month: {
      music: {
        // 6 equal 5-day intervals -> sum = 3962 min (66h 2m), 1842 plays
        points: computeMusicGeometry([
          { label: { tr: '1–5 Kas', en: 'Nov 1–5' }, minutes: 420, plays: 195 },
          { label: { tr: '6–10 Kas', en: 'Nov 6–10' }, minutes: 610, plays: 284 },
          { label: { tr: '11–15 Kas', en: 'Nov 11–15' }, minutes: 560, plays: 260 },
          { label: { tr: '16–20 Kas', en: 'Nov 16–20' }, minutes: 780, plays: 362 },
          { label: { tr: '21–25 Kas', en: 'Nov 21–25' }, minutes: 712, plays: 331 },
          { label: { tr: '26–30 Kas', en: 'Nov 26–30' }, minutes: 880, plays: 410 }
        ])
      },
      screen: {
        // 30 days in November -> sum = 7694 min (128h 14m)
        minutes: [
          180, 240, 295, 210, 340, 280, 155, 220, 290, 350,
          330, 205, 265, 140, 235, 270, 215, 285, 345, 260,
          225, 335, 275, 160, 230, 295, 340, 310, 234, 180
        ],
        cellLabel: (idx, lang) => (lang === 'en' ? `Nov ${idx + 1}` : `${idx + 1} Kas`)
      },
      mini: {
        watch: { value: { tr: '6 film · 13 bölüm', en: '6 films · 13 ep.' } },
        games: { value: { tr: '34 sa 29 dk', en: '34h 29m' } },
        books: { value: { tr: '6 kitap', en: '6 books' } }
      }
    },
    year: {
      music: {
        // 6 equal 2-month intervals -> sum = 44539 min (742h 19m), 20418 plays
        points: computeMusicGeometry([
          { label: { tr: 'Oca–Şub', en: 'Jan–Feb' }, minutes: 5892, plays: 2710 },
          { label: { tr: 'Mar–Nis', en: 'Mar–Apr' }, minutes: 6760, plays: 3105 },
          { label: { tr: 'May–Haz', en: 'May–Jun' }, minutes: 7445, plays: 3410 },
          { label: { tr: 'Tem–Ağu', en: 'Jul–Aug' }, minutes: 6270, plays: 2890 },
          { label: { tr: 'Eyl–Eki', en: 'Sep–Oct' }, minutes: 8902, plays: 4080 },
          { label: { tr: 'Kas–Ara', en: 'Nov–Dec' }, minutes: 9270, plays: 4223 }
        ])
      },
      screen: {
        // 12 months -> sum = 89450 min (1,490h 50m); Nov (index 10) matches month total 7694
        minutes: [6840, 7120, 7480, 7950, 6910, 7320, 8140, 7890, 7420, 7180, 7694, 7506],
        cellLabel: (idx, lang) => MONTH_NAMES[lang][idx] || String(idx + 1)
      },
      mini: {
        watch: { value: { tr: '54 film · 128 böl.', en: '54 films · 128 ep.' } },
        games: { value: { tr: '312 sa 15 dk', en: '312h 15m' } },
        books: { value: { tr: '29 kitap', en: '29 books' } }
      }
    }
  };

  // View-token privacy lock demo configurations matching /v1/now slots
  const VIEW_CONFIGS = {
    full: {
      allowed: ['listening', 'watching', 'app', 'game']
    },
    site: {
      allowed: ['listening']
    },
    friend: {
      allowed: ['listening', 'watching', 'game']
    }
  };

  const SCREENSHOTS = {
    overview: {
      src: 'assets/screenshots/overview.png',
      alt: {
        tr: 'Özet uygulamasının genel bakış sayfası: şu an çalan ve ayın tek cümlelik özeti (yapay veri)',
        en: 'Overview app summary page: now playing track and one-line monthly summary (synthetic data)'
      },
      caption: {
        tr: 'Genel Bakış (/app) — Şu an çalan parça, dönemsel özet ve kaynak kartları. Gösterilen veriler yapaydır.',
        en: 'Overview (/app) — Now playing track, period summary, and source cards. All displayed data is synthetic.'
      }
    },
    music: {
      src: 'assets/screenshots/music.png',
      alt: {
        tr: 'Müzik sayfası: dinleme eğrisi, en çok dinlenen sanatçılar ve albümler (yapay veri)',
        en: 'Music page: listening curve, top artists, and albums (synthetic data)'
      },
      caption: {
        tr: 'Müzik (/app) — Dinleme eğrisi, sanatçı sıralaması ve scrobble geçmişi. Gösterilen veriler yapaydır.',
        en: 'Music (/app) — Listening curve, artist rankings, and scrobble history. All displayed data is synthetic.'
      }
    },
    year: {
      src: 'assets/screenshots/year-in-review.png',
      alt: {
        tr: 'Yıl özeti görünümü: yıllık toplamlar ve aylık kırılımlar (yapay veri)',
        en: 'Year in Review view: annual totals and monthly breakdowns (synthetic data)'
      },
      caption: {
        tr: 'Yıl Özeti (/app) — Yıllık toplamlar, aylık dağılım ve kaynak özetleri. Gösterilen veriler yapaydır.',
        en: 'Year in Review (/app) — Annual totals, monthly breakdown, and source summaries. All displayed data is synthetic.'
      }
    },
    wrapped: {
      src: 'assets/screenshots/wrapped.png',
      alt: {
        tr: 'Wrapped görünümü: yılın öne çıkan istatistik kartları (yapay veri)',
        en: 'Wrapped view: highlighted annual statistic cards (synthetic data)'
      },
      caption: {
        tr: 'Wrapped (/app) — Yılın öne çıkan parçaları, oyunları ve okuma özeti. Gösterilen veriler yapaydır.',
        en: 'Wrapped (/app) — Highlighted tracks, games, and reading summary for the year. All displayed data is synthetic.'
      }
    },
    panel: {
      src: 'assets/screenshots/panel.png',
      alt: {
        tr: 'Yönetim paneli: kaynak bağlantıları, görünümler ve API belirteçleri (yapay veri)',
        en: 'Admin panel: source connections, views, and API tokens (synthetic data)'
      },
      caption: {
        tr: 'Yönetim Paneli (/panel) — Kaynak ayarları, görünüm kapsamları, belirteçler ve cihaz eşitleme. Gösterilen veriler yapaydır.',
        en: 'Admin Panel (/panel) — Source configuration, view scopes, tokens, and device sync. All displayed data is synthetic.'
      }
    }
  };

  let currentLang = 'tr';
  let currentPeriod = 'month';
  let currentView = 'full';
  let currentScreen = 'overview';
  let activeMusicIndex = 0;
  let activeHeatmapIndex = 0;
  let currentPoints = PERIOD_DATA.month.music.points.map((pt) => ({ x: pt.x, y: pt.y }));
  let chartAnimFrame = null;
  let heatmapTimers = [];

  function prefersReducedMotion() {
    return (
      typeof window.matchMedia === 'function' &&
      window.matchMedia('(prefers-reduced-motion: reduce)').matches
    );
  }

  function getSavedLang() {
    try {
      const saved = localStorage.getItem(LANG_KEY);
      if (saved === 'tr' || saved === 'en') {
        return saved;
      }
    } catch (_) {
      // Ignore storage errors in restricted contexts.
    }
    return 'tr';
  }

  function saveLang(lang) {
    try {
      localStorage.setItem(LANG_KEY, lang);
    } catch (_) {
      // Ignore storage errors in restricted contexts.
    }
  }

  function formatDuration(totalMinutes, lang) {
    const safe = Math.max(0, Math.round(totalMinutes));
    const hours = Math.floor(safe / 60);
    const mins = safe % 60;
    const locale = lang === 'en' ? 'en-US' : 'tr-TR';
    const hoursStr = new Intl.NumberFormat(locale).format(hours);
    if (hours === 0) {
      return lang === 'en' ? `${mins}m` : `${mins} dk`;
    }
    if (mins === 0) {
      return lang === 'en' ? `${hoursStr}h` : `${hoursStr} sa`;
    }
    return lang === 'en' ? `${hoursStr}h ${mins}m` : `${hoursStr} sa ${mins} dk`;
  }

  function computeHeatmapLevels(minutes) {
    if (!minutes || minutes.length === 0) {
      return [];
    }
    const max = Math.max(...minutes);
    const min = Math.min(...minutes);
    if (max <= 0) {
      return minutes.map(() => 0);
    }
    return minutes.map((value) => {
      if (value <= 0) {
        return 0;
      }
      const ratio = min > 0
        ? (max === min ? 0.5 : (value - min) / (max - min))
        : value / max;
      if (ratio <= 0.25) return 1;
      if (ratio <= 0.5) return 2;
      if (ratio <= 0.75) return 3;
      return 4;
    });
  }

  function applyStaticTranslations() {
    const dict = TRANSLATIONS[currentLang];

    document.documentElement.lang = currentLang;
    document.title = dict.docTitle;

    const metaDesc = document.querySelector('meta[name="description"]');
    if (metaDesc) {
      metaDesc.setAttribute('content', dict.docDescription);
    }

    document.querySelectorAll('[data-i18n]').forEach((el) => {
      const key = el.getAttribute('data-i18n');
      if (key && Object.prototype.hasOwnProperty.call(dict, key)) {
        el.textContent = dict[key];
      }
    });

    document.querySelectorAll('[data-i18n-aria-label]').forEach((el) => {
      const key = el.getAttribute('data-i18n-aria-label');
      if (key && Object.prototype.hasOwnProperty.call(dict, key)) {
        el.setAttribute('aria-label', dict[key]);
      }
    });

    document.querySelectorAll('.lang-toggle [data-lang]').forEach((btn) => {
      const isMatch = btn.getAttribute('data-lang') === currentLang;
      btn.classList.toggle('is-active', isMatch);
      btn.setAttribute('aria-pressed', isMatch ? 'true' : 'false');
    });
  }

  /* --------------------------------------------------------------------------
     Shared Roving-Tabindex Helpers (Tablists & Charts)
     -------------------------------------------------------------------------- */

  function syncRovingTabindex(items, activeIdx) {
    items.forEach((item, idx) => {
      item.setAttribute('tabindex', idx === activeIdx ? '0' : '-1');
    });
  }

  function bindTablistKeyboard(tablist, panelSelector) {
    const tabs = Array.from(tablist.querySelectorAll('[role="tab"]'));
    if (tabs.length === 0) {
      return;
    }

    const panel = document.querySelector(panelSelector);
    if (panel) {
      panel.id = panel.id || panelSelector.slice(1);
      panel.setAttribute('role', 'tabpanel');
      tabs.forEach((tab, index) => {
        tab.id = panel.id + '-tab-' + index;
        tab.setAttribute('aria-controls', panel.id);
        const labelPanel = () => panel.setAttribute('aria-labelledby', tab.id);
        if (tab.getAttribute('aria-selected') === 'true') labelPanel();
        tab.addEventListener('click', labelPanel);
      });
    }
    tablist.addEventListener('keydown', (event) => {
      const currentTab = event.target.closest('[role="tab"]');
      if (!currentTab || !tablist.contains(currentTab)) {
        return;
      }

      const idx = tabs.indexOf(currentTab);
      if (idx === -1) {
        return;
      }

      let nextIdx = null;
      if (event.key === 'ArrowRight' || event.key === 'ArrowDown') {
        nextIdx = (idx + 1) % tabs.length;
      } else if (event.key === 'ArrowLeft' || event.key === 'ArrowUp') {
        nextIdx = (idx - 1 + tabs.length) % tabs.length;
      } else if (event.key === 'Home') {
        nextIdx = 0;
      } else if (event.key === 'End') {
        nextIdx = tabs.length - 1;
      }

      if (nextIdx !== null) {
        event.preventDefault();
        tabs[nextIdx].focus();
        tabs[nextIdx].click();
      }
    });
  }

  /* --------------------------------------------------------------------------
     Mobile Navigation Toggle
     -------------------------------------------------------------------------- */

  function initMobileNav() {
    const navBtn = document.querySelector('.mobile-nav-btn');
    const nav = document.querySelector('.site-nav');
    if (!navBtn || !nav) {
      return;
    }

    function setOpen(open) {
      nav.classList.toggle('is-open', open);
      navBtn.setAttribute('aria-expanded', open ? 'true' : 'false');
    }

    navBtn.addEventListener('click', () => {
      const isOpen = nav.classList.contains('is-open');
      const nextOpen = !isOpen;
      setOpen(nextOpen);
      if (nextOpen) {
        const firstLink = nav.querySelector('a');
        if (firstLink) {
          firstLink.focus();
        }
      }
    });

    nav.querySelectorAll('a').forEach((link) => {
      link.addEventListener('click', () => setOpen(false));
    });

    document.addEventListener('click', (event) => {
      if (
        nav.classList.contains('is-open') &&
        !nav.contains(event.target) &&
        !navBtn.contains(event.target)
      ) {
        setOpen(false);
      }
    });

    document.addEventListener('keydown', (event) => {
      if (event.key === 'Escape' && nav.classList.contains('is-open')) {
        setOpen(false);
        navBtn.focus();
      }
    });
  }

  /* --------------------------------------------------------------------------
     Interactive Period Switcher & Charts
     -------------------------------------------------------------------------- */

  function buildSmoothPath(points) {
    if (!points || points.length === 0) {
      return '';
    }
    if (points.length === 1) {
      return `M${points[0].x} ${points[0].y}`;
    }

    const parts = [`M${points[0].x.toFixed(1)} ${points[0].y.toFixed(1)}`];
    for (let i = 0; i < points.length - 1; i += 1) {
      const p0 = points[i === 0 ? i : i - 1];
      const p1 = points[i];
      const p2 = points[i + 1];
      const p3 = points[i + 2 < points.length ? i + 2 : i + 1];

      const cp1x = p1.x + (p2.x - p0.x) / 6;
      const cp1y = p1.y + (p2.y - p0.y) / 6;
      const cp2x = p2.x - (p3.x - p1.x) / 6;
      const cp2y = p2.y - (p3.y - p1.y) / 6;

      parts.push(
        `C${cp1x.toFixed(1)} ${cp1y.toFixed(1)}, ${cp2x.toFixed(1)} ${cp2y.toFixed(1)}, ${p2.x.toFixed(1)} ${p2.y.toFixed(1)}`
      );
    }
    return parts.join(' ');
  }

  function setMusicPaths(points) {
    const linePath = document.getElementById('music-line');
    const areaPath = document.getElementById('music-area');
    const strokeD = buildSmoothPath(points);
    if (linePath) {
      linePath.setAttribute('d', strokeD);
    }
    if (areaPath && points.length > 0) {
      const last = points[points.length - 1];
      const first = points[0];
      areaPath.setAttribute('d', `${strokeD} L${last.x} 230 L${first.x} 230 Z`);
    }
  }

  function showTooltip(tooltipEl, containerEl, xPercent, yPercent, titleText, metaText) {
    if (!tooltipEl || !containerEl) {
      return;
    }

    tooltipEl.textContent = '';

    const title = document.createElement('div');
    title.className = 'chart-tooltip-title';
    title.textContent = titleText;

    const meta = document.createElement('div');
    meta.className = 'chart-tooltip-meta';
    meta.textContent = metaText;

    tooltipEl.appendChild(title);
    tooltipEl.appendChild(meta);

    tooltipEl.hidden = false;
    const half = tooltipEl.offsetWidth / 2;
    const width = containerEl.clientWidth;
    const clampedX = Math.max(half, Math.min(width - half, width * xPercent / 100));
    const clampedY = Math.max(18, Math.min(88, yPercent));
    tooltipEl.style.left = `${clampedX}px`;
    tooltipEl.style.top = `${clampedY}%`;
    tooltipEl.classList.add('is-visible');
  }

  function hideTooltip(tooltipEl) {
    if (!tooltipEl) {
      return;
    }
    tooltipEl.classList.remove('is-visible');
    tooltipEl.hidden = true;
  }

  function formatPlays(count, lang) {
    const locale = lang === 'en' ? 'en-US' : 'tr-TR';
    const num = new Intl.NumberFormat(locale).format(Math.max(0, Math.round(count)));
    return lang === 'en' ? `${num} plays` : `${num} dinleme`;
  }

  function clearMusicPoints() {
    const group = document.getElementById('music-points');
    const dotsGroup = document.getElementById('music-dots');
    if (group) {
      while (group.firstChild) {
        group.removeChild(group.firstChild);
      }
    }
    if (dotsGroup) {
      while (dotsGroup.firstChild) {
        dotsGroup.removeChild(dotsGroup.firstChild);
      }
    }
  }

  function renderMusicPoints(points) {
    const group = document.getElementById('music-points');
    const dotsGroup = document.getElementById('music-dots');
    const svg = document.getElementById('music-chart');
    const tooltip = document.getElementById('music-tooltip');
    const chartBox = svg ? svg.parentElement : null;
    if (!group || !svg) {
      return;
    }

    hideTooltip(tooltip);
    clearMusicPoints();

    if (points.length === 0) {
      return;
    }

    activeMusicIndex = Math.max(0, Math.min(points.length - 1, activeMusicIndex));

    const visualDots = [];
    const circles = points.map((pt, idx) => {
      const label = pt.label[currentLang];
      const duration = formatDuration(pt.minutes, currentLang);
      const plays = formatPlays(pt.playsCount, currentLang);

      let dot = null;
      if (dotsGroup) {
        dot = document.createElementNS(SVG_NS, 'circle');
        dot.setAttribute('class', 'music-dot');
        dot.setAttribute('cx', String(pt.x));
        dot.setAttribute('cy', String(pt.y));
        dot.setAttribute('r', '5.5');
        dot.setAttribute('fill', '#f0506e');
        dot.setAttribute('stroke', '#050609');
        dot.setAttribute('stroke-width', '2');
        dot.setAttribute('pointer-events', 'none');
        dotsGroup.appendChild(dot);
      }
      visualDots.push(dot);

      const circle = document.createElementNS(SVG_NS, 'circle');
      circle.setAttribute('class', 'music-hit');
      circle.setAttribute('cx', String(pt.x));
      circle.setAttribute('cy', String(pt.y));
      circle.setAttribute('r', '18');
      circle.setAttribute('fill', 'transparent');
      circle.setAttribute('stroke', 'transparent');
      circle.setAttribute('tabindex', idx === activeMusicIndex ? '0' : '-1');
      circle.setAttribute('role', 'button');
      circle.setAttribute('aria-label', `${label}: ${duration} (${plays})`);
      circle.style.cursor = 'pointer';

      const setDotActive = (active) => {
        if (dot) {
          dot.classList.toggle('is-active', active);
        }
      };

      const handleShow = () => {
        activeMusicIndex = idx;
        syncRovingTabindex(circles, activeMusicIndex);
        visualDots.forEach((d, dIdx) => {
          if (d) {
            d.classList.toggle('is-active', dIdx === idx);
          }
        });
        const xPct = (pt.x / CHART_WIDTH) * 100;
        const yPct = (pt.y / 230) * 100;
        showTooltip(tooltip, chartBox, xPct, yPct, label, `${duration} · ${plays}`);
      };

      const handleHide = () => {
        setDotActive(false);
        hideTooltip(tooltip);
      };

      circle.addEventListener('mouseenter', handleShow);
      circle.addEventListener('focus', handleShow);
      circle.addEventListener('mouseleave', handleHide);
      circle.addEventListener('blur', handleHide);
      circle.addEventListener('click', handleShow);
      circle.addEventListener('keydown', (event) => {
        if (event.key === 'Enter' || event.key === ' ') {
          event.preventDefault();
          handleShow();
          return;
        }
        let nextIdx = null;
        if (event.key === 'ArrowRight' || event.key === 'ArrowDown') {
          nextIdx = Math.min(circles.length - 1, idx + 1);
        } else if (event.key === 'ArrowLeft' || event.key === 'ArrowUp') {
          nextIdx = Math.max(0, idx - 1);
        } else if (event.key === 'Home') {
          nextIdx = 0;
        } else if (event.key === 'End') {
          nextIdx = circles.length - 1;
        } else if (event.key === 'Escape') {
          handleHide();
          return;
        }

        if (nextIdx !== null) {
          event.preventDefault();
          activeMusicIndex = nextIdx;
          syncRovingTabindex(circles, activeMusicIndex);
          circles[nextIdx].focus();
        }
      });

      group.appendChild(circle);
      return circle;
    });
  }

  function animateMusicChart(targetPoints) {
    if (chartAnimFrame !== null) {
      window.cancelAnimationFrame(chartAnimFrame);
      chartAnimFrame = null;
    }

    hideTooltip(document.getElementById('music-tooltip'));
    clearMusicPoints();

    if (prefersReducedMotion() || currentPoints.length !== targetPoints.length) {
      currentPoints = targetPoints.map((pt) => ({ x: pt.x, y: pt.y }));
      setMusicPaths(currentPoints);
      renderMusicPoints(targetPoints);
      return;
    }

    const startPoints = currentPoints.map((pt) => ({ x: pt.x, y: pt.y }));
    const durationMs = 280;
    const startTime = performance.now();

    function step(now) {
      const elapsed = now - startTime;
      const t = Math.min(1, elapsed / durationMs);
      const eased = 1 - Math.pow(1 - t, 3);

      currentPoints = targetPoints.map((target, idx) => {
        const start = startPoints[idx];
        return {
          x: start.x + (target.x - start.x) * eased,
          y: start.y + (target.y - start.y) * eased
        };
      });

      setMusicPaths(currentPoints);

      if (t < 1) {
        chartAnimFrame = window.requestAnimationFrame(step);
      } else {
        chartAnimFrame = null;
        renderMusicPoints(targetPoints);
      }
    }

    chartAnimFrame = window.requestAnimationFrame(step);
  }

  function getHeatmapColumnCount(grid, period, totalCells) {
    const computed = window.getComputedStyle(grid).gridTemplateColumns;
    if (computed && computed !== 'none') {
      const tracks = computed.trim().split(/\s+/).filter(Boolean);
      if (tracks.length > 0) {
        return tracks.length;
      }
    }
    if (period === 'week') return 7;
    if (period === 'month') return 15;
    return Math.min(12, Math.max(1, totalCells));
  }

  function renderHeatmap(period, screenData, animateStagger) {
    const grid = document.getElementById('screen-heatmap');
    const tooltip = document.getElementById('heatmap-tooltip');
    const wrap = grid ? grid.parentElement : null;
    if (!grid) {
      return;
    }

    heatmapTimers.forEach((id) => window.clearTimeout(id));
    heatmapTimers = [];
    hideTooltip(tooltip);

    grid.classList.add('heatmap-grid');
    grid.dataset.period = period;

    const minutes = screenData.minutes || [];
    const levels = computeHeatmapLevels(minutes);
    const existing = Array.from(grid.children);
    const needsRebuild = existing.length !== minutes.length;

    if (needsRebuild) {
      while (grid.firstChild) {
        grid.removeChild(grid.firstChild);
      }
    }

    if (minutes.length === 0) {
      return;
    }

    activeHeatmapIndex = Math.max(0, Math.min(minutes.length - 1, activeHeatmapIndex));

    if (!grid.dataset.keyboardBound) {
      grid.dataset.keyboardBound = 'true';
      grid.addEventListener('keydown', (event) => {
        const cell = event.target.closest('.heatmap-cell');
        if (!cell || !grid.contains(cell)) {
          return;
        }
        const cells = Array.from(grid.querySelectorAll('.heatmap-cell'));
        const idx = cells.indexOf(cell);
        if (idx === -1) {
          return;
        }

        const cols = getHeatmapColumnCount(grid, grid.dataset.period, cells.length);
        let nextIdx = null;
        if (event.key === 'ArrowRight') {
          nextIdx = Math.min(cells.length - 1, idx + 1);
        } else if (event.key === 'ArrowLeft') {
          nextIdx = Math.max(0, idx - 1);
        } else if (event.key === 'ArrowDown') {
          nextIdx = idx + cols < cells.length ? idx + cols : idx;
        } else if (event.key === 'ArrowUp') {
          nextIdx = idx - cols >= 0 ? idx - cols : idx;
        } else if (event.key === 'Home') {
          nextIdx = 0;
        } else if (event.key === 'End') {
          nextIdx = cells.length - 1;
        } else if (event.key === 'Escape') {
          hideTooltip(tooltip);
          return;
        }

        if (nextIdx !== null) {
          event.preventDefault();
          activeHeatmapIndex = nextIdx;
          syncRovingTabindex(cells, activeHeatmapIndex);
          cells[nextIdx].focus();
        }
      });
    }

    const reduced = prefersReducedMotion();
    const renderedCells = [];

    minutes.forEach((mins, idx) => {
      const level = levels[idx];
      let cell;
      if (needsRebuild) {
        cell = document.createElement('button');
        cell.type = 'button';
        cell.className = 'heatmap-cell';
        grid.appendChild(cell);
      } else {
        cell = existing[idx];
      }
      renderedCells.push(cell);

      const cellTitle = screenData.cellLabel(idx, currentLang);
      const durationStr = formatDuration(mins, currentLang);
      const cellMeta =
        currentLang === 'tr' ? `${durationStr} · seviye ${level}/4` : `${durationStr} · level ${level}/4`;
      cell.setAttribute('aria-label', `${cellTitle}: ${cellMeta}`);
      cell.dataset.tooltipTitle = cellTitle;
      cell.dataset.tooltipMeta = cellMeta;

      if (needsRebuild) {
        const showCellTooltip = () => {
          const allCells = Array.from(grid.querySelectorAll('.heatmap-cell'));
          const cellIdx = allCells.indexOf(cell);
          if (cellIdx !== -1) {
            activeHeatmapIndex = cellIdx;
            syncRovingTabindex(allCells, activeHeatmapIndex);
          }
          if (!wrap) {
            return;
          }
          const wrapRect = wrap.getBoundingClientRect();
          const cellRect = cell.getBoundingClientRect();
          if (wrapRect.width > 0 && wrapRect.height > 0) {
            const xPct = ((cellRect.left - wrapRect.left + cellRect.width / 2) / wrapRect.width) * 100;
            const yPct = ((cellRect.top - wrapRect.top) / wrapRect.height) * 100;
            showTooltip(
              tooltip,
              wrap,
              xPct,
              yPct,
              cell.dataset.tooltipTitle || '',
              cell.dataset.tooltipMeta || ''
            );
          }
        };

        const hideCellTooltip = () => hideTooltip(tooltip);

        cell.addEventListener('mouseenter', showCellTooltip);
        cell.addEventListener('focus', showCellTooltip);
        cell.addEventListener('click', showCellTooltip);
        cell.addEventListener('mouseleave', hideCellTooltip);
        cell.addEventListener('blur', hideCellTooltip);
      }

      if (!animateStagger || reduced) {
        cell.setAttribute('data-level', String(level));
      } else {
        const timerId = window.setTimeout(() => {
          cell.setAttribute('data-level', String(level));
        }, idx * 8);
        heatmapTimers.push(timerId);
      }
    });

    syncRovingTabindex(renderedCells, activeHeatmapIndex);
  }

  function renderPeriod(period, animate) {
    const data = PERIOD_DATA[period] || PERIOD_DATA.month;
    currentPeriod = Object.prototype.hasOwnProperty.call(PERIOD_DATA, period) ? period : 'month';

    document.querySelectorAll('.period-tabs [data-period]').forEach((btn) => {
      const isMatch = btn.getAttribute('data-period') === currentPeriod;
      btn.classList.toggle('is-active', isMatch);
      btn.setAttribute('aria-selected', isMatch ? 'true' : 'false');
      btn.setAttribute('tabindex', isMatch ? '0' : '-1');
    });

    const musicTotal = document.getElementById('music-total');
    const musicPlays = document.getElementById('music-plays');
    const totalMusicMinutes = data.music.points.reduce((sum, pt) => sum + pt.minutes, 0);
    const totalMusicPlays = data.music.points.reduce((sum, pt) => sum + pt.playsCount, 0);
    if (musicTotal) {
      musicTotal.textContent = formatDuration(totalMusicMinutes, currentLang);
    }
    if (musicPlays) {
      musicPlays.textContent = formatPlays(totalMusicPlays, currentLang);
    }

    const axisStart = document.getElementById('music-axis-start');
    const axisEnd = document.getElementById('music-axis-end');
    if (axisStart && data.music.points.length > 0) {
      axisStart.textContent = data.music.points[0].label[currentLang];
    }
    if (axisEnd && data.music.points.length > 0) {
      axisEnd.textContent = data.music.points[data.music.points.length - 1].label[currentLang];
    }

    if (animate) {
      animateMusicChart(data.music.points);
    } else {
      currentPoints = data.music.points.map((pt) => ({ x: pt.x, y: pt.y }));
      setMusicPaths(currentPoints);
      renderMusicPoints(data.music.points);
    }

    const screenTotal = document.getElementById('screen-total');
    if (screenTotal) {
      const totalMinutes = (data.screen.minutes || []).reduce((sum, m) => sum + m, 0);
      screenTotal.textContent = formatDuration(totalMinutes, currentLang);
    }
    renderHeatmap(currentPeriod, data.screen, animate);

    const watchTotal = document.getElementById('watch-total');
    const gamesTotal = document.getElementById('games-total');
    const booksTotal = document.getElementById('books-total');

    if (watchTotal) {
      watchTotal.textContent = data.mini.watch.value[currentLang];
    }
    if (gamesTotal) {
      gamesTotal.textContent = data.mini.games.value[currentLang];
    }
    if (booksTotal) {
      booksTotal.textContent = data.mini.books.value[currentLang];
    }
  }

  function initPeriodTabs() {
    renderPeriod(currentPeriod, false);

    const tablist = document.querySelector('.period-tabs');
    if (tablist) {
      bindTablistKeyboard(tablist, '.chart-stage');
    }

    document.querySelectorAll('.period-tabs [data-period]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const target = btn.getAttribute('data-period');
        if (target && Object.prototype.hasOwnProperty.call(PERIOD_DATA, target)) {
          renderPeriod(target, true);
          if (typeof window.kapiAsciiPulse === 'function') window.kapiAsciiPulse(btn);
        }
      });
    });
  }

  /* --------------------------------------------------------------------------
     Interactive View-Token Privacy Lock Demo (/v1/now contract)
     -------------------------------------------------------------------------- */

  // Keep the static sample as the sole fixture. Locale changes affect only the UI.
  const nowExample = JSON.parse(document.getElementById('view-json-preview').textContent);

  function highlightJson(element, value) {
    const json = JSON.stringify(value, null, 2);
    const tokens = /"(?:\\.|[^"\\])*"|true|false|null|-?\d+(?:\.\d+)?(?:e[+-]?\d+)?/g;
    const fragment = document.createDocumentFragment();
    let cursor = 0;
    for (const match of json.matchAll(tokens)) {
      const [text] = match;
      fragment.append(json.slice(cursor, match.index));
      cursor = match.index + text.length;
      const span = document.createElement('span');
      span.textContent = text;
      if (json[cursor] === ':') {
        span.className = 'json-key';
        span.dataset.key = JSON.parse(text);
      } else if (text.startsWith('"')) {
        span.className = /^"\d{4}-\d{2}-\d{2}T/.test(text) ? 'json-date' : 'json-string';
      } else {
        span.className = text === 'null' ? 'json-null' : 'json-literal';
      }
      fragment.append(span);
    }
    fragment.append(json.slice(cursor));
    element.replaceChildren(fragment);
  }

  function renderViewDemo(viewKey, announce) {
    const config = VIEW_CONFIGS[viewKey] || VIEW_CONFIGS.full;
    currentView = Object.prototype.hasOwnProperty.call(VIEW_CONFIGS, viewKey) ? viewKey : 'full';
    const allowed = new Set(config.allowed);
    const dict = TRANSLATIONS[currentLang];

    document.querySelectorAll('.view-tabs [data-view]').forEach((btn) => {
      const isMatch = btn.getAttribute('data-view') === currentView;
      btn.classList.toggle('is-active', isMatch);
      btn.setAttribute('aria-selected', isMatch ? 'true' : 'false');
      btn.setAttribute('tabindex', isMatch ? '0' : '-1');
    });

    document.querySelectorAll('#view-source-list .source-row[data-source]').forEach((row) => {
      const source = row.getAttribute('data-source');
      const isVisible = source ? allowed.has(source) : false;

      row.classList.toggle('is-masked', !isVisible);

      const valEl = row.querySelector('.source-val');
      if (valEl) {
        if (isVisible) {
          const raw = valEl.getAttribute(currentLang === 'en' ? 'data-raw-en' : 'data-raw-tr');
          if (raw !== null) {
            valEl.textContent = raw;
          }
          valEl.removeAttribute('aria-hidden');
        } else {
          valEl.textContent = '•••';
          valEl.setAttribute('aria-hidden', 'true');
        }
      }

      let badge = row.querySelector('.source-state');
      if (!badge) {
        badge = document.createElement('span');
        badge.className = 'source-state';
        row.appendChild(badge);
      }
      badge.textContent = isVisible ? dict.state_visible : dict.state_hidden;
    });

    const jsonEl = document.getElementById('view-json-preview');
    if (jsonEl) {
      const shown = { ...nowExample };
      for (const slot of VIEW_CONFIGS.full.allowed) {
        if (!allowed.has(slot)) shown[slot] = null;
      }
      highlightJson(jsonEl, shown);
    }

    if (announce) {
      const liveEl = document.getElementById('view-live-status');
      const announceKey = `view_announce_${currentView}`;
      if (liveEl && Object.prototype.hasOwnProperty.call(dict, announceKey)) {
        liveEl.textContent = dict[announceKey];
      }
    }
  }

  function initViewDemo() {
    renderViewDemo(currentView, false);

    const tablist = document.querySelector('.view-tabs');
    if (tablist) {
      bindTablistKeyboard(tablist, '.view-lock-demo');
    }

    document.querySelectorAll('.view-tabs [data-view]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const target = btn.getAttribute('data-view');
        if (target && Object.prototype.hasOwnProperty.call(VIEW_CONFIGS, target)) {
          renderViewDemo(target, true);
          if (typeof window.kapiAsciiPulse === 'function') window.kapiAsciiPulse(btn);
        }
      });
    });
  }

  /* --------------------------------------------------------------------------
     Tabbed Screenshots Showcase
     -------------------------------------------------------------------------- */

  function renderScreenshot(screenKey) {
    const item = SCREENSHOTS[screenKey] || SCREENSHOTS.overview;
    currentScreen = Object.prototype.hasOwnProperty.call(SCREENSHOTS, screenKey) ? screenKey : 'overview';

    document.querySelectorAll('.screen-tabs [data-screen]').forEach((btn) => {
      const isMatch = btn.getAttribute('data-screen') === currentScreen;
      btn.classList.toggle('is-active', isMatch);
      btn.setAttribute('aria-selected', isMatch ? 'true' : 'false');
      btn.setAttribute('tabindex', isMatch ? '0' : '-1');
    });

    const img = document.getElementById('screen-preview-img');
    const link = document.getElementById('screen-preview-link') || (img ? img.closest('a') : null);
    if (link) {
      if (link.getAttribute('href') !== item.src) {
        link.setAttribute('href', item.src);
      }
      link.setAttribute('aria-label', `${item.alt[currentLang]} — ${TRANSLATIONS[currentLang].open_full_size}`);
    }
    if (img) {
      if (img.getAttribute('src') !== item.src) {
        img.setAttribute('src', item.src);
      }
      img.setAttribute('alt', item.alt[currentLang]);
    }

    const caption = document.getElementById('screen-preview-caption');
    if (caption) {
      caption.textContent = item.caption[currentLang];
    }
  }

  function initScreenTabs() {
    renderScreenshot(currentScreen);

    const tablist = document.querySelector('.screen-tabs');
    if (tablist) {
      bindTablistKeyboard(tablist, '.screen-frame');
    }

    document.querySelectorAll('.screen-tabs [data-screen]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const target = btn.getAttribute('data-screen');
        if (target && Object.prototype.hasOwnProperty.call(SCREENSHOTS, target)) {
          renderScreenshot(target);
        }
      });
    });
  }

  /* --------------------------------------------------------------------------
     Active Section Scroll Spy
     -------------------------------------------------------------------------- */

  function initScrollSpy() {
    const navLinks = Array.from(document.querySelectorAll('.site-nav a[href^="#"]'));
    if (navLinks.length === 0) {
      return;
    }

    const pairs = navLinks
      .map((link) => {
        const id = link.getAttribute('href').slice(1);
        const section = id ? document.getElementById(id) : null;
        return section ? { link, section } : null;
      })
      .filter(Boolean);

    if (pairs.length === 0) {
      return;
    }

    function setActive(activeId) {
      pairs.forEach(({ link, section }) => {
        const matches = Boolean(activeId && section.id === activeId);
        link.classList.toggle('is-active', matches);
        if (matches) {
          link.setAttribute('aria-current', 'location');
        } else {
          link.removeAttribute('aria-current');
        }
      });
    }

    pairs.forEach(({ link, section }) => {
      link.addEventListener('click', () => {
        setActive(section.id);
      });
    });

    if (window.location.hash) {
      const hashId = window.location.hash.slice(1);
      if (pairs.some(({ section }) => section.id === hashId)) {
        setActive(hashId);
      }
    }

    if (typeof IntersectionObserver !== 'function') {
      return;
    }

    const visibleIds = new Set();
    const observer = new IntersectionObserver(
      (entries) => {
        entries.forEach((entry) => {
          if (entry.isIntersecting) {
            visibleIds.add(entry.target.id);
          } else {
            visibleIds.delete(entry.target.id);
          }
        });

        const firstVisible = pairs.find(({ section }) => visibleIds.has(section.id));
        setActive(firstVisible ? firstVisible.section.id : null);
      },
      {
        rootMargin: '-88px 0px -55% 0px',
        threshold: 0
      }
    );

    pairs.forEach(({ section }) => observer.observe(section));
  }

  /* --------------------------------------------------------------------------
     Language Initialization
     -------------------------------------------------------------------------- */

  function applyAllLanguage() {
    applyStaticTranslations();
    renderPeriod(currentPeriod, false);
    renderViewDemo(currentView, false);
    renderScreenshot(currentScreen);
  }

  function initLanguageToggle() {
    applyStaticTranslations();

    document.querySelectorAll('.lang-toggle [data-lang]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const targetLang = btn.getAttribute('data-lang');
        if ((targetLang === 'tr' || targetLang === 'en') && targetLang !== currentLang) {
          currentLang = targetLang;
          saveLang(currentLang);
          applyAllLanguage();
        }
      });
    });
  }

  currentLang = getSavedLang();
  initMobileNav();
  initLanguageToggle();
  initPeriodTabs();
  initViewDemo();
  initScreenTabs();
  initScrollSpy();
})();
