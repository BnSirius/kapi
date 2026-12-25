/* kapi panel görsel kontrol düzeneği: TAMAMEN YAPAY veri, sahte /v1 API.
 * Gerçek kapi/ActivityWatch servisine, kasaya ya da hesaplara hiçbir istek atmaz.
 * Senaryo: ?senaryo=owner|uye|uye-ayriliyor|ayrildi|senkronsuz|hatalar|giris|kurulum|sunucu  (ek: &gecikme=300, &taban=uye, &senkron=sorunlu)
 * Ö12: &grup=yok → sunucu rolü kurulumu sync grubu kurmaz (sync_group:false, status enabled:false; yedek form).
 * Ö4: &relay=yok|normal|dolu → sunucu rolünde `/v1/sync/status` `relay` (varsayılan normal).
 * Ö9 (VDS paneli): &rol=server|desktop → `instance_role` (`sunucu` varsayılan server; rol verilmeyen `kurulum` eski sözleşme gibi alansız), `kurulum&rol=server` 8 adımlı sihirbaz (`kurulum&rol=desktop` eski tek form), `sunucu` kurulumdan sonraki sunucu paneli
 * (`sunucu&onboarding=connect|sources|activitywatch` sihirbazı kalınan adımdan açar). Rol verilmezse alan hiç gelmez (eski davranış).
 * Klasik betik: app.js modülünden önce çalışır. Node'da (duman testi) `globalThis.__kapiMock` üretir. */
(function (root) {
  'use strict';

  const SCENARIOS = ['owner', 'uye', 'uye-ayriliyor', 'ayrildi', 'senkronsuz', 'hatalar', 'giris', 'kurulum', 'sunucu'];
  // 6.9 ilk kurulum senaryosu: doğru kod ve kurtarma anahtarı yapaydır.
  const SETUP_CODE = 'ABCD-EFGH-JKLM-NPQR-STUV-WXYZ-2345-6723';
  const SETUP_RECOVERY = 'DENEME-KURTARMA-ANAHTARI-AAAA-BBBB-CCCC-DDDD';
  const SELF = '3f1c9a52-0000-4000-8000-000000000001';
  const OTHER1 = '3f1c9a52-0000-4000-8000-000000000002';
  const OTHER2 = '3f1c9a52-0000-4000-8000-000000000003';
  const SERVER = '3f1c9a52-0000-4000-8000-000000000004';
  // Parmak izi değerleri uygulama mock'uyla aynı: sahip hex(52), cihaz imzası hex(54), anahtar anlaşması hex(51).
  const hex = seed => { let out = ''; for (let i = 0; out.length < 64; i++) out += ((seed * 2654435761 + i * 40503) >>> 0).toString(16).padStart(8, '0'); return out.slice(0, 64); };
  const OWNER_FP = hex(52), DEVICE_SIGN_FP = hex(54), DEVICE_KX_FP = hex(51);
  const clone = value => JSON.parse(JSON.stringify(value));

  function createMock(options = {}) {
    const scenario = SCENARIOS.includes(options.senaryo) ? options.senaryo : 'owner';
    const base = scenario === 'hatalar' ? (options.taban === 'uye' ? 'uye' : 'owner') : scenario === 'sunucu' ? 'owner' : scenario;
    const failing = scenario === 'hatalar';
    // Ö9: `instance_role` yalnız rol seçilmişse (ya da `sunucu` senaryosunda) döner; yoksa eski sözleşme (alan yok).
    const role = options.rol === 'server' || options.rol === 'desktop' ? options.rol : scenario === 'sunucu' ? 'server' : null;
    const ONBOARDING = ['connect', 'sources', 'activitywatch', 'done'];
    const delay = Math.max(0, Math.min(5000, Number(options.gecikme) || 0));
    const now = Date.now();
    const iso = ms => new Date(ms).toISOString().replace('.000Z', 'Z');
    const micros = ms => new Date(ms).toISOString().replace('Z', '000Z');
    const unix = ms => Math.floor(ms / 1000);
    const warn = (...a) => { if (typeof console !== 'undefined') console.warn('[kapi-mock]', ...a); };

    const S = {
      authenticated: scenario !== 'giris' && scenario !== 'kurulum', locked: false, setup: scenario === 'kurulum' ? { required: true, failures: 0, voided: false, blockedUntil: 0, last: null } : { required: false }, tz: 'Europe/Istanbul', paused: false, pausedUntil: null,
      device: { id: SELF, name: scenario === 'sunucu' ? 'Sunucu' : base === 'uye' || scenario === 'uye-ayriliyor' ? 'Dizüstü' : 'Masaüstü' },
      rules: [{ field: 'app', value: 'Örnek Gizli Uygulama' }, { field: 'artist', value: 'Örnek Gizli Sanatçı' }],
      onboarding: { step: ONBOARDING.includes(options.onboarding) ? options.onboarding : role === 'server' && scenario === 'kurulum' ? 'connect' : 'done', skipped: [] }, pairSim: { polls: 0, approvedAt: null },
      traktPolls: 0, jobs: new Map(), jobSeq: 0, exportCount: 0,
    };

    // ---- kaynaklar ------------------------------------------------------------------------------
    S.sources = {
      activitywatch: { enabled: true, base_url: 'http://127.0.0.1:5600', poll_seconds: 5, hyprland_listener: true, backfill_on_first_enable: 'none', backfill_days: 0, browser_apps: ['firefox', 'librewolf'] },
      lastfm: { enabled: true, username: 'ornek_dinleyici', api_key_set: true, poll_seconds: 60, backfill_on_first_enable: 'none', backfill_days: 0 },
      listenbrainz: { enabled: false, username: '', user_agent: 'kapi/0.0.0 (deneme@example.org)', poll_seconds: 60, backfill_on_first_enable: 'none', backfill_days: 0 },
      maloja: { enabled: false, base_url: '', api_key_set: false, poll_seconds: 60, backfill_on_first_enable: 'none', backfill_days: 0 },
      koito: { enabled: false, base_url: '', api_key_set: false, poll_seconds: 60, backfill_on_first_enable: 'none', backfill_days: 0 },
      steam: { enabled: true, poll_seconds: 300, api_key_set: true, steamid64_set: true },
      hardcover: { enabled: true, poll_seconds: 300, token_set: base === 'owner' || base === 'uye' || scenario === 'uye-ayriliyor' ? false : true },
      trakt: { enabled: true, poll_seconds: 120, client_id_set: true, client_secret_set: false, backfill_on_first_enable: 'none', backfill_days: 0 },
      superproductivity: { enabled: false, base_url: 'http://127.0.0.1:3876', poll_seconds: 60, timezone: 'Europe/Istanbul', day_start_hour: 4, token_set: false },
    };
    const syncOn = () => S.sync.enabled && !S.sync.left_group;
    const selfName = () => S.device.name;
    const ownershipOf = name => {
      if (!syncOn() || name === 'activitywatch') return undefined;
      if (name === 'steam') {
        const other = base === 'uye' || scenario === 'uye-ayriliyor' ? { id: OTHER1, name: 'Masaüstü' } : { id: OTHER1, name: 'Dizüstü' };
        return S.owners.steam ?? { local: false, owner: other.id, owner_label: other.name, generation: 3, collector: { device_id: other.id, is_self: false, name: other.name } };
      }
      if (S.owners[name]) return S.owners[name];
      const o = { local: true, owner: SELF, owner_label: 'Bu cihaz', generation: 1, collector: { device_id: SELF, is_self: true, name: selfName() } };
      if (name === 'hardcover') { o.needs_reconnect = true; o.generation = 2; }
      return o;
    };
    S.owners = {};
    // K17: müzik kaynakları arasında devir ipucu ve tek kullanımlık geçmiş çekme.
    const SERVER_LOCAL = ['activitywatch', 'superproductivity']; // K5: sunucu rolünde yerel toplayıcılar
    const MUSIC = ['lastfm', 'listenbrainz', 'maloja', 'koito'];
    S.collected = { lastfm: true };
    S.backfilling = {};
    const handoverFor = name => {
      const other = MUSIC.find(n => n !== name && (S.sources[n].enabled || S.collected[n]));
      return other ? { source: other, last_event_at: iso(now - (S.sources[other].enabled ? 120000 : 3 * 86400000)) } : null;
    };
    const sourceStatus = name => {
      const s = S.sources[name];
      const o = ownershipOf(name);
      let state = s.enabled ? 'ok' : 'off', reason = null;
      if (s.enabled && name === 'hardcover' && o?.needs_reconnect) { state = 'error'; reason = 'hardcover_sync_limit'; }
      if (s.enabled && name === 'trakt') { state = 'degraded'; reason = null; }
      if (s.enabled && S.backfilling[name] && Date.now() < S.backfilling[name]) { state = 'degraded'; reason = `${name}_backfill_pending`; }
      const out = { enabled: s.enabled, name, state, reason, last_sync: s.enabled || S.collected[name] ? iso(now - 90000) : null };
      if (name !== 'activitywatch') out.handover = MUSIC.includes(name) ? handoverFor(name) : null;
      if (name === 'activitywatch') out.watchers = { window: { ok: true, last_seen: iso(now - 20000) }, afk: { ok: true, last_seen: iso(now - 20000) }, web: { ok: false, last_seen: iso(now - 86400000) } };
      return out;
    };
    const SECRET_FLAGS = { api_key: 'api_key_set', steamid64: 'steamid64_set', token: 'token_set', client_id: 'client_id_set', client_secret: 'client_secret_set' };
    const sourceDetail = name => {
      const out = { settings: clone(S.sources[name]), status: sourceStatus(name) };
      const o = ownershipOf(name);
      if (o) out.ownership = clone(o);
      if (scenario === 'sunucu' && SERVER_LOCAL.includes(name)) { out.server_role_disabled = true; out.synced = true; }
      return out;
    };

    // ---- senkron --------------------------------------------------------------------------------
    const dev = (id, name, role, extra = {}) => ({ device_id: id, name, role, status: 'active', is_self: id === SELF, fingerprint: hex(Number(id.slice(-2), 16) + 7), ...extra });
    const queue = { head: 1284, sealed_through: 1280, published_through: 1280, records: 4, bytes: 18432, privacy_blocked: false };
    const worker = { scan_at: unix(now - 30000), applied_total: 212, error: null };
    const blank = () => ({ enabled: false, folder: null, join: null, pairing: null, push: null, left_group: false });
    if (base === 'owner') {
      const serverSelf = scenario === 'sunucu';
      S.sync = {
        enabled: true, owner: true, worker_on: true, folder: '/srv/deneme/kapi', fingerprint: OWNER_FP, device_id: SELF, control_revision: 7, key_epoch: 2,
        devices: [dev(SELF, serverSelf ? 'Sunucu' : 'Masaüstü', serverSelf ? 'server' : 'desktop'), dev(OTHER1, 'Dizüstü', 'desktop'), dev(OTHER2, 'Eski telefon', 'desktop', { status: 'revoked', left: true })],
        queue, worker, waits: {}, halted: [], fork_revision: null, baseline: [], activitywatch_missing: 0, pairing: null, join: null, left_group: false,
        leave: null, leave_options: null,
        leave_requests: [{ device_id: OTHER1, name: 'Dizüstü', state: 'handoff_pending', left_seq: null, sources: ['steam', 'hardcover'], pending_handoffs: [{ source: 'steam', to_device_id: SELF, grantable: true }, { source: 'hardcover', to_device_id: SELF, grantable: false }] }],
        push: { url: 'https://sunucu.example/kapi', server_device_id: SERVER, server_status: 'active', acked_through: 1280 },
      };
    } else if (base === 'uye' || scenario === 'uye-ayriliyor') {
      S.sync = {
        enabled: true, owner: false, worker_on: true, folder: '/srv/deneme/kapi', fingerprint: OWNER_FP, device_id: SELF, control_revision: 7, key_epoch: 2,
        devices: [dev(OTHER1, 'Masaüstü', 'desktop'), dev(SELF, 'Dizüstü', 'desktop'), dev(OTHER2, 'Sunucu', 'server')],
        queue, worker, waits: { gap: 2 }, halted: [], fork_revision: null, baseline: [], pairing: null, join: null, left_group: false,
        leave: null,
        leave_options: { blocker: null, sources: ['lastfm', 'hardcover'], targets: [{ device_id: OTHER1, name: 'Masaüstü', role: 'desktop' }, { device_id: OTHER2, name: 'Sunucu', role: 'server' }] },
        leave_requests: [], push: null,
      };
      if (scenario === 'uye-ayriliyor') {
        S.sync.leave = { state: 'draining', baseline_pending: true, force: false, queue_records: 42, seq: null, handoffs: [{ source: 'lastfm', to_device_id: OTHER1 }], released: ['hardcover'] };
        S.sync.leave_options = null;
      }
    } else if (scenario === 'ayrildi') {
      S.sync = { ...blank(), left_group: true };
    } else {
      S.sync = blank();
    }
    // &senkron=sorunlu: sağlık şeridini görmek için yapay sorunlar (çalıştırıcı durmuş, hata, geçmiş aktarımı, dolu kuyruk).
    if (options.senkron === 'sorunlu' && S.sync.enabled) {
      Object.assign(S.sync, { worker_on: false, waits: { gap: 3 }, baseline: [{ source: 'lastfm', phase: 'exporting' }], halted: [{ author: OTHER2, code: 'SIGNATURE' }] });
      S.sync.worker = { scan_at: unix(now - 3 * 3600000), applied_total: 0, error: 'FOLDER_UNREADABLE' };
      S.sync.queue = { ...S.sync.queue, head: 91240, sealed_through: 90110, published_through: 88800, records: 85000, bytes: 41 * 1048576 };
      if (S.sync.push) S.sync.push.acked_through = 87000;
    }
    // Ö9: davet açıkken birkaç yoklamadan sonra yapay bilgisayar isteği gelir (`requested`); onaydan sonra cihaz gruba katılır.
    const advancePairing = () => {
      const p = S.sync.pairing;
      if (!p) return;
      const sim = S.pairSim;
      sim.polls += 1;
      if (p.state === 'open' && sim.polls >= 3) Object.assign(p, { state: 'requested', attempts: 1, device_name: 'Yapay Dizüstü', device_fingerprint: DEVICE_SIGN_FP, sign_fingerprint: DEVICE_SIGN_FP, kx_fingerprint: DEVICE_KX_FP });
      else if (p.state === 'approved' && sim.polls - sim.approvedAt >= 2) {
        S.sync.devices.push(dev(OTHER2, 'Yapay Dizüstü', 'desktop'));
        S.sync.pairing = null;
      }
    };
    // Ö4 (K47): `&relay=yok|normal|dolu` — yalnız sunucu rolünde `relay` döner (varsayılan: sunucuda normal). Yapay değerler.
    const relayMode = ['yok', 'normal', 'dolu'].includes(options.relay) ? options.relay : 'normal';
    const relayBody = () => relayMode === 'dolu'
      ? { packets: 48200, bytes: 38 * 1073741824, disk_free_bytes: 1073741824, disk_total_bytes: 40 * 1073741824, near_full: true }
      : { packets: 3400, bytes: Math.round(1.2 * 1073741824), disk_free_bytes: 30 * 1073741824, disk_total_bytes: 40 * 1073741824, near_full: false };
    const syncStatus = () => { advancePairing(); const out = clone(S.sync); if (role) out.instance_role = role; if (role === 'server' && relayMode !== 'yok') out.relay = relayBody(); return out; };

    // ---- medya, görünümler, tokenlar ---------------------------------------------------------------
    S.media = { auto_enabled: true, auto: { last_round_at: null, last_round_processed: 0, total_processed: 0, last_error: null }, artist_image_supported: false, music_enabled: true, tmdb_enabled: true, tmdb_token_set: true, user_agent: 'kapi/0.0.0 (deneme@example.org)' };
    const allTypes = ['listen', 'watch', 'read', 'game', 'achievement', 'rating', 'work'];
    S.views = [
      { id: 'owner', name: 'Sahip', builtin: true, enabled: true, event_types: allTypes, now_slots: ['listening', 'watching', 'app', 'game'], usage_kinds: ['app', 'domain'], rules: [], show_device_names: true },
      { id: 'public', name: 'Herkese açık', builtin: true, enabled: false, event_types: ['listen', 'watch'], now_slots: ['listening'], usage_kinds: [], rules: [{ field: 'artist', value: 'Örnek Gizli Sanatçı' }], show_device_names: false },
      { id: 'arkadas', name: 'Arkadaşlar', builtin: false, enabled: true, event_types: ['listen', 'read'], now_slots: ['listening', 'watching'], usage_kinds: ['app'], rules: [], show_device_names: false },
    ];
    S.tokens = [
      { id: 'tok-0001', name: 'Örnek widget', scopes: ['read'], view: 'public', created_at: iso(now - 20 * 86400000), last_used_at: iso(now - 3600000), revoked_at: null },
      { id: 'tok-0002', name: 'Eski betik', scopes: ['read', 'control'], view: 'owner', created_at: iso(now - 90 * 86400000), last_used_at: null, revoked_at: iso(now - 5 * 86400000) },
    ];
    let seq = 10;

    // ---- yapay kullanım / zaman çizelgesi ------------------------------------------------------------
    const APPS = [['Firefox', 11400], ['Zed', 7260], ['Alacritty', 4980], ['Telegram', 1620], ['mpv', 900], ['Dosya Yöneticisi', 300]];
    const DOMAINS = [['docs.example.org', 5400], ['wiki.example.org', 3300], ['video.example.net', 2100], ['haber.example.com', 780], ['mail.example.net', 240]];
    const usageRows = kind => (kind === 'domain' ? DOMAINS : APPS).map(([name, seconds]) => ({ kind: kind === 'domain' ? 'domain' : 'app', name, seconds }));
    const hourRows = kind => {
      const out = [];
      const day = new Date(); day.setMinutes(0, 0, 0);
      usageRows(kind).forEach((row, i) => {
        for (let h = 8; h <= 18; h++) {
          const share = Math.round(row.seconds / 11 * (0.4 + ((h * 7 + i * 3) % 10) / 9));
          if (share > 0 && (h + i) % 3 !== 0) { const d = new Date(day); d.setHours(h); out.push({ hour: micros(d.getTime()), kind: row.kind, name: row.name, seconds: Math.min(3600, share) }); }
        }
      });
      return out;
    };
    const events = [
      ['listen', 'lastfm', 'Deneme Şarkısı', 'Örnek Sanatçı · Örnek Albüm', 215], ['watch', 'trakt', 'Örnek Dizi', 'S01E03 · Üçüncü Bölüm', 2700],
      ['listen', 'lastfm', 'İkinci Parça', 'Örnek Sanatçı · Örnek Albüm', 198], ['read', 'hardcover', 'Örnek Roman', 'Örnek Yazar', null],
      ['game', 'steam', 'Örnek Oyun', 'Oynama oturumu', 5400], ['listen', 'lastfm', 'Üçüncü Parça', 'Başka Sanatçı · Başka Albüm', 240],
      ['watch', 'trakt', 'Örnek Film', '2019', 6300], ['work', 'superproductivity', 'Örnek görev', 'Örnek Proje', 3600],
      ['achievement', 'steam', 'Örnek Başarım', 'Örnek Oyun', null], ['listen', 'lastfm', 'Dördüncü Parça', 'Örnek Grup · Örnek Plak', 187],
      ['watch', 'trakt', 'Örnek Dizi', 'S01E02 · İkinci Bölüm', 2640], ['listen', 'lastfm', 'Beşinci Parça', 'Örnek Sanatçı · Örnek Albüm', 203],
    ].map(([type, source, title, subtitle, duration], i) => ({
      dedup_key: `${source}:deneme:${i}`, device_id: SELF, duration_s: duration, id: `olay-deneme-${String(i + 1).padStart(3, '0')}`, kind: duration ? 'span' : 'instant', meta: {},
      source, started_at: iso(now - (i + 1) * 2400000), subtitle, title, type,
    }));
    const nowState = () => ({
      app: { name: 'Firefox', since: iso(now - 1500000) }, game: null,
      listening: { album: 'Örnek Albüm', artist: 'Örnek Sanatçı', since: iso(now - 90000), title: 'Deneme Şarkısı' },
      watching: null, updated_at: iso(now),
    });
    const statusDoc = () => {
      const sources = {};
      for (const name of Object.keys(S.sources)) sources[name] = sourceStatus(name);
      return { kapi: { locked: S.locked, paused: S.paused, paused_until: S.pausedUntil, version: '0.0.0-deneme' }, sources };
    };
    const overview = () => ({ now: nowState(), status: statusDoc(), today: { apps: usageRows('app'), domains: usageRows('domain') } });

    // ---- özet ---------------------------------------------------------------------------------------
    const prng = seed => () => { seed = (seed * 1664525 + 1013904223) >>> 0; return seed / 4294967296; };
    function summary(year, month, limit) {
      const rnd = prng(year * 100 + (month || 0));
      const monthly = !month;
      const kinds = allTypes;
      const rows = monthly ? 12 : new Date(Date.UTC(year, month, 0)).getUTCDate();
      const series = Array.from({ length: rows }, (_, i) => {
        const counts = {}, seconds = {};
        for (const k of kinds) { counts[k] = Math.floor(rnd() * (monthly ? 90 : 9)); seconds[k] = k === 'achievement' || k === 'rating' ? null : counts[k] * (k === 'listen' ? 210 : 1800); }
        return { counts, date: monthly ? `${year}-${String(i + 1).padStart(2, '0')}` : `${year}-${String(month).padStart(2, '0')}-${String(i + 1).padStart(2, '0')}`, seconds };
      });
      const totalsFor = factor => Object.fromEntries(kinds.map(k => {
        const count = Math.round(series.reduce((sum, row) => sum + row.counts[k], 0) * factor);
        const known = k === 'achievement' || k === 'rating' ? 0 : Math.round(count * 0.9);
        return [k, { count, duration_known_count: known, duration_s: known ? known * (k === 'listen' ? 210 : 1800) : null, estimated_count: k === 'game' ? Math.round(count / 4) : 0 }];
      }));
      const names = { tracks: 'Deneme Şarkısı', artists: 'Örnek Sanatçı', albums: 'Örnek Albüm', movies: 'Örnek Film', shows: 'Örnek Dizi', books: 'Örnek Roman', games: 'Örnek Oyun', apps: 'Örnek Uygulama', domains: 'ornek.example.org', tasks: 'Örnek görev', projects: 'Örnek Proje' };
      const rankings = Object.fromEntries(Object.entries(names).map(([key, label]) => [key, Array.from({ length: Math.min(limit || 5, 5) }, (_, i) => ({ count: 20 - i * 3, estimated_count: key === 'games' && i === 0 ? 2 : 0, name: `${label} ${i + 1}`, seconds: key === 'books' ? null : (20 - i * 3) * 600 }))]));
      const start = Date.UTC(year, monthly ? 0 : month - 1, 1), end = Date.UTC(monthly ? year + 1 : year, monthly ? 0 : month, 1);
      const ps = Date.UTC(year - (monthly ? 1 : 0), monthly ? 0 : month - 2, 1);
      const period = (s, e, y, m) => ({ end: iso(e), month: m, start: iso(s), timezone: S.tz, year: y });
      const prevMonth = month === 1 ? 12 : month - 1, prevYear = monthly ? year - 1 : (month === 1 ? year - 1 : year);
      return {
        comparison: { period: period(ps, start, prevYear, monthly ? null : prevMonth), totals: totalsFor(0.8), usage: { app: 140000, domain: 52000 } },
        period: period(start, end, year, monthly ? null : month), rankings, series, totals: totalsFor(1), usage: { app: 180000, domain: 61000 },
      };
    }

    // ---- yanıt yardımcıları ------------------------------------------------------------------------------
    const ok = (body, status = 200, headers) => ({ status, body, headers });
    const none = () => ({ status: 204 });
    const err = (status, code, detail, headers) => ({ status, body: { detail, code }, headers });
    const notFound = () => err(404, 'NOT_FOUND', 'Bulunamadı.');
    const needSync = () => (syncOn() ? null : err(409, 'SYNC_OFF', 'Bu kasada senkron kapalı.'));
    const needOwner = () => needSync() || (S.sync.owner ? null : err(409, 'PAIR_NOT_OWNER', 'Bu cihaz owner değil.'));
    const textOf = v => (typeof v === 'string' ? v : '');

    function sourceTest(name) {
      if (failing) return ok({ ok: false, reason: name === 'activitywatch' ? 'aw_unreachable' : `${name}_unavailable`, ...(name === 'activitywatch' ? { watchers: {} } : {}) });
      switch (name) {
        case 'activitywatch': return ok({ ok: true, reason: null, watchers: { window: true, afk: true, web: false } });
        case 'steam': return ok({ ok: true, reason: null, game_count: 42, library_visible: true, now_playing: false });
        case 'trakt': return ok({ ok: true, reason: null, client_ok: true, connected: true, connected_ok: true, secret_checked: false });
        case 'hardcover': case 'superproductivity': return ok({ ok: true, reason: null });
        case 'lastfm': return ok({ ok: true, reason: null, has_history: true, latest_at: iso(now - 600000), now_playing: false });
        default: return ok({ ok: true, reason: null, has_history: true, latest_at: iso(now - 600000) });
      }
    }

    function exportBody(q) {
      const format = q.get('format') === 'csv' ? 'csv' : 'ndjson';
      const kind = q.get('kind') || '';
      if (format === 'csv') {
        const csv = 'id,kaynak,baslik,zaman\n' + events.slice(0, 5).map(e => `${e.id},${e.source},${e.title},${e.started_at}`).join('\n') + '\n';
        return { status: 200, text: csv, headers: { 'Content-Type': 'text/csv; charset=utf-8', 'Content-Disposition': `attachment; filename="kapi-export-${kind || 'veri'}.csv"` } };
      }
      const lines = [{ type: 'summary', format: 'kapi-export', fixture: true }, ...events.slice(0, 5).map(e => ({ type: 'event', ...e })), { type: 'end' }];
      return { status: 200, text: lines.map(l => JSON.stringify(l)).join('\n') + '\n', headers: { 'Content-Type': 'application/x-ndjson', 'Content-Disposition': 'attachment; filename="kapi-export.ndjson"' } };
    }

    const revoked = (id, name) => ({ capsules: [{ capsule: `KAPSUL-DENEME-${id.slice(-2)}-${hex(5).slice(0, 24)}`, device_id: SELF, name: selfName() }].filter(() => S.sync.owner && id !== SELF), new_epoch: (S.sync.key_epoch || 1) + 1, revision: (S.sync.control_revision || 1) + 1, revoked_device_id: id });

    // ---- yönlendirme ------------------------------------------------------------------------------------
    const routes = [];
    const R = (method, path, fn) => routes.push([method, new RegExp('^' + path.replace(/:[a-z]+/g, '([^/]+)') + '$'), fn]);

    R('GET', '/health', () => ok({ status: 'ok' }));
    R('GET', '/v1/panel/session', () => ok({ authenticated: S.authenticated && !S.locked, locked: S.locked, ...(role ? { instance_role: role } : {}) }));
    R('GET', '/v1/panel/onboarding', () => ok(clone(S.onboarding)));
    R('PUT', '/v1/panel/onboarding', ({ body }) => {
      if (!ONBOARDING.includes(body?.step) || !Array.isArray(body?.skipped)) return err(400, 'FIELD_INVALID', 'Alanları kontrol et.');
      S.onboarding = { step: body.step, skipped: [...body.skipped] };
      return ok(clone(S.onboarding));
    });
    R('POST', '/v1/panel/login', () => { S.authenticated = true; S.locked = false; return none(); });
    R('POST', '/v1/panel/logout', () => { S.authenticated = false; return none(); });
    R('POST', '/v1/unlock', () => { S.locked = false; return none(); });
    R('POST', '/v1/lock', () => { S.locked = true; return none(); });
    R('GET', '/v1/panel/overview', () => ok(overview()));
    R('GET', '/v1/status', () => ok(statusDoc()));
    R('GET', '/v1/now', () => ok(nowState()));
    R('POST', '/v1/pause', ({ body }) => { S.paused = true; S.pausedUntil = body?.minutes ? micros(now + body.minutes * 60000) : null; return none(); });
    R('POST', '/v1/resume', () => { S.paused = false; S.pausedUntil = null; return none(); });
    R('GET', '/v1/device', () => ok(clone(S.device)));
    R('PUT', '/v1/device', ({ body }) => { if (typeof body?.name === 'string' && body.name.trim()) S.device.name = body.name.trim().slice(0, 48); return ok(clone(S.device)); });
    R('GET', '/v1/settings', () => ok({ timezone: S.tz }));
    R('PUT', '/v1/settings', ({ body }) => {
      if (failing) return err(400, 'TIMEZONE_INVALID', 'Saat dilimi tanınmıyor.');
      if (typeof body?.timezone !== 'string' || !body.timezone.trim()) return err(400, 'TIMEZONE_INVALID', 'Saat dilimi tanınmıyor.');
      try { new Intl.DateTimeFormat('en', { timeZone: body.timezone.trim() }); } catch { return err(400, 'TIMEZONE_INVALID', 'Saat dilimi tanınmıyor.'); }
      S.tz = body.timezone.trim();
      return ok({ timezone: S.tz });
    });
    R('GET', '/v1/export', ({ q }) => {
      S.exportCount++;
      if (failing) return q.get('hata') === '429' || options.export === '429' ? err(429, 'RATE_LIMITED', 'Çok fazla dışa aktarma.', { 'Retry-After': '30' }) : err(409, 'EXPORT_BUSY', 'Başka bir dışa aktarma sürüyor.');
      if (q.get('format') === 'csv' && !q.get('kind')) return err(400, 'EXPORT_KIND', 'CSV için tek tür gerekir.');
      return { raw: exportBody(q) };
    });
    R('POST', '/v1/account/password', ({ body }) => {
      if (failing) return err(400, 'ACCOUNT_PASSWORD_WRONG', 'Parola yanlış.');
      if (!textOf(body?.current)) return err(400, 'ACCOUNT_INPUT', 'Alanlar geçersiz.');
      if ([...textOf(body?.new)].length < 8) return err(400, 'ACCOUNT_PASSWORD_SHORT', 'Parola kısa.');
      return none();
    });
    R('POST', '/v1/account/recovery-key', ({ body }) => (failing || !textOf(body?.password) ? err(400, 'ACCOUNT_PASSWORD_WRONG', 'Parola yanlış.') : ok({ recovery_key: 'DENEME-ORNEK-KURTARMA-0000-1111-2222-3333' })));

    R('GET', '/v1/usage', ({ q }) => {
      const kind = q.get('kind') === 'domain' ? 'domain' : 'app';
      const limit = Number(q.get('limit')) || 500;
      return ok(q.get('group') === 'hour' ? hourRows(kind) : usageRows(kind).slice(0, limit));
    });
    R('GET', '/v1/timeline', ({ q }) => {
      const type = q.get('type'), limit = Math.max(1, Number(q.get('limit')) || 50);
      return ok({ items: clone(events.filter(e => !type || e.type === type).slice(0, limit)), next_cursor: null });
    });
    R('GET', '/v1/summary', ({ q }) => {
      const year = Number(q.get('year')) || new Date().getUTCFullYear(), month = Number(q.get('month')) || null;
      if (!month) { const id = `00000000-0000-4000-8000-${String(++S.jobSeq).padStart(12, '0')}`; S.jobs.set(id, { year, polls: 0 }); return ok({ job_id: id, status: 'pending' }, 202); }
      return ok(summary(year, month, Number(q.get('limit'))));
    });
    R('GET', '/v1/summary/jobs/:id', ({ m, q }) => {
      const job = S.jobs.get(m[1]);
      if (!job) return notFound();
      if (job.polls++ < 1) return ok({ job_id: m[1], status: 'pending' }, 202);
      S.jobs.delete(m[1]);
      return ok(summary(job.year, null, 10));
    });
    R('DELETE', '/v1/summary/jobs/:id', ({ m }) => { S.jobs.delete(m[1]); return none(); });

    R('GET', '/v1/rules', () => ok(clone(S.rules)));
    R('POST', '/v1/rules', ({ body }) => { S.rules = S.rules.filter(r => r.field !== body?.field || r.value !== body?.value).concat({ field: body?.field, value: body?.value }); return ok({}, 201); });
    R('DELETE', '/v1/rules', ({ body }) => { S.rules = S.rules.filter(r => r.field !== body?.field || r.value !== body?.value); return none(); });

    R('GET', '/v1/views', () => ok(clone(S.views)));
    R('POST', '/v1/views', ({ body }) => {
      const view = { id: `gorunum-${++seq}`, name: textOf(body?.name) || 'Yeni görünüm', builtin: false, enabled: true, event_types: body?.event_types || [], now_slots: body?.now_slots || [], usage_kinds: body?.usage_kinds || [], rules: [], show_device_names: body?.show_device_names === true };
      S.views.push(view); return ok(clone(view), 201);
    });
    R('GET', '/v1/views/:id', ({ m }) => { const v = S.views.find(x => x.id === decodeURIComponent(m[1])); return v ? ok(clone(v)) : notFound(); });
    R('PUT', '/v1/views/:id', ({ m, body }) => {
      const v = S.views.find(x => x.id === decodeURIComponent(m[1]));
      if (!v) return notFound();
      if (v.id === 'owner') return err(409, 'CONFLICT', 'Sahip görünümü değiştirilemez.');
      for (const key of ['name', 'enabled', 'event_types', 'now_slots', 'usage_kinds', 'show_device_names']) if (body && key in body) v[key] = body[key];
      return ok(clone(v));
    });
    R('DELETE', '/v1/views/:id', ({ m }) => { const id = decodeURIComponent(m[1]); const v = S.views.find(x => x.id === id); if (!v) return notFound(); if (v.builtin) return err(409, 'CONFLICT', 'Yerleşik görünüm silinemez.'); S.views = S.views.filter(x => x !== v); return none(); });
    R('POST', '/v1/views/:id/rules', ({ m, body }) => { const v = S.views.find(x => x.id === decodeURIComponent(m[1])); if (!v) return notFound(); if (v.id === 'owner') return err(409, 'CONFLICT', 'Sahip görünümü değiştirilemez.'); const rule = { field: body?.field, value: body?.value }; v.rules = v.rules.filter(r => r.field !== rule.field || r.value !== rule.value).concat(rule); return ok(rule, 201); });
    R('DELETE', '/v1/views/:id/rules', ({ m, body }) => { const v = S.views.find(x => x.id === decodeURIComponent(m[1])); if (!v) return notFound(); v.rules = v.rules.filter(r => r.field !== body?.field || r.value !== body?.value); return none(); });

    R('GET', '/v1/tokens', () => ok(clone(S.tokens)));
    R('POST', '/v1/tokens', ({ body }) => {
      if (failing) return err(400, 'FIELD_INVALID', 'Bir alan geçersiz.');
      const id = `tok-${String(++seq).padStart(4, '0')}`;
      S.tokens.push({ id, name: textOf(body?.name), scopes: body?.scopes || ['read'], view: body?.view || 'public', created_at: iso(Date.now()), last_used_at: null, revoked_at: null });
      return ok({ id, name: textOf(body?.name), token: `kapi_DENEME_${hex(seq).slice(0, 40)}`, view: body?.view || 'public' }, 201);
    });
    R('DELETE', '/v1/tokens/:id', ({ m }) => { const t = S.tokens.find(x => x.id === decodeURIComponent(m[1])); if (!t) return notFound(); t.revoked_at = iso(Date.now()); return none(); });

    R('GET', '/v1/media/config', () => ok(clone(S.media)));
    R('PUT', '/v1/media/config', ({ body }) => {
      if (failing) return err(400, 'FIELD_INVALID', 'Bir alan geçersiz.');
      for (const k of ['tmdb_enabled', 'music_enabled', 'auto_enabled']) if (typeof body?.[k] === 'boolean') S.media[k] = body[k];
      if (typeof body?.user_agent === 'string') S.media.user_agent = body.user_agent;
      if (typeof body?.tmdb_token === 'string' && body.tmdb_token) S.media.tmdb_token_set = true;
      return ok(clone(S.media));
    });
    R('POST', '/v1/media/tmdb/test', () => ok(failing ? { ok: false, reason: 'upstream_error' } : { ok: S.media.tmdb_token_set }));
    R('DELETE', '/v1/media/tmdb/token', () => { S.media.tmdb_token_set = false; S.media.tmdb_enabled = false; return none(); });
    const mediaMeta = id => { const e = events.find(x => x.id === id); if (!e) return null; const music = e.type === 'listen'; return { provider: music ? 'musicbrainz' : 'tmdb', status: 'ready', kind: music ? 'music' : 'video', genres: music ? ['Örnek Tür'] : ['Dram', 'Örnek Tür'], attribution: music ? 'Veriler MusicBrainz (örnek).' : 'Bu ürün TMDB API kullanır (örnek).' }; };
    R('POST', '/v1/media/events/:id/enrich', ({ m }) => { const x = mediaMeta(decodeURIComponent(m[1])); return x ? ok(x) : notFound(); });
    R('GET', '/v1/media/events/:id', ({ m }) => { const x = mediaMeta(decodeURIComponent(m[1])); return x ? ok(x) : notFound(); });

    // kaynaklar
    R('GET', '/v1/sources', () => ok(Object.keys(S.sources).map(name => { const item = { enabled: S.sources[name].enabled, name, status: sourceStatus(name) }; if (scenario === 'sunucu' && SERVER_LOCAL.includes(name)) { item.server_role_disabled = true; item.synced = true; } const o = ownershipOf(name); if (o) { item.ownership = clone(o); item.synced = true; } return item; })));
    R('GET', '/v1/sources/trakt/auth', () => {
      S.traktPolls++;
      return ok({ reason: null, state: S.traktState || (S.sources.trakt.client_id_set ? 'connected' : 'none') });
    });
    R('POST', '/v1/sources/trakt/auth', () => { S.traktState = 'pending'; S.traktPolls = 0; setTimeout(() => { if (S.traktState === 'pending') S.traktState = 'connected'; }, 6000); return ok({ expires_in: 600, user_code: 'ABCD1234', verification_url: 'https://trakt.tv/activate' }); });
    R('DELETE', '/v1/sources/trakt/auth', () => { S.traktState = 'none'; return ok({ reason: null, state: 'none' }); });
    R('GET', '/v1/sources/:name', ({ m }) => (S.sources[m[1]] ? ok(sourceDetail(m[1])) : notFound()));
    R('PUT', '/v1/sources/:name', ({ m, body }) => {
      const name = m[1], s = S.sources[name];
      if (!s) return notFound();
      if (failing) return err(400, 'FIELD_INVALID', 'Bir alan geçersiz.');
      if (ownershipOf(name)?.local === false) return err(409, 'CONFLICT', 'Bu kaynak başka bir cihazda toplanıyor.');
      if (body && 'backfill_days_on_first_enable' in body) return err(400, 'FIELD_INVALID', 'backfill_days_on_first_enable kaldırıldı.');
      const replace = body?.replace_music_source;
      if (replace !== undefined && (replace !== true || !MUSIC.includes(name))) return err(400, 'FIELD_INVALID', 'replace_music_source geçersiz.');
      const mode = body?.backfill_on_first_enable;
      if (mode !== undefined && !['none', 'days', 'all', 'previous_source'].includes(mode)) return err(400, 'FIELD_INVALID', 'Geçmiş kipi geçersiz.');
      if (mode === 'previous_source' && !handoverFor(name)) return err(400, 'FIELD_INVALID', 'Önceki müzik kaynağına ait dinleme yok');
      const others = MUSIC.filter(n => n !== name && S.sources[n].enabled);
      if (body?.enabled === true && MUSIC.includes(name) && !s.enabled && others.length) {
        if (replace !== true) return err(400, 'FIELD_INVALID', 'Aynı anda yalnız bir müzik kaynağı etkin olabilir.');
        for (const n of others) { S.sources[n].enabled = false; S.collected[n] = true; }
      }
      const { replace_music_source: _flag, ...rest } = body || {};
      body = rest;
      for (const [k, v] of Object.entries(body || {})) {
        if (SECRET_FLAGS[k]) { if (k in s || SECRET_FLAGS[k] in s) s[SECRET_FLAGS[k]] = typeof v === 'string' && v !== ''; continue; }
        if (k in s) s[k] = v;
      }
      // Tek kullanımlık: açık kaynakta uygulanır ve sıfırlanır; büyük geçmiş 20 sn "çekiliyor" görünür.
      if ('backfill_on_first_enable' in s && s.enabled && s.backfill_on_first_enable !== 'none') {
        if (MUSIC.includes(name) && ['all', 'previous_source'].includes(s.backfill_on_first_enable)) { S.backfilling[name] = Date.now() + 20000; setTimeout(() => S.publish?.(), 20100); }
        s.backfill_on_first_enable = 'none'; s.backfill_days = 0;
      }
      if (s.enabled) S.collected[name] = true;
      setTimeout(() => S.publish?.(), 0);
      if (name === 'hardcover' && s.token_set && S.owners.hardcover) S.owners.hardcover.needs_reconnect = false;
      if (name === 'hardcover' && s.token_set) { const o = ownershipOf('hardcover'); if (o) { o.needs_reconnect = false; S.owners.hardcover = o; } }
      return ok(sourceDetail(name));
    });
    R('POST', '/v1/sources/:name/test', ({ m }) => (S.sources[m[1]] ? sourceTest(m[1]) : notFound()));
    R('DELETE', '/v1/sources/:name/data', ({ m }) => (S.sources[m[1]] ? ok({ deleted: 128 }) : notFound()));
    R('POST', '/v1/sources/:name/release', ({ m, body }) => {
      const name = m[1];
      if (!S.sources[name]) return notFound();
      if (failing) return err(409, 'HANDOFF', 'Devir yapılamadı.');
      const o = ownershipOf(name);
      S.owners[name] = { local: false, owner: null, owner_label: 'Devredilmeyi bekliyor', generation: (o?.generation || 1) + 1 };
      return ok({ cursor: {}, generation: S.owners[name].generation, issuer: SELF, source: name, target: textOf(body?.target) || OTHER1, version: 1 });
    });
    R('POST', '/v1/sources/:name/claim', ({ m, body }) => {
      const name = m[1];
      if (!S.sources[name]) return notFound();
      if (!body || typeof body !== 'object' || body.source !== name) return err(400, 'HANDOFF', 'Devir kaydı bu kaynağa ait değil.');
      S.owners[name] = { local: true, owner: SELF, owner_label: 'Bu cihaz', generation: (Number(body.generation) || 1) + 1, collector: { device_id: SELF, is_self: true, name: selfName() }, needs_reconnect: true };
      return ok(clone(S.owners[name]));
    });
    R('GET', '/v1/sources/:name/handoff', () => notFound());

    // senkron
    R('GET', '/v1/sync/status', () => ok(syncStatus()));
    R('POST', '/v1/sync/enable', ({ body }) => {
      if (S.sync.enabled && !S.sync.left_group) return err(409, 'PAIR_ALREADY_GROUPED', 'Bu kasa zaten bir senkron grubunda.');
      if (!textOf(body?.folder)) return err(400, 'SYNC_INPUT', 'Alanları kontrol et.');
      if (!textOf(body?.recovery_key) || body.recovery_key === 'yanlis') return err(409, 'RECOVERY_WRONG', 'Kurtarma anahtarı yanlış.');
      S.sync = { enabled: true, owner: true, worker_on: true, folder: body.folder, fingerprint: OWNER_FP, device_id: SELF, control_revision: 1, key_epoch: 1, devices: [dev(SELF, selfName(), 'desktop')], queue, worker: { scan_at: null, applied_total: 0, error: null }, waits: {}, halted: [], fork_revision: null, baseline: [], activitywatch_missing: 0, pairing: null, join: null, left_group: false, leave: null, leave_options: null, leave_requests: [], push: null };
      return ok(syncStatus());
    });
    R('POST', '/v1/sync/disable', () => needSync() || ((S.sync.worker_on = false), ok(syncStatus())));
    R('POST', '/v1/sync/resume', () => needSync() || ((S.sync.worker_on = true), ok(syncStatus())));
    R('PUT', '/v1/sync/folder', ({ body }) => needSync() || (textOf(body?.folder).startsWith('/') ? ((S.sync.folder = body.folder), ok(syncStatus())) : err(400, 'SYNC_FOLDER', 'Klasör kullanılamıyor.')));
    R('POST', '/v1/sync/invite', ({ body }) => {
      const gate = needOwner();
      if (gate) return gate;
      const out = { pair_id: 'pair-deneme-1', expires_at: unix(now + 600000), invite: 'KAPI-DAVET-DENEME-' + hex(31).slice(0, 40), owner_fingerprint: S.sync.fingerprint };
      if (textOf(body?.url)) {
        // K59: `url` verilmişse tek satır bağlantı kodu da döner ve davet açık kalır (yapay; gerçek sır yok).
        out.connect = 'kapi-connect-v1:DENEME-' + hex(33).slice(0, 48);
        S.sync.pairing = { attempts: 0, state: 'open', pair_id: 'pair-deneme-1', owner_fingerprint: S.sync.fingerprint };
        S.pairSim = { polls: 0, approvedAt: null };
      }
      return ok(out);
    });
    R('POST', '/v1/sync/request', () => needOwner() || ok({ device_id: OTHER2, device_name: 'Yeni cihaz', kx_fingerprint: DEVICE_KX_FP, pair_id: 'pair-deneme-1', sign_fingerprint: DEVICE_SIGN_FP }));
    R('POST', '/v1/sync/approve', ({ body }) => needOwner() || (S.sync.pairing?.state === 'requested' ? (body?.pair_id === S.sync.pairing.pair_id && body?.fingerprint === S.sync.pairing.device_fingerprint ? ((S.sync.pairing.state = 'approved'), (S.pairSim.approvedAt = S.pairSim.polls), none()) : err(409, 'PAIR_MISMATCH', 'Parmak izi eşleşmedi.')) : textOf(body?.fingerprint) ? ok({ offer: 'TEKLIF-DENEME-' + hex(43).slice(0, 40) }) : err(409, 'PAIR_MISMATCH', 'Parmak izi eşleşmedi.')));
    R('POST', '/v1/sync/reject', ({ body }) => {
      const gate = needOwner(); if (gate) return gate;
      if (!S.sync.pairing) return err(409, 'PAIR_UNKNOWN', 'Açık eşleştirme yok.');
      if (body?.pair_id && body.pair_id !== S.sync.pairing.pair_id) return err(409, 'PAIR_UNKNOWN', 'Açık eşleştirme yok.');
      S.sync.pairing = null;
      return none();
    });
    R('POST', '/v1/sync/finalize', () => needOwner() || ok({ complete: 'TAMAMLAMA-DENEME-' + hex(44).slice(0, 40), device_id: OTHER2, revision: (S.sync.control_revision || 1) + 1 }));
    R('POST', '/v1/sync/join', ({ body }) => (syncOn() ? err(409, 'PAIR_ALREADY_GROUPED', 'Bu kasa zaten bir senkron grubunda.') : ok({ pair_id: 'pair-join-1', folder: textOf(body?.folder), kx_fingerprint: hex(51), owner_fingerprint: hex(52), request: 'ISTEK-DENEME-' + hex(53).slice(0, 40), sign_fingerprint: hex(54) })));
    R('POST', '/v1/sync/join-cancel', ({ body }) => {
      if (!textOf(body?.pair_id)) return err(400, 'FIELD_MISSING', 'pair_id gerekli.');
      if (!S.sync.join) return err(409, 'PAIR_NO_JOIN', 'Bekleyen katılım yok.');
      if (body.pair_id !== S.sync.join.pair_id) return err(409, 'PAIR_UNKNOWN', 'Bekleyen katılım uyuşmuyor.');
      S.sync.join = null;
      return none();
    });
    R('POST', '/v1/sync/join-confirm', () => ok({ confirm: 'DOGRULAMA-DENEME-' + hex(55).slice(0, 40) }));
    R('POST', '/v1/sync/join-finish', () => ok({ head_revision: 8, key_epoch: 2, reconciled_sources: [] }));
    R('POST', '/v1/sync/capsule', ({ body }) => needOwner() || ok({ capsule: 'KAPSUL-DENEME-' + hex(61).slice(0, 40), device_id: textOf(body?.device_id) }));
    R('POST', '/v1/sync/capsule-install', () => needSync() || ok({ epoch: S.sync.key_epoch || 1, installed: true }));
    R('POST', '/v1/sync/grant-activitywatch', () => needOwner() || ok({ granted: 1 }));
    R('POST', '/v1/sync/revoke', ({ body }) => {
      const gate = needOwner(); if (gate) return gate;
      const d = S.sync.devices.find(x => x.device_id === body?.device_id);
      if (!d || d.is_self) return err(409, 'SYNC_FAILED', 'İşlem tamamlanamadı.');
      d.status = 'revoked';
      return ok(revoked(d.device_id, d.name));
    });

    R('POST', '/v1/sync/leave', ({ body }) => {
      const gate = needSync(); if (gate) return gate;
      if (failing) return err(409, 'LEAVE_BASELINE', 'Baseline bitmeden ayrılamazsın.');
      if (S.sync.owner) return err(409, 'LEAVE_OWNER', 'Owner ayrılamaz.');
      if (S.sync.leave) return err(409, 'LEAVE_ACTIVE', 'Zaten ayrılıyor.');
      const opts = S.sync.leave_options || { sources: [], targets: [] };
      const handoff = body?.handoff && typeof body.handoff === 'object' ? body.handoff : {};
      const release = Array.isArray(body?.release) ? body.release : [];
      const decided = [...Object.keys(handoff), ...release].sort();
      if (JSON.stringify(decided) !== JSON.stringify([...opts.sources].sort())) return err(409, 'LEAVE_SOURCE_PLAN', 'Her kaynak için tam bir karar gerekir.');
      for (const target of Object.values(handoff)) if (!opts.targets.some(t => t.device_id === target)) return err(409, 'LEAVE_TARGET', 'Devir hedefi geçersiz.');
      const handoffs = Object.entries(handoff).map(([source, to_device_id]) => ({ source, to_device_id }));
      S.sync.leave = { state: body?.force === true ? 'announced' : 'draining', baseline_pending: false, force: body?.force === true, queue_records: body?.force === true ? 0 : 4, seq: body?.force === true ? 1290 : null, handoffs, released: release };
      S.sync.leave_options = null;
      return ok({ handed_off: handoffs, leave: clone(S.sync.leave), released: release });
    });
    R('POST', '/v1/sync/leave-approve', ({ body }) => {
      const gate = needOwner(); if (gate) return gate;
      if (failing) return err(409, 'LEAVE_NOT_REQUESTED', 'Onaylanacak bir ayrılma isteği yok.');
      const req = S.sync.leave_requests.find(x => x.device_id === body?.device_id);
      if (!req) return err(409, 'LEAVE_NOT_REQUESTED', 'Onaylanacak bir ayrılma isteği yok.');
      if (req.state === 'handoff_pending') {
        // 1. aşama: verilebilen devirler verilir; cihazın ayrılma duyurusu gelmiş sayılır (2. aşama beklenir).
        const granted = req.pending_handoffs.filter(h => h.grantable).map(({ source, to_device_id }) => ({ source, to_device_id }));
        req.pending_handoffs = req.pending_handoffs.filter(h => !h.grantable);
        req.state = 'announced'; req.left_seq = 1290;
        return ok({ device_id: req.device_id, granted, revoked: null, taken_over: [] });
      }
      // 2. aşama: üye gruptan çıkarılır, anahtar dönemi yenilenir.
      const d = S.sync.devices.find(x => x.device_id === req.device_id);
      if (d) { d.status = 'revoked'; d.left = true; }
      S.sync.leave_requests = S.sync.leave_requests.filter(x => x !== req);
      return ok({ device_id: req.device_id, granted: [], revoked: revoked(req.device_id, req.name), taken_over: req.sources.slice(0, 1) });
    });
    R('PUT', '/v1/sync/push-target', ({ body }) => {
      const gate = needSync(); if (gate) return gate;
      if (failing) return err(409, 'SYNC_PUSH_SERVER', 'Sunucu cihaz belirlenemedi.');
      if (!/^https:\/\/[^\s?#@]+$/i.test(textOf(body?.url))) return err(400, 'SYNC_PUSH_URL', 'Adres kabul edilmedi.');
      S.sync.push = { url: body.url, server_device_id: textOf(body.server_device_id) || SERVER, server_status: 'active', acked_through: S.sync.push?.acked_through || 0 };
      return ok(clone(S.sync.push));
    });
    R('DELETE', '/v1/sync/push-target', () => { const gate = needSync(); if (gate) return gate; if (failing) return err(409, 'SYNC_FAILED', 'İşlem tamamlanamadı.'); S.sync.push = null; return none(); });

    // ---- ilk kurulum (6.9) --------------------------------------------------------------------------
    const normalizeCode = text => String(text ?? '').replace(/[-\s]/g, '').toUpperCase();
    const setupGate = (method, body) => {
      const gate = S.setup;
      if (method === 'GET') return ok({ setup_required: true, code_active: !gate.voided, ...(role === 'desktop' ? { instance_role: 'desktop' } : {}) });
      if (gate.voided) return err(403, 'SETUP_CODE_VOID', 'Kurulum kodu geçersiz.');
      if (Date.now() < gate.blockedUntil) return err(429, 'RATE_LIMITED', 'Çok fazla deneme.', { 'Retry-After': String(Math.ceil((gate.blockedUntil - Date.now()) / 1000)) });
      if (normalizeCode(body?.code) !== normalizeCode(SETUP_CODE)) {
        gate.failures += 1;
        if (gate.failures >= 20) gate.voided = true;
        else if (gate.failures >= 5) gate.blockedUntil = Date.now() + Math.min(300000, 5000 * 2 ** (gate.failures - 5));
        return err(403, gate.voided ? 'SETUP_CODE_VOID' : 'SETUP_CODE_WRONG', 'Kurulum kodu yanlış.');
      }
      if ([...String(body?.password ?? '')].length < 8) return err(400, 'ACCOUNT_PASSWORD_SHORT', 'Parola kısa.');
      S.setup = { required: false };
      S.locked = true;
      S.setup.last = { device_name: body.device_name ?? null, timezone: body.timezone ?? null };
      // Ö12-2: sunucu rolünde grup kurulumla birlikte kurulur (`&grup=yok` → eski yedek yol: grup kurulmaz).
      const groupNow = role === 'server' && options.grup !== 'yok';
      if (groupNow) S.sync = { enabled: true, owner: true, worker_on: true, folder: '/data/senkron', fingerprint: OWNER_FP, device_id: SELF, control_revision: 1, key_epoch: 1, devices: [dev(SELF, selfName(), 'server')], queue, worker: { scan_at: null, applied_total: 0, error: null }, waits: {}, halted: [], fork_revision: null, baseline: [], activitywatch_missing: 0, pairing: null, join: null, left_group: false, leave: null, leave_options: null, leave_requests: [], push: null };
      return ok(role === 'server' ? { recovery_key: SETUP_RECOVERY, sync_group: groupNow } : { recovery_key: SETUP_RECOVERY });
    };

    // ---- ana işleyici -------------------------------------------------------------------------------------
    async function handle(method, rawUrl, { body, headers } = {}) {
      if (delay) await new Promise(resolve => setTimeout(resolve, delay));
      const url = new URL(rawUrl, 'http://kapi.deneme');
      const path = url.pathname;
      if (method !== 'GET' && method !== 'HEAD') {
        const token = headers?.get ? headers.get('X-Kapi-CSRF') : headers?.['X-Kapi-CSRF'];
        if (token !== 'deneme') return err(403, 'FORBIDDEN', 'CSRF doğrulaması başarısız.');
      }
      if (path === '/v1/setup') return S.setup.required ? setupGate(method, body) : notFound();
      if (S.setup.required && path !== '/health') return err(503, 'SETUP_REQUIRED', 'Kurulum gerekli.');
      const open = path === '/health' || path === '/v1/panel/session' || path === '/v1/panel/login' || path === '/v1/stream';
      if (!open && !S.authenticated) return err(401, 'UNAUTHORIZED', 'Oturum yok.');
      for (const [m, re, fn] of routes) {
        if (m !== method) continue;
        const match = re.exec(path);
        if (match) return fn({ m: match, q: url.searchParams, body });
      }
      if (routes.some(([, re]) => re.test(path))) return err(405, 'METHOD_NOT_ALLOWED', 'Yöntem desteklenmiyor.');
      warn('KAPSANMAYAN UÇ', method, path);
      return err(404, 'NOT_FOUND', 'Bu uç mock tarafından kapsanmıyor.');
    }

    return { scenario, state: S, handle, helloPayload: () => ({ status: statusDoc(), now: nowState() }) };
  }

  root.__kapiMockFactory = createMock;
  root.__kapiMockScenarios = SCENARIOS;

  // ---- tarayıcı yapıştırması -------------------------------------------------------------------------------------
  if (typeof window === 'undefined' || !window.document || !window.fetch) return;
  const params = new URLSearchParams(location.search);
  // Tüm URL parametreleri seçeneğe aktarılır (createMock bilinmeyen anahtarları yok sayar).
  const mock = createMock(Object.fromEntries(params));
  window.__kapiMock = mock;
  try { document.cookie = 'kapi_csrf=deneme; path=/; SameSite=Strict'; } catch (e) { /* çerez yoksa istekler 403 alır */ }
  const realFetch = window.fetch.bind(window);

  window.fetch = async function (input, init = {}) {
    const request = typeof input === 'string' || input instanceof URL ? null : input;
    const raw = request ? request.url : String(input);
    let url;
    try { url = new URL(raw, location.href); } catch (e) { return realFetch(input, init); }
    const mocked = url.origin === location.origin && (url.pathname.startsWith('/v1/') || url.pathname === '/health');
    if (!mocked) return realFetch(input, init);
    const method = String(init.method || request?.method || 'GET').toUpperCase();
    let body;
    if (init.body !== undefined && init.body !== null) { try { body = JSON.parse(init.body); } catch (e) { body = undefined; } }
    const headers = new Headers(init.headers || request?.headers || {});
    const signal = init.signal;
    if (signal?.aborted) throw new DOMException('İstek iptal edildi', 'AbortError');
    const result = await mock.handle(method, url.pathname + url.search, { body, headers });
    if (signal?.aborted) throw new DOMException('İstek iptal edildi', 'AbortError');
    if (result.raw) {
      return new Response(result.raw.text, { status: result.raw.status, headers: result.raw.headers });
    }
    if (result.status === 204 || result.body === undefined) return new Response(null, { status: result.status || 204, headers: result.headers });
    return new Response(JSON.stringify(result.body), { status: result.status, headers: { 'Content-Type': 'application/json', ...(result.headers || {}) } });
  };

  const streams = new Set();
  mock.state.publish = () => { for (const es of streams) if (!es.closed && es.readyState === 1) es._emit('status', mock.helloPayload().status); };
  class FakeEventSource {
    constructor(url) {
      streams.add(this);
      this.url = url; this.readyState = 0; this.withCredentials = true; this.listeners = {}; this.onopen = null; this.onerror = null; this.closed = false;
      if (!String(url).startsWith('/v1/stream')) warn('EventSource beklenmeyen adres', url);
      setTimeout(() => {
        if (this.closed) return;
        this.readyState = 1;
        this.onopen?.({});
        this._emit('hello', mock.helloPayload());
      }, 30);
    }
    addEventListener(name, fn) { (this.listeners[name] ||= []).push(fn); }
    removeEventListener(name, fn) { this.listeners[name] = (this.listeners[name] || []).filter(x => x !== fn); }
    _emit(name, data) { for (const fn of this.listeners[name] || []) fn({ data: JSON.stringify(data) }); }
    close() { this.closed = true; this.readyState = 2; streams.delete(this); }
  }
  FakeEventSource.CONNECTING = 0; FakeEventSource.OPEN = 1; FakeEventSource.CLOSED = 2;
  window.EventSource = FakeEventSource;

  // Sayfanın kendisinde hangi senaryonun açık olduğu belli olsun (önizleme için).
  document.addEventListener('DOMContentLoaded', () => {
    const tag = document.createElement('div');
    tag.textContent = `DENEME DÜZENEĞİ · senaryo: ${mock.scenario} (yapay veri)`;
    tag.style.cssText = 'position:fixed;left:0;bottom:0;z-index:99999;font:11px/1.4 monospace;padding:2px 8px;background:#222;color:#ffd35a;opacity:.85;pointer-events:none;border-top-right-radius:6px';
    document.body.appendChild(tag);
  });
})(typeof window !== 'undefined' ? window : globalThis);
