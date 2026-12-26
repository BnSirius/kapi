(() => {
  'use strict';

  const LANG_KEY = 'kapi-site-lang';

  const TRANSLATIONS = {
    tr: {
      docTitle: 'kapi: Kurulum ve Kullanım Rehberi',
      docDescription:
        'kapi (0.9.0-rc.1) Linux masaüstü, Docker sunucu kurulumu, cihazlar arası şifreli senkronizasyon, kaynak bağlama, API token’ları ve güvenlik rehberi.',
      skip: 'İçeriğe geç',
      navLabel: 'Ana gezinme',
      langLabel: 'Dil seçimi',
      menuLabel: 'Menüyü aç/kapat',
      tocLabel: 'Rehber içindekiler',
      footerNavLabel: 'Alt bilgi bağlantıları',
      navFeatures: 'Neler yapar',
      navScreens: 'Ekranlar',
      navPrivacy: 'Gizlilik',
      navGuide: 'Rehber',
      tocTitle: 'İçindekiler',
      tocQuickStart: 'Bağımlılıkları yerelleştirme',
      tocDesktop: 'Masaüstü kurulumu',
      tocDocker: 'Sunucu (Docker + Caddy)',
      tocSync: 'Cihazlar arası senkron',
      tocSources: 'Kaynak bağlama',
      tocApi: 'Görünümler ve API',
      tocSecurity: 'Güvenlik ve güncellemeler',
      backToToc: '↑ İçindekiler',
      pageTitle: 'kapi Kurulum ve Kullanım Rehberi',
      pageLead:
        '<code>kapi</code> şu an sürüm adayında (<code>0.9.0-rc.1</code>) ve yalnız Linux üzerinde çalışır. Henüz hazır ikili dosya dağıtılmadığı için kaynaktan veya Docker ile derlenir.',
      pathsLabel: 'Kurulum yolu seçin',
      pathDesktopTitle: 'Masaüstü (Linux)',
      pathDesktopDesc:
        'Yerel kasa, ActivityWatch ve Super Productivity aynı makinede çalışır.',
      pathDockerTitle: 'Sunucu (Docker + Caddy)',
      pathDockerDesc:
        'Otomatik HTTPS ile uzak panel ve bulut kaynakları kurun.',
      pathSyncTitle: 'Cihazlar arası senkron',
      pathSyncDesc:
        'Cihazlar arasında şifreli klasör veya HTTPS gönderimiyle veri eşitleyin.',
      pathsPrereq:
        'İlk kez kaynaktan kuruyorsanız önce 1 dakikalık <a href="#quick-start">bağımlılık yerelleştirme (<code>vendor/</code>)</a> adımını tamamlayın.',
      qsTitle: 'İlk Adım: Bağımlılıkları Yerelleştirme (<code>vendor/</code>)',
      qsBody1:
        'Masaüstü kurulumu ve kaynaktan Docker derlemesi, depo kökündeki <code>vendor/</code> dizinini kullanır. <code>vendor/</code> hazırladığınız makinede şu araçların bulunması gerekir:',
      qsReq1: '<code>git</code> (depoyu klonlamak için)',
      qsReq2:
        'Rust araç zinciri (<code>1.100.0</code>; <code>rustup</code>, <code>rust-toolchain.toml</code> üzerinden otomatik seçer)',
      qsReq3:
        '<code>cargo</code> (hem Masaüstü hem kaynaktan Docker derlemesi için <code>vendor/</code> dizinini hazırlamak amacıyla)',
      qsCloneIntro: 'Depoyu klonlayın. Zaten klonladıysanız depo köküne geçin.',
      qsPrepare:
        '<code>Cargo.lock</code> dosyasındaki bağımlılıkları indirmek için depo kökünde aşağıdaki komutu çalıştırın. Bu sürüm için <code>vendor/</code> dizinini daha önce hazırladıysanız komutu atlayın.',
      qsVerify:
        '<strong>Doğrulama ve kurtarma:</strong> Komut başarıyla bittiğinde depo kökünde <code>vendor/</code> dizini oluşur. İndirme yarıda kesilirse geçici <code>.vendor.*</code> klasörleri otomatik temizlenir; aynı komutu güvenle yeniden çalıştırabilirsiniz.',
      qsBody2:
        'Kuruluma devam edin: <a href="#desktop">Masaüstü</a> · <a href="#docker">Docker</a>',
      deskTitle: 'Masaüstü Kurulumu (Linux)',
      deskIntro:
        'Kasanız kendi bilgisayarınızda durur; ActivityWatch ve Super Productivity gibi yerel kaynaklar doğrudan burada toplanır.',
      deskReqTitle: 'Gereksinimler',
      deskReq1:
        'Linux, <code>rust-toolchain.toml</code> içinde sabitlenmiş Rust sürümü (<code>1.100.0</code>; <code>rustup</code> otomatik seçer) ve <code>git</code>.',
      deskReq2:
        'Bir C derleyicisi, <code>make</code> ve <code>perl</code> (SQLCipher ve OpenSSL kaynaktan derlenip ikiliye gömülür).',
      deskReq3:
        'Sistem tepsisi için bir StatusNotifier sunucusu (KDE, waybar tray modülü, GNOME AppIndicator eklentisi vb.).',
      deskReq4:
        'İsteğe bağlı: kasayı Secret Service cihaz anahtarıyla açmak için <code>secret-tool</code> (libsecret).',
      deskReq5:
        'İsteğe bağlı: <code>shell/tauri</code> altındaki Tauri 2 masaüstü penceresi için WebKitGTK 4.1, GTK 3 ve libsoup 3 geliştirme paketleri.',
      deskBuildTitle: 'Derleme ve ilk çalıştırma',
      deskVendor:
        'Derlemeye başlamadan önce <a href="#quick-start">bağımlılıkları yerelleştirin</a> ve ardından depo kökünde devam edin.',
      deskRecovery:
        '<code>init</code>, oluşturulduğunda bir kez gösterilen kurtarma anahtarını ekrana basar. Parola yöneticinize veya kâğıda kaydedin. Hem parolanızı hem kurtarma anahtarınızı kaybederseniz kasa verileri kurtarılamaz.',
      deskPanelNote:
        '<code>init</code> yeni kasa oluşturur, parola ister ve oluşturulduğunda bir kez gösterilen kurtarma anahtarını basar. <code>serve</code> kilitli başlar; <a href="http://127.0.0.1:8765/panel">http://127.0.0.1:8765/panel</a> adresini açıp parolanızla kasayı açın.',
      deskNextStep:
        'Kilit açıldıktan sonra <a href="#sources">Kaynaklar</a> bölümünden ilk kaynağınızı (ör. yerel ActivityWatch veya anahtarsız ListenBrainz) etkinleştirin ve ilk özetinizi görmek için <a href="http://127.0.0.1:8765/app">http://127.0.0.1:8765/app</a> adresini açın.',
      deskAutostartTitle: 'Oturumla otomatik başlatma',
      deskAutostartNote:
        '<code>autostart enable</code> bir systemd kullanıcı servisi (<code>kapi.service</code>, şablon <code>packaging/systemd/</code> altında) oluşturur.',
      deskEnrollTitle: 'İsteğe bağlı: Secret Service ile cihaz kilidi açma',
      deskEnrollNote:
        'Kasayı oturum açılışında parola girmeden Secret Service üzerinden açmak isterseniz önce aşağıdaki komutu çalıştırın:',
      dockerTitle: 'Sunucu Kurulumu (Docker + Caddy)',
      dockerIntro:
        'Caddy otomatik HTTPS sağlar; bu kurulum kaynaktan derlenir.',
      dockerReqTitle: 'Gereksinimler',
      dockerReq1: 'Docker Engine ve Docker Compose v2',
      dockerReq2: 'Sunucunuza işaret eden bir alan adı',
      dockerReq3: 'Dışarıdan açık 80 ve 443 portları (otomatik HTTPS için)',
      dockerReq4:
        '<a href="#quick-start">Bağımlılık yerelleştirme</a> adımında hazırlanmış <code>vendor/</code> dizini',
      dockerEnvTitle: 'Ortam dosyasını hazırlayın',
      dockerEnvIntro:
        'Depo kökünden <code>deploy/docker</code> dizinine geçin ve <code>.env</code> yoksa örnek dosyadan oluşturun.',
      dockerEdit:
        '<strong>Başlatmadan önce</strong> <code>.env</code> dosyasındaki <code>KAPI_DOMAIN</code> ve <code>ACME_EMAIL</code> değerlerini kendi alan adınız ve e-posta adresinizle değiştirip dosyayı kaydedin.',
      dockerStartTitle: 'Sunucuyu başlatın',
      dockerRecovery:
        'Panel, kasa oluşturulduğunda bir kez gösterilen kurtarma anahtarını ekrana basar. Parola yöneticinize veya kâğıda kaydedin. Hem parolanızı hem kurtarma anahtarınızı kaybederseniz kasa verileri kurtarılamaz.',
      dockerCodeTitle: 'Kurulum kodunu alın',
      dockerAfter:
        '<code>setup-code</code> ilk kurulum ekranının tek kullanımlık kodunu gösterir. <code>https://KAPI_DOMAIN/panel</code> adresindeki <code>KAPI_DOMAIN</code> yerine kendi alan adınızı yazarak paneli açın. Kodu girin ve kasanızı oluşturun.',
      dockerCodeTroubleshoot:
        '<code>setup-code</code> bekleyen kurulum olmadığını söylerse, kasa zaten kurulmuş olabilir ya da sunucu <code>KAPI_SETUP=1</code> / doğru <code>--data-dir</code> ile başlamamış olabilir; hangisi olduğunu <code>docker compose logs kapi</code> ile doğrulayın. Kod yanlış denemelerle tükendiyse yeni kod üretmek için <code>docker compose restart kapi</code> çalıştırın; ilk kodu başlangıçta bir kez günlükte de okuyabilirsiniz.',
      dockerNextStep:
        'Sunucu kurulumdan ve her yeniden başlatmadan sonra kilitli açılır; kasayı <code>/panel</code> üzerinden (veya <code>docker compose exec kapi kapi unlock --data-dir /data</code> ile) açın, <a href="#sources">Kaynaklar</a> bölümünden bir bulut kaynağı bağlayın ve <code>https://KAPI_DOMAIN/app</code> adresini açın.',
      syncTitle: 'Cihazlar Arası Senkron',
      syncBody1:
        'Senkronizasyon varsayılan olarak kapalıdır. İki taşıma yolu desteklenir: ortak bir klasör (Syncthing, Nextcloud veya USB bellek) üzerinden ya da <code>--role server</code> ile çalışan kendi sunucunuza HTTPS üzerinden paket göndererek.',
      syncBody2:
        'Aradaki klasör veya sunucu güvenilmeyen depolama olarak ele alınır. Paketler <code>XChaCha20-Poly1305</code> ile şifrelenir ve her cihazın <code>Ed25519</code> anahtarıyla imzalanır; tahrif ve tekrar gönderim denemeleri reddedilir. SQLCipher veritabanı dosyasının kendisi hiçbir zaman eşitlenmez.',
      syncWarnTitle: 'Aynı kasayı kopyalamayın',
      syncWarnBody:
        'Başlamadan önce her cihazda kendi ayrı kasasını oluşturun; aynı veritabanı dosyasını ikinci bir cihaza kopyalamayın. Yeni cihaz eklemek veya iptal etmek için oluşturulduğunda bir kez gösterilen kurtarma anahtarınız gerekir.',
      syncPathNote:
        'Aşağıdaki komutlar kaynaktan derlenmiş <code>target/release/kapi</code> yolunu kullanır; <code>kapi</code> ikilisini <code>PATH</code> içine kurduysanız doğrudan <code>kapi</code> yazabilirsiniz.',
      syncStep1Title: 'Owner cihazda senkronu açın',
      syncStep1Body:
        'Önce cihazlar arasında kendi klasör eşitleyicinizle (Syncthing, Nextcloud, USB vb.) paylaştığınız bir klasör belirleyin. Komut parolanızı ve kurtarma anahtarınızı ister; <code>target/release/kapi serve --data-dir ~/kapi-data</code> her iki cihazda çalışırken mevcut geçmiş parça parça kuyruğa alınıp akar. Durumu <code>target/release/kapi sync status --data-dir ~/kapi-data</code> ile görebilirsiniz.',
      syncStep2Title: 'İkinci cihazı eşleştirin',
      syncStep2Body:
        'İki cihaz arasında tek satırlık mesajları kopyala-yapıştır yaparak 6 adımlı el sıkışmayı tamamlayın ve parmak izlerini iki ekranda (gözle veya ekran okuyucuyla metin olarak) karşılaştırın. Aynı sihirbaz <code>/panel</code> içindeki <strong>Senkron</strong> sayfasında da vardır; terminal uzun satırı keserse mesajı dosyaya kaydedip <code>--input DOSYA</code> verin.',
      syncHs1:
        '<strong>Owner:</strong> 10 dakikalık tek kullanımlık davet ve owner parmak izini üretir.',
      syncHs2:
        '<strong>Yeni cihaz:</strong> Daveti yapıştırın, owner’ın ekranındaki <strong>owner parmak izini</strong> yazın; istek ve kendi parmak izlerini basar.',
      syncHs3:
        '<strong>Owner:</strong> İsteği yapıştırın ve yeni cihazın ekranındaki <strong>imza parmak izini</strong> yazın; teklif basar.',
      syncHs4: '<strong>Yeni cihaz:</strong> Teklifi yapıştırın; doğrulama basar.',
      syncHs5: '<strong>Owner:</strong> Doğrulamayı yapıştırın; tamamlama mesajı basar.',
      syncHs6:
        '<strong>Yeni cihaz:</strong> Tamamlamayı yapıştırın; cihaz gruba katılır ve her iki cihazda <code>target/release/kapi serve --data-dir ~/kapi-data</code> açıkken veri akar.',
      syncMismatch:
        '<strong>Parmak izi uyuşmazlığı:</strong> İki ekrandaki parmak izleri birebir eşleşmiyorsa (yalnız görsel olarak değil, metin olarak veya ekran okuyucuyla da karşılaştırabilirsiniz) <strong>onaylamayın</strong>; <code>target/release/kapi sync reject --data-dir ~/kapi-data</code> çalıştırın.',
      syncExpiry:
        '<strong>Davet süresi:</strong> Davetler 10 dakika sonra geçersiz olur. Süre dolarsa veya eşleştirme yarıda kesilirse <code>target/release/kapi sync status --data-dir ~/kapi-data</code> ile durumu denetleyin; önceki davet hâlâ geçerliyse owner cihazda önce <code>target/release/kapi sync reject --data-dir ~/kapi-data</code> çalıştırıp ardından <code>target/release/kapi sync invite --data-dir ~/kapi-data</code> ile yeni davet üretin.',
      syncStep3Title: 'İsteğe bağlı: Sunucuya HTTPS ile gönderin',
      syncStep3Body:
        'Sunucu kasası aynı gruba eşlendikten sonra gönderim hedefini masaüstü cihazda (veya <code>/panel</code> içindeki <strong>Senkron</strong> sayfasında) tanımlayın. Grupta birden çok etkin sunucu varsa <code>--server-device CIHAZ_KIMLIGI</code> ekleyin. Sunucu yeniden başlatma sonrası kilitliyse <code>503</code> döner; gönderici sonraki turlarda otomatik olarak yeniden dener.',
      syncItem1:
        'Eşitlenenler: etkinlikler, kullanım saatleri, kaynak anlık görüntüleri, cihaz adı ve silme/temizleme kararları.',
      syncItem2:
        'Eşitlenmeyenler: parola, kurtarma anahtarı, kaynak API anahtarları, panel oturumları, ham ActivityWatch deposu ve görünüm/kapi erişim token’ı ayarları.',
      sourcesTitle: 'Kaynak Bağlama',
      sourcesIntro:
        'Ayarları panelde Kaynaklar sayfasından yapabilirsiniz. Tüm kaynaklar varsayılan olarak kapalıdır ve aynı anda yalnız bir müzik kaynağı etkin olabilir. İlk verinizi en hızlı görmek için masaüstünde yerel ActivityWatch veya hem masaüstünde hem sunucuda kaynak API anahtarı gerektirmeyen ListenBrainz ile başlayabilirsiniz.',
      sourcesTableCaption:
        'Desteklenen veri kaynakları, okudukları veriler ve gereken bilgiler',
      thSource: 'Kaynak',
      thReads: 'Ne alır',
      thNeeds: 'Ne gerekir',
      srcGroupDesktop: 'Yerel masaüstü kaynakları',
      srcGroupMusic: 'Müzik kaynakları — aynı anda en fazla bir tane',
      srcGroupMedia: 'Medya ve okuma',
      srcGroupEnrich: 'İsteğe bağlı zenginleştirme',
      srcAwReads: 'Pencere, AFK ve tarayıcı etkinliği',
      srcAwNeeds:
        'Aynı makinede çalışan ActivityWatch (varsayılan <code>http://127.0.0.1:5600</code>); site süreleri için <code>aw-watcher-web</code>',
      srcSpReads: 'Görevler ve günlük çalışma kayıtları',
      srcSpNeeds:
        'Yerel REST API’si açık Super Productivity masaüstü uygulaması (varsayılan <code>http://127.0.0.1:3876</code>) ve kaynak API anahtarı/token’ı',
      srcLfmReads: 'Dinleme geçmişi, şu an çalan',
      srcLfmNeeds:
        'Last.fm kullanıcı adı ve kaynak API anahtarı (<code>last.fm/api/account/create</code>); Aralık 2026’dan beri Last.fm API’si Pro üyelik ister (ücretsiz seçenek: ListenBrainz)',
      srcLbReads: 'Herkese açık dinleme geçmişi',
      srcLbNeeds: 'ListenBrainz kullanıcı adı ve User-Agent için iletişim adresi; anahtar gerekmez',
      srcMalojaReads: 'Maloja sunucunuzdaki scrobble’lar',
      srcMalojaNeeds: 'Sunucu adresi; sunucunuz istiyorsa kaynak API anahtarı',
      srcKoitoReads: 'Koito sunucunuzdaki scrobble’lar ve şu an çalan',
      srcKoitoNeeds: 'Sunucu adresi; giriş kapısı açıksa kaynak API anahtarı',
      srcIntakeName: 'Scrobble alma',
      srcIntakeReads: 'İstemcilerin gönderdiği dinlemeler (ListenBrainz protokolü)',
      srcIntakeNeeds: '<code>scrobble.write</code> yetkili bir kapi erişim token’ı',
      srcTraktReads: 'İzleme geçmişi ve puanlar',
      srcTraktNeeds: 'Trakt uygulama Client ID’si; cihaz koduyla yetkilendirilir',
      srcSteamReads: 'Kütüphane, oynama süresi, şu anki oyun, başarımlar',
      srcSteamNeeds: 'Steam Web kaynak API anahtarı ve SteamID64',
      srcHcReads: 'Kitaplar ve okuma durumu',
      srcHcNeeds: 'Hardcover kaynak API anahtarı/token’ı',
      srcMediaName: 'Medya zenginleştirme',
      srcMediaNeeds:
        'İsteğe bağlı: TMDB kaynak okuma token’ı; iletişim adresli MusicBrainz User-Agent’ı; kapak yedeği için Last.fm kaynak API anahtarı',
      srcMediaReads: 'Afişler, kapaklar, metadata',
      verifyTitle: 'Kurulumun çalıştığını doğrulayın',
      verify1: 'Kasa <code>/panel</code> içinde açık (kilitsiz) durumda görünür.',
      verify2: 'Seçtiğiniz kaynak etkin olarak listelenir ve hata mesajı göstermez.',
      verify3: 'İlk senkron/tarama turu tamamlanır.',
      verify4:
        '<code>/app</code> ekranında ilgili kategoride ilk kayıtlarınız görünür (ilk kaynak taramasını bitirene kadar boş genel bakış normaldir).',
      apiTitle: 'Görünümler ve API Token’ları',
      apiIntro:
        'Her kapi erişim token’ı bir görünüme bağlıdır; yanıtlar o görünümün izin verdiği olay türleri ve “şu an” alanlarıyla sınırlı döner. Kullanılabilir yetkiler: <code>read</code>, <code>control</code>, <code>admin</code> ve <code>scrobble.write</code>.',
      apiOwnerNote:
        'Aşağıdaki CLI komutu <strong>owner</strong> görünümüne bağlı bir kapi erişim token’ı üretir (kişisel ve yerel betikler için tam okuma erişimi):',
      apiScopedTitle: 'Kısıtlı görünüm örneği: “Kişisel Site (1/4)”',
      apiScopedBody:
        'Tanıtım sayfasındaki kısıtlı görünümü oluşturmak için <code>/panel</code> içinde <strong>Görünümler</strong> sayfasını açıp yalnız <code>listening</code> izni veren yeni bir görünüm oluşturun. Ardından <strong>Token’lar</strong> sayfasından bu görünüme bağlı bir <code>read</code> kapi erişim token’ı üretin; böylece <code>/v1/now</code> yanıtında <code>watching</code>, <code>app</code> ve <code>game</code> alanları <code>null</code> döner.',
      apiPublic:
        'Ayrıca kişisel siteler ve widget’lar için <code>/public/*</code> uçları bulunur; bunlar varsayılan olarak kapalıdır, ancak etkinleştirildiğinde <strong>tokensız olarak herkese açık okunabilir</strong> (açmadan önce izin verilen alanları mutlaka gözden geçirin). Origin izin listesi (<code>KAPI_PUBLIC_CORS_ORIGINS</code> / <code>--public-cors-origin</code>) yalnız hangi web sitelerinin tarayıcıdan CORS ile istek yapabileceğini belirler; bir kimlik doğrulama sınırı değildir. Uç sözleşmesi <a href="https://github.com/BnSirius/kapi/blob/main/docs/API-SOZLESMESI.md" target="_blank" rel="noopener noreferrer">docs/API-SOZLESMESI.md</a> dosyasında, OpenAPI şeması ise <a href="https://github.com/BnSirius/kapi/blob/main/spec/openapi/kapi.json" target="_blank" rel="noopener noreferrer">spec/openapi/kapi.json</a> altındadır.',
      secTitle: 'Güvenlik, Kurtarma Anahtarı ve Güncellemeler',
      calloutTitle: 'Kurtarma anahtarını güvenli bir yerde saklayın',
      calloutBody:
        'Kasa SQLCipher ile diskte şifrelenir. Kurtarma anahtarı oluşturulduğunda bir kez gösterilir; üç kayıp senaryosu aşağıda ayrılmıştır:',
      secCasePassword:
        '<strong>Parolayı değiştirmek isterseniz (mevcut parolanızı biliyorken):</strong> <code>target/release/kapi password --data-dir ~/kapi-data</code> veya <code>/panel</code> → <strong>Hesap</strong> üzerinden güncelleyebilirsiniz. Parolanızı unutursanız kurtarma anahtarı veriye giden tek anahtar sarımını korur; parola değişimi mevcut parola olmadan yapılamaz.',
      secCaseRecovery:
        '<strong>Kurtarma anahtarını kaybederseniz (kasayı hâlâ parolanızla açabiliyorken):</strong> Yeni bir kurtarma anahtarı üretip kaydedin (<code>target/release/kapi recovery-key rotate --data-dir ~/kapi-data</code> veya <code>/panel</code> → <strong>Hesap</strong>).',
      secCaseBoth:
        '<strong>Hem parolayı hem kurtarma anahtarını kaybederseniz:</strong> Kasa verileri kurtarılamaz.',
      secList1:
        '<strong>Sürüm denetimi:</strong> kapi günde yaklaşık bir kez GitHub sürümünden imzalı küçük bir <code>latest.json</code> dosyası indirip imzayı doğrular; kasa verisi, hesap veya cihaz kimliği göndermez ve kendiliğinden kurulum yapmaz. Panelden ya da veri dizinindeki <code>update.json</code> içinde <code>"enabled": false</code> ayarlayarak kapatabilirsiniz.',
      secList2:
        '<strong>Gizlilik sınırları:</strong> Kaynak API anahtarları ve kapi erişim token’ları kasada şifreli tutulur; düz yapılandırma dosyalarına veya loglara yazılmaz. Sunucu varsayılan olarak yalnız <code>127.0.0.1</code> adresini dinler.',
      secList3:
        '<strong>Güvenlik bildirimi:</strong> Bir zafiyet bulursanız lütfen <a href="https://github.com/BnSirius/kapi/blob/main/SECURITY.md" target="_blank" rel="noopener noreferrer">SECURITY.md</a> üzerinden gizli olarak bildirin.',
      copy: 'Kopyala',
      copied: 'Kopyalandı',
      copyFailed: 'Kopyalanamadı',
      copyAria: 'Kodu kopyala',
      copyAriaClone: 'Depo klonlama komutunu kopyala',
      copyAriaVendor: 'Bağımlılık yerelleştirme komutunu kopyala',
      copyAriaDeskBuild: 'Derleme ve ilk çalıştırma komutlarını kopyala',
      copyAriaDeskAutostart: 'Otomatik başlatma komutlarını kopyala',
      copyAriaDeskEnroll: 'Secret Service cihaz kaydı komutunu kopyala',
      copyAriaDockerEnv: 'Ortam dosyası hazırlama komutunu kopyala',
      copyAriaDockerUp: 'Docker sunucu başlatma komutunu kopyala',
      copyAriaDockerCode: 'Docker kurulum kodu komutunu kopyala',
      copyAriaSyncEnable: 'Senkron açma komutunu kopyala',
      copyAriaSyncHs1: 'Owner davet komutunu kopyala',
      copyAriaSyncHs2: 'Yeni cihaz katılım komutunu kopyala',
      copyAriaSyncHs3: 'Owner onay komutunu kopyala',
      copyAriaSyncHs4: 'Yeni cihaz doğrulama komutunu kopyala',
      copyAriaSyncHs5: 'Owner tamamlama komutunu kopyala',
      copyAriaSyncHs6: 'Yeni cihaz bitirme komutunu kopyala',
      copyAriaSyncPush: 'HTTPS gönderim hedefi komutunu kopyala',
      copyAriaTokenDemo: 'Örnek API token ve istek komutlarını kopyala',
      copyStatus: 'Kod panoya kopyalandı.',
      copyError: 'Kopyalanamadı. Kodu seçip Ctrl+C tuşlarına basın veya cihazınızın Kopyala komutunu kullanın.',
      footerCopy: 'kapi · <a href="https://bnsirius.com" target="_blank" rel="noopener noreferrer">BnSirius</a> · AGPL-3.0-or-later',
      footerHome: 'Ana sayfa',
      footerGuide: 'Rehber',
      footerSecurity: 'Güvenlik',
      footerLicense: 'Lisans'
    },
    en: {
      docTitle: 'kapi: Installation and Usage Guide',
      docDescription:
        'kapi (0.9.0-rc.1) guide for Linux desktop, Docker + Caddy server setup, encrypted device sync, connecting sources, view-bound API tokens, and security.',
      skip: 'Skip to content',
      navLabel: 'Primary navigation',
      langLabel: 'Language selection',
      menuLabel: 'Toggle navigation menu',
      tocLabel: 'Guide table of contents',
      footerNavLabel: 'Footer links',
      navFeatures: 'What it does',
      navScreens: 'Screens',
      navPrivacy: 'Privacy',
      navGuide: 'Guide',
      tocTitle: 'Contents',
      tocQuickStart: 'Vendor dependencies',
      tocDesktop: 'Desktop setup',
      tocDocker: 'Server (Docker + Caddy)',
      tocSync: 'Device sync',
      tocSources: 'Connecting sources',
      tocApi: 'Views and API',
      tocSecurity: 'Security and updates',
      backToToc: '↑ Contents',
      pageTitle: 'kapi Installation and Usage Guide',
      pageLead:
        '<code>kapi</code> is a release candidate (<code>0.9.0-rc.1</code>) and Linux-only for now. There are no prebuilt binaries yet; you build from source or with Docker.',
      pathsLabel: 'Choose a setup path',
      pathDesktopTitle: 'Desktop (Linux)',
      pathDesktopDesc:
        'Local vault with ActivityWatch and Super Productivity on your machine.',
      pathDockerTitle: 'Server (Docker + Caddy)',
      pathDockerDesc:
        'Remote HTTPS panel with automatic certificates and cloud sources.',
      pathSyncTitle: 'Device sync',
      pathSyncDesc:
        'Sync devices via an encrypted folder or HTTPS push to your server.',
      pathsPrereq:
        'First time building from source? Complete the 1-minute <a href="#quick-start">vendor dependencies (<code>vendor/</code>)</a> step first.',
      qsTitle: 'First Step: Vendor Dependencies (<code>vendor/</code>)',
      qsBody1:
        'Desktop setup and building Docker from source use the <code>vendor/</code> directory at the repository root. You need these tools on the machine where you prepare <code>vendor/</code>:',
      qsReq1: '<code>git</code> (to clone the repository)',
      qsReq2:
        'Rust toolchain (<code>1.100.0</code>; picked up automatically by <code>rustup</code> via <code>rust-toolchain.toml</code>)',
      qsReq3:
        '<code>cargo</code> (to prepare <code>vendor/</code> for both Desktop and source-built Docker)',
      qsCloneIntro:
        'Clone the repository, or switch to the repository root if you already cloned it.',
      qsPrepare:
        'Run the command below at the repository root to download dependencies from <code>Cargo.lock</code>. Skip it if you already prepared <code>vendor/</code> for this release.',
      qsVerify:
        '<strong>Verification and recovery:</strong> When the command succeeds, <code>vendor/</code> exists at the repository root. If the download is interrupted, temporary <code>.vendor.*</code> folders are cleaned up automatically and you can safely re-run the same command.',
      qsBody2:
        'Continue with setup: <a href="#desktop">Desktop</a> · <a href="#docker">Docker</a>',
      deskTitle: 'Desktop Setup (Linux)',
      deskIntro:
        'The vault lives on your machine, and local sources such as ActivityWatch and Super Productivity are collected directly there.',
      deskReqTitle: 'Requirements',
      deskReq1:
        'Linux, the Rust toolchain pinned in <code>rust-toolchain.toml</code> (<code>1.100.0</code>; <code>rustup</code> picks it up automatically), and <code>git</code>.',
      deskReq2:
        'A C compiler, <code>make</code>, and <code>perl</code> (SQLCipher and OpenSSL are compiled from source and linked into the binary).',
      deskReq3:
        'A StatusNotifier host for the system tray (KDE, waybar tray module, GNOME AppIndicator extension, etc.).',
      deskReq4:
        'Optional: <code>secret-tool</code> (libsecret) if you want to unlock the vault with a device key stored in the Secret Service.',
      deskReq5:
        'Optional: WebKitGTK 4.1, GTK 3, and libsoup 3 development packages for the Tauri 2 desktop window in <code>shell/tauri</code>.',
      deskBuildTitle: 'Build and first run',
      deskVendor:
        'Before building, <a href="#quick-start">vendor the dependencies</a> and continue from the repository root.',
      deskRecovery:
        '<code>init</code> prints the recovery key, which is shown once when created. Save it in your password manager or on paper. If you lose both your password and recovery key, the vault data cannot be recovered.',
      deskPanelNote:
        '<code>init</code> creates a new vault, asks for a password, and prints the recovery key (shown once when created). <code>serve</code> starts locked; open <a href="http://127.0.0.1:8765/panel">http://127.0.0.1:8765/panel</a> and enter your password to unlock it.',
      deskNextStep:
        'Once <code>/panel</code> is unlocked, turn on your first source in <a href="#sources">Sources (Kaynaklar)</a> (for example, local ActivityWatch or keyless ListenBrainz) and open <a href="http://127.0.0.1:8765/app">http://127.0.0.1:8765/app</a> to see your first summary.',
      deskAutostartTitle: 'Start with your session',
      deskAutostartNote:
        '<code>autostart enable</code> writes a systemd user unit (<code>kapi.service</code>, template in <code>packaging/systemd/</code>).',
      deskEnrollTitle: 'Optional: Device unlock with Secret Service',
      deskEnrollNote:
        'If you want to unlock the vault at session startup via the Secret Service without typing your password, run this command first:',
      dockerTitle: 'Server Setup (Docker + Caddy)',
      dockerIntro:
        'Caddy provides automatic HTTPS. This setup builds from source.',
      dockerReqTitle: 'Requirements',
      dockerReq1: 'Docker Engine and Docker Compose v2',
      dockerReq2: 'A domain pointing at the server',
      dockerReq3: 'Ports 80 and 443 open (for automatic HTTPS)',
      dockerReq4:
        '<code>vendor/</code> prepared from the <a href="#quick-start">vendor dependencies</a> step',
      dockerEnvTitle: 'Prepare the environment file',
      dockerEnvIntro:
        'From the repository root, switch to <code>deploy/docker</code> and create <code>.env</code> from the example file if it does not exist.',
      dockerEdit:
        '<strong>Before starting</strong>, replace <code>KAPI_DOMAIN</code> and <code>ACME_EMAIL</code> in <code>.env</code> with your own domain and email address, then save the file.',
      dockerStartTitle: 'Start the server',
      dockerRecovery:
        'The panel prints the recovery key, which is shown once when created. Save it in your password manager or on paper. If you lose both your password and recovery key, the vault data cannot be recovered.',
      dockerCodeTitle: 'Get the setup code',
      dockerAfter:
        '<code>setup-code</code> prints the one-time code for the initial setup screen. Open <code>https://KAPI_DOMAIN/panel</code> with your domain in place of <code>KAPI_DOMAIN</code>, enter the code, and create your vault.',
      dockerCodeTroubleshoot:
        'If <code>setup-code</code> says there is no pending setup, either a vault already exists or the server was not started with <code>KAPI_SETUP=1</code> and the matching <code>--data-dir</code>; check <code>docker compose logs kapi</code> to confirm. If the code is exhausted after wrong attempts, run <code>docker compose restart kapi</code> to generate a new one (you can also read the initial code once in the logs).',
      dockerNextStep:
        'The server starts locked after setup and after every restart; unlock it in <code>/panel</code> (or with <code>docker compose exec kapi kapi unlock --data-dir /data</code>), connect a cloud source in <a href="#sources">Sources (Kaynaklar)</a>, and open <code>https://KAPI_DOMAIN/app</code>.',
      syncTitle: 'Sync Between Devices',
      syncBody1:
        'Sync is off by default. Two transports are supported: a shared folder (Syncthing, Nextcloud, or a USB stick) or pushing encrypted packets over HTTPS to your own server running with <code>--role server</code>.',
      syncBody2:
        'The shared folder or server in between is treated as untrusted storage. Packets are encrypted with <code>XChaCha20-Poly1305</code> and signed with each device’s <code>Ed25519</code> key, so tampering and replays are rejected. The SQLCipher database file itself is never synced.',
      syncWarnTitle: 'Do not copy the vault file',
      syncWarnBody:
        'Create a separate vault on each device before starting; never copy the same database file to a second device. Your recovery key (shown once when created) is required to add or revoke devices.',
      syncPathNote:
        'The commands below use the source-built <code>target/release/kapi</code> path; if you installed <code>kapi</code> into your <code>PATH</code>, you can invoke <code>kapi</code> directly.',
      syncStep1Title: 'Enable sync on the owner device',
      syncStep1Body:
        'First pick a folder synced between your devices by your own folder sync tool (Syncthing, Nextcloud, USB, etc.). The command prompts for your password and recovery key; existing history is exported in batches while <code>target/release/kapi serve --data-dir ~/kapi-data</code> runs on both devices. Check progress with <code>target/release/kapi sync status --data-dir ~/kapi-data</code>.',
      syncStep2Title: 'Pair a second device',
      syncStep2Body:
        'Complete the 6-step copy-paste handshake between the two devices while comparing fingerprints on both screens (visually or textually with a screen reader). The same wizard is available under <strong>Sync (Senkron)</strong> in <code>/panel</code>; if your terminal truncates long lines, save the message to a file and pass <code>--input FILE</code>.',
      syncHs1:
        '<strong>Owner:</strong> Prints a 10-minute one-time invite and the owner fingerprint.',
      syncHs2:
        '<strong>New device:</strong> Paste the invite and type the <strong>owner fingerprint</strong> from the owner’s screen; prints a join request and its own fingerprints.',
      syncHs3:
        '<strong>Owner:</strong> Paste the request and type the new device’s <strong>signing fingerprint</strong>; prints an offer.',
      syncHs4: '<strong>New device:</strong> Paste the offer; prints a confirmation.',
      syncHs5: '<strong>Owner:</strong> Paste the confirmation; prints a completion message.',
      syncHs6:
        '<strong>New device:</strong> Paste the completion message; the device joins the group and packets flow while <code>target/release/kapi serve --data-dir ~/kapi-data</code> runs on both devices.',
      syncMismatch:
        '<strong>Fingerprint mismatch:</strong> If the fingerprints do not match on both screens (you can also compare textually or with a screen reader, not only visually), do <strong>not</strong> approve — run <code>target/release/kapi sync reject --data-dir ~/kapi-data</code>.',
      syncExpiry:
        '<strong>Invite expiry:</strong> Invites expire after 10 minutes. If an invite expires or pairing is interrupted, check <code>target/release/kapi sync status --data-dir ~/kapi-data</code>; if a previous invite is still active, run <code>target/release/kapi sync reject --data-dir ~/kapi-data</code> on the owner device first, then generate a fresh invite with <code>target/release/kapi sync invite --data-dir ~/kapi-data</code>.',
      syncStep3Title: 'Optional: Push to your server over HTTPS',
      syncStep3Body:
        'Once your server vault is paired into the same group, set the push target on your desktop device (or under <strong>Sync (Senkron)</strong> in <code>/panel</code>). If the group has multiple active servers, also pass <code>--server-device DEVICE_ID</code>. If the server is locked after a restart, it returns <code>503</code> and the sender retries automatically.',
      syncItem1:
        'Synced: events, usage hours, source snapshots, device name, and privacy/delete decisions.',
      syncItem2:
        'Never synced: password, recovery key, source API keys, panel sessions, raw ActivityWatch store, and view/kapi access token settings.',
      sourcesTitle: 'Connecting Sources',
      sourcesIntro:
        'Configure sources in the panel under Sources (Kaynaklar). All sources are off by default, and only one music source can be active at a time. For the fastest path to your first data, start with local ActivityWatch on desktop, or keyless ListenBrainz (public music history) on either desktop or server.',
      sourcesTableCaption:
        'Supported data sources, what they read, and what you need',
      thSource: 'Source',
      thReads: 'What it reads',
      thNeeds: 'What you need',
      srcGroupDesktop: 'Local desktop sources',
      srcGroupMusic: 'Music sources — at most one active',
      srcGroupMedia: 'Media & reading',
      srcGroupEnrich: 'Optional enrichment',
      srcAwReads: 'Window, AFK, and browser activity',
      srcAwNeeds:
        'ActivityWatch running on the same machine (default <code>http://127.0.0.1:5600</code>); <code>aw-watcher-web</code> for site durations',
      srcSpReads: 'Tasks and daily work records',
      srcSpNeeds:
        'Super Productivity desktop app with its local REST API enabled (default <code>http://127.0.0.1:3876</code>) and its source API key/token',
      srcLfmReads: 'Listening history, now playing',
      srcLfmNeeds:
        'Last.fm username and a source API key (<code>last.fm/api/account/create</code>); since December 2026 the Last.fm API requires a Pro subscription (ListenBrainz is the free alternative)',
      srcLbReads: 'Public listening history',
      srcLbNeeds: 'ListenBrainz username and a contact address for the User-Agent; no key required',
      srcMalojaReads: 'Scrobbles from your Maloja server',
      srcMalojaNeeds: 'Server address; source API key only if your server requires one',
      srcKoitoReads: 'Scrobbles and now playing from your Koito server',
      srcKoitoNeeds: 'Server address; source API key if the login gate is enabled',
      srcIntakeName: 'Scrobble intake',
      srcIntakeReads: 'Listens pushed by clients (ListenBrainz protocol)',
      srcIntakeNeeds: 'A kapi access token with the <code>scrobble.write</code> scope',
      srcTraktReads: 'Watch history and ratings',
      srcTraktNeeds: 'A Trakt application Client ID; authorized with a device code',
      srcSteamReads: 'Library, playtime, current game, achievements',
      srcSteamNeeds: 'Steam Web source API key and your SteamID64',
      srcHcReads: 'Books and reading status',
      srcHcNeeds: 'Hardcover source API key/token',
      srcMediaName: 'Media enrichment',
      srcMediaReads: 'Posters, covers, metadata',
      srcMediaNeeds:
        'Optional: TMDB source read token; a MusicBrainz User-Agent with a contact address; Last.fm source API key for cover fallback',
      verifyTitle: 'Verify your setup works',
      verify1: 'The vault shows unlocked in <code>/panel</code>.',
      verify2: 'Your chosen source shows enabled with no error.',
      verify3: 'A first sync/poll completes.',
      verify4:
        '<code>/app</code> shows your first entries in that category (an empty overview is normal until the first source finishes polling).',
      apiTitle: 'Views and API Tokens',
      apiIntro:
        'Every kapi access token is bound to a view that filters which event types and “now” slots it can see. Available scopes are <code>read</code>, <code>control</code>, <code>admin</code>, and <code>scrobble.write</code>.',
      apiOwnerNote:
        'The CLI command below creates a kapi access token bound to the <strong>owner</strong> view (full read access for personal/local scripts):',
      apiScopedTitle: 'Scoped view example: “Personal Site (1/4)”',
      apiScopedBody:
        'To reproduce the landing page’s scoped view, open <strong>Views (Görünümler)</strong> in <code>/panel</code> to create a view allowing only <code>listening</code>. Then open <strong>Tokens (Token’lar)</strong> to create a <code>read</code> kapi access token bound to that view so <code>/v1/now</code> returns <code>null</code> for <code>watching</code>, <code>app</code>, and <code>game</code>.',
      apiPublic:
        'There are also <code>/public/*</code> endpoints for personal sites and widgets; they are off by default, and once enabled they are <strong>publicly readable without a token</strong> (review allowed fields before enabling). The origin allowlist (<code>KAPI_PUBLIC_CORS_ORIGINS</code> / <code>--public-cors-origin</code>) only controls which browser websites can fetch them via CORS — it is not an authentication boundary. The endpoint contract is in <a href="https://github.com/BnSirius/kapi/blob/main/docs/API-SOZLESMESI.md" target="_blank" rel="noopener noreferrer">docs/API-SOZLESMESI.md</a> (TR) and the OpenAPI schema is in <a href="https://github.com/BnSirius/kapi/blob/main/spec/openapi/kapi.json" target="_blank" rel="noopener noreferrer">spec/openapi/kapi.json</a>.',
      secTitle: 'Security, Recovery Key, and Updates',
      calloutTitle: 'Keep the recovery key somewhere safe',
      calloutBody:
        'The vault is encrypted on disk with SQLCipher. Your recovery key is shown once when created; the three loss cases are handled separately:',
      secCasePassword:
        '<strong>To change your password (while you know your current password):</strong> Use <code>target/release/kapi password --data-dir ~/kapi-data</code> or <code>/panel</code> → <strong>Account (Hesap)</strong>. If you forget your password, your recovery key protects the only alternate key wrap; password change cannot be run without the current password.',
      secCaseRecovery:
        '<strong>Lost recovery key (while still able to unlock with your password):</strong> Rotate and save a new recovery key with <code>target/release/kapi recovery-key rotate --data-dir ~/kapi-data</code> or <code>/panel</code> → <strong>Account (Hesap)</strong>.',
      secCaseBoth:
        '<strong>Lost BOTH password and recovery key:</strong> Vault data cannot be recovered.',
      secList1:
        '<strong>Release check:</strong> about once a day, kapi fetches a small signed file (<code>latest.json</code>) from this repository’s GitHub release and verifies the signature; no vault data, account, or device identifier is sent, and nothing is installed automatically. You can turn it off in the panel or by setting <code>"enabled": false</code> in <code>update.json</code> inside your data directory.',
      secList2:
        '<strong>Privacy boundaries:</strong> Source API keys and kapi access tokens are stored encrypted in the vault, never written to plain configuration files or logs. The server listens on <code>127.0.0.1</code> by default.',
      secList3:
        '<strong>Vulnerability reporting:</strong> if you find a security issue, please report it privately via <a href="https://github.com/BnSirius/kapi/blob/main/SECURITY.md" target="_blank" rel="noopener noreferrer">SECURITY.md</a>.',
      copy: 'Copy',
      copied: 'Copied',
      copyFailed: 'Copy failed',
      copyAria: 'Copy code',
      copyAriaClone: 'Copy clone command',
      copyAriaVendor: 'Copy vendor dependencies command',
      copyAriaDeskBuild: 'Copy build and first run commands',
      copyAriaDeskAutostart: 'Copy autostart enable commands',
      copyAriaDeskEnroll: 'Copy Secret Service device enroll command',
      copyAriaDockerEnv: 'Copy environment file command',
      copyAriaDockerUp: 'Copy Docker start command',
      copyAriaDockerCode: 'Copy Docker setup-code command',
      copyAriaSyncEnable: 'Copy sync enable command',
      copyAriaSyncHs1: 'Copy owner invite command',
      copyAriaSyncHs2: 'Copy new device join command',
      copyAriaSyncHs3: 'Copy owner approve command',
      copyAriaSyncHs4: 'Copy new device join-confirm command',
      copyAriaSyncHs5: 'Copy owner finalize command',
      copyAriaSyncHs6: 'Copy new device join-finish command',
      copyAriaSyncPush: 'Copy HTTPS push-target command',
      copyAriaTokenDemo: 'Copy example API token and curl commands',
      copyStatus: 'Code copied to clipboard.',
      copyError: 'Copy failed. Select the code and press Ctrl+C or use your device’s Copy command.',
      footerCopy: 'kapi · <a href="https://bnsirius.com" target="_blank" rel="noopener noreferrer">BnSirius</a> · AGPL-3.0-or-later',
      footerHome: 'Home',
      footerGuide: 'Guide',
      footerSecurity: 'Security',
      footerLicense: 'License'
    }
  };

  let currentLang = 'tr';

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

  function applyLanguage(lang) {
    currentLang = lang === 'en' ? 'en' : 'tr';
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

    document.querySelectorAll('[data-i18n-html]').forEach((el) => {
      const key = el.getAttribute('data-i18n-html');
      if (key && Object.prototype.hasOwnProperty.call(dict, key)) {
        el.innerHTML = dict[key];
      }
    });

    document.querySelectorAll('[data-i18n-aria]').forEach((el) => {
      const key = el.getAttribute('data-i18n-aria');
      if (key && Object.prototype.hasOwnProperty.call(dict, key)) {
        el.setAttribute('aria-label', dict[key]);
      }
    });

    document.querySelectorAll('.copy-btn').forEach((btn) => {
      const ariaKey = btn.getAttribute('data-i18n-aria');
      btn.setAttribute(
        'aria-label',
        ariaKey && Object.prototype.hasOwnProperty.call(dict, ariaKey) ? dict[ariaKey] : dict.copyAria
      );
      const label = btn.querySelector('.copy-label');
      if (!label) {
        return;
      }
      if (btn.dataset.copyState === 'copied') {
        label.textContent = dict.copied;
      } else if (btn.dataset.copyState === 'error') {
        label.textContent = dict.copyFailed;
      }
    });

    document.querySelectorAll('.copy-error').forEach((errEl) => {
      errEl.textContent = dict.copyError;
    });

    document.querySelectorAll('.lang-toggle [data-lang]').forEach((btn) => {
      const isMatch = btn.getAttribute('data-lang') === currentLang;
      btn.classList.toggle('is-active', isMatch);
      btn.setAttribute('aria-pressed', isMatch ? 'true' : 'false');
    });
  }

  function initLanguageToggle() {
    applyLanguage(getSavedLang());

    document.querySelectorAll('.lang-toggle [data-lang]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const targetLang = btn.getAttribute('data-lang');
        if (targetLang === 'tr' || targetLang === 'en') {
          saveLang(targetLang);
          applyLanguage(targetLang);
        }
      });
    });
  }

  async function copyText(text) {
    if (navigator.clipboard && typeof navigator.clipboard.writeText === 'function') {
      try {
        await navigator.clipboard.writeText(text);
        return;
      } catch (_) {
        // Fall back to execCommand when Clipboard API rejects.
      }
    }

    const area = document.createElement('textarea');
    area.value = text;
    area.setAttribute('readonly', '');
    area.style.position = 'fixed';
    area.style.top = '0';
    area.style.left = '-9999px';
    area.style.opacity = '0';
    document.body.appendChild(area);
    area.select();
    let ok = false;
    try {
      ok = document.execCommand('copy');
    } finally {
      document.body.removeChild(area);
    }
    if (!ok) {
      throw new Error('Clipboard copy failed');
    }
  }

  function selectElementText(el) {
    if (typeof window.getSelection !== 'function' || typeof document.createRange !== 'function') {
      return;
    }
    const selection = window.getSelection();
    if (!selection) {
      return;
    }
    const range = document.createRange();
    range.selectNodeContents(el);
    selection.removeAllRanges();
    selection.addRange(range);
  }

  function clearContainerError(container) {
    const scope = container.classList.contains('sync-cmd-row')
      ? container.parentElement
      : container;
    const existing = scope ? scope.querySelector('.copy-error') : null;
    if (existing) {
      existing.remove();
    }
  }

  function showContainerError(container, message) {
    const isRow = container.classList.contains('sync-cmd-row');
    const scope = isRow ? container.parentElement : container;
    if (!scope) {
      return;
    }
    let errEl = scope.querySelector('.copy-error');
    if (!errEl) {
      errEl = document.createElement('p');
      errEl.className = 'copy-error';
      if (isRow) {
        container.after(errEl);
      } else {
        const pre = container.querySelector('pre');
        if (pre) {
          pre.before(errEl);
        } else {
          container.appendChild(errEl);
        }
      }
    }
    errEl.textContent = message;
  }

  function initCopyButtons() {
    const statusRegion = document.getElementById('copy-status');
    let statusTimer = null;

    function announce(message) {
      if (!statusRegion) {
        return;
      }
      if (statusTimer !== null) {
        window.clearTimeout(statusTimer);
        statusTimer = null;
      }
      statusRegion.textContent = '';
      statusTimer = window.setTimeout(() => {
        statusRegion.textContent = message;
        statusTimer = null;
      }, 10);
    }

    document.querySelectorAll('.code-block .copy-btn, .sync-cmd-row .copy-btn').forEach((btn) => {
      let resetTimer = null;
      let isCopying = false;

      btn.addEventListener('click', async () => {
        if (isCopying) {
          return;
        }
        const container = btn.closest('.code-block, .sync-cmd-row');
        const code = container ? container.querySelector('code') : null;
        if (!container || !code) {
          return;
        }

        isCopying = true;
        btn.setAttribute('aria-busy', 'true');

        if (resetTimer !== null) {
          window.clearTimeout(resetTimer);
          resetTimer = null;
        }

        let succeeded = false;
        try {
          await copyText(code.textContent || '');
          succeeded = true;
        } catch (_) {
          succeeded = false;
        } finally {
          isCopying = false;
          btn.removeAttribute('aria-busy');
        }

        const dict = TRANSLATIONS[currentLang];
        const label = btn.querySelector('.copy-label');

        if (!succeeded) {
          selectElementText(code);
          showContainerError(container, dict.copyError);
          btn.dataset.copyState = 'error';
          btn.classList.remove('is-copied');
          btn.classList.add('is-error');
          if (label) {
            label.textContent = dict.copyFailed;
          }
          announce(dict.copyError);

          resetTimer = window.setTimeout(() => {
            btn.dataset.copyState = 'idle';
            btn.classList.remove('is-error');
            if (label) {
              label.textContent = TRANSLATIONS[currentLang].copy;
            }
            resetTimer = null;
          }, 2200);
          return;
        }

        clearContainerError(container);
        btn.dataset.copyState = 'copied';
        btn.classList.remove('is-error');
        btn.classList.add('is-copied');
        if (label) {
          label.textContent = dict.copied;
        }
        announce(dict.copyStatus);

        resetTimer = window.setTimeout(() => {
          btn.dataset.copyState = 'idle';
          btn.classList.remove('is-copied');
          if (label) {
            label.textContent = TRANSLATIONS[currentLang].copy;
          }
          resetTimer = null;
        }, 1800);
      });
    });
  }

  function initScrollSpy() {
    const tocLinks = Array.from(document.querySelectorAll('.guide-toc a[href^="#"]'));
    if (tocLinks.length === 0) {
      return;
    }

    const sections = tocLinks
      .map((link) => {
        const id = link.getAttribute('href').slice(1);
        return document.getElementById(id);
      })
      .filter(Boolean);

    if (sections.length === 0) {
      return;
    }

    function setActive(id) {
      tocLinks.forEach((link) => {
        const matches = link.getAttribute('href') === `#${id}`;
        link.classList.toggle('is-active', matches);
        if (matches) {
          link.setAttribute('aria-current', 'location');
        } else {
          link.removeAttribute('aria-current');
        }
      });
    }

    tocLinks.forEach((link) => {
      link.addEventListener('click', () => {
        const id = link.getAttribute('href').slice(1);
        setActive(id);
      });
    });

    if (window.location.hash) {
      const hashId = window.location.hash.slice(1);
      if (sections.some((section) => section.id === hashId)) {
        setActive(hashId);
      } else {
        setActive(sections[0].id);
      }
    } else {
      setActive(sections[0].id);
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

        const firstVisible = sections.find((section) => visibleIds.has(section.id));
        if (firstVisible) {
          setActive(firstVisible.id);
        }
      },
      {
        rootMargin: '-88px 0px -55% 0px',
        threshold: 0
      }
    );

    sections.forEach((section) => observer.observe(section));
  }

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
        const firstFocusable = nav.querySelector('a, button, [tabindex]:not([tabindex="-1"])');
        if (firstFocusable) {
          firstFocusable.focus();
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
        event.preventDefault();
        setOpen(false);
        navBtn.focus();
      }
    });
  }

  function initMobileToc() {
    const details = document.querySelector('.guide-toc-details');
    const summary = details ? details.querySelector('.toc-summary') : null;
    if (!details || !summary) {
      return;
    }

    const mq =
      typeof window.matchMedia === 'function'
        ? window.matchMedia('(max-width: 720px)')
        : null;
    const isMobile = () => Boolean(mq && mq.matches);

    function syncViewport() {
      if (isMobile()) {
        details.open = false;
        summary.removeAttribute('tabindex');
        summary.removeAttribute('aria-disabled');
      } else {
        details.open = true;
        summary.setAttribute('tabindex', '-1');
        summary.setAttribute('aria-disabled', 'true');
      }
    }

    syncViewport();

    summary.addEventListener('click', (event) => {
      if (!isMobile()) {
        event.preventDefault();
        details.open = true;
      }
    });

    details.addEventListener('toggle', () => {
      if (!isMobile() && !details.open) {
        details.open = true;
      }
    });

    if (mq && typeof mq.addEventListener === 'function') {
      mq.addEventListener('change', syncViewport);
    } else if (mq && typeof mq.addListener === 'function') {
      mq.addListener(syncViewport);
    }

    details.querySelectorAll('.toc-link').forEach((link) => {
      link.addEventListener('click', () => {
        if (isMobile()) {
          details.open = false;
        }
      });
    });
  }

  initMobileNav();
  initLanguageToggle();
  initCopyButtons();
  initScrollSpy();
  initMobileToc();
})();
