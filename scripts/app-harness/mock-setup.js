/* kapi özet uygulaması mock — masaüstü ilk açılış kurulum sihirbazı (7.4a/7.4b). */
(function (root) {
  'use strict';

  const WIZ_STEPS = ['welcome', 'environment', 'password', 'recovery', 'device_key', 'sources', 'checks', 'finish'];
  const SKIPPABLE = ['device_key', 'sources', 'checks'];
  const KEY_FRESH = 'KDTQ-7H2M-WX4P-9RJN-C6VB-ZY3E-5AFG';
  const KEY_RENEWED = 'MN8C-4XQW-2ZLP-6VTR-HJ9D-3BYE-7UKS';
  const MUSIC = ['lastfm', 'listenbrainz', 'maloja', 'koito'];
  const SRC_NAMES = ['lastfm', 'listenbrainz', 'maloja', 'koito', 'trakt', 'steam', 'hardcover', 'activitywatch', 'superproductivity'];
  const SRC_FIELDS = {
    lastfm: ['username', 'api_key', 'poll_seconds'], listenbrainz: ['username', 'user_agent', 'poll_seconds'], maloja: ['base_url', 'api_key', 'poll_seconds'], koito: ['base_url', 'api_key', 'poll_seconds'],
    trakt: ['client_id', 'client_secret', 'poll_seconds'], steam: ['api_key', 'steamid64', 'poll_seconds'], hardcover: ['token', 'poll_seconds'],
    activitywatch: ['base_url', 'browser_apps', 'hostname', 'hyprland_listener', 'poll_seconds'], superproductivity: ['base_url', 'token', 'day_start_hour', 'timezone', 'poll_seconds'],
  };
  const SRC_TEST = { lastfm: ['username', 'api_key'], listenbrainz: ['username', 'user_agent'], maloja: ['base_url', 'api_key'], koito: ['base_url', 'api_key'], trakt: ['client_id', 'client_secret'], steam: ['api_key', 'steamid64'], hardcover: ['token'], activitywatch: ['base_url'], superproductivity: ['base_url', 'token'] };
  const SECRETS = ['api_key', 'token', 'client_id', 'client_secret', 'steamid64'];
  const KEY_OK = /^[A-Za-z_]+(\/[A-Za-z_+-]+)*$/;

  function exactKeys(body, allowed) { return !body || Object.keys(body).every(k => allowed.indexOf(k) >= 0); }

  function createSetupHandler(ctx) {
    const { options, nowMs, tsOf, err, ok, vdsHandle, onDone } = ctx;
    const wiz = {
      phase: ['fresh', 'resume', 'wizard'].indexOf(options.asama) >= 0 ? options.asama : 'fresh',
      ack: false, step: 'recovery', skipped: [], enrolled: false, keyTries: 0, finishedAt: 0,
      keyMode: ['var', 'yok', 'zaman', 'ikinci'].indexOf(options.anahtar) >= 0 ? options.anahtar : 'var',
      env: options.ortam === 'bos' ? 'bos' : 'tam',
      noSession: options.oturum === 'yok', createFails: options.kasa === 'hata', traktDenied: options.trakt === 'reddedildi',
      sources: {}, tmdb: { enabled: false, token: false }, media: { auto_enabled: true, music_enabled: false, user_agent: '' },
      timezone: 'UTC', deviceName: 'Masaüstü', traktPolls: 0, traktState: 'none',
    };
    if (wiz.phase !== 'fresh' && WIZ_STEPS.indexOf(options.adim) >= 0) { wiz.ack = true; wiz.step = options.adim; }
    SRC_NAMES.forEach(function (n) { wiz.sources[n] = { enabled: false, settings: {} }; });

    const srcStatus = n => { const on = wiz.sources[n].enabled; return { enabled: on, name: n, state: on ? 'ok' : 'off', reason: on && n === 'trakt' && wiz.traktState !== 'connected' ? 'trakt_auth_required' : null }; };
    const srcDetail = n => {
      const settings = { enabled: wiz.sources[n].enabled, poll_seconds: 60 };
      Object.keys(wiz.sources[n].settings).forEach(function (k) { if (SECRETS.indexOf(k) >= 0) settings[k + '_set'] = true; else settings[k] = wiz.sources[n].settings[k]; });
      return { settings, status: srcStatus(n) };
    };
    const wizPhase = () => (wiz.finishedAt && Date.now() - wiz.finishedAt > 1500 ? 'done' : wiz.phase);
    const stageErr = () => err(409, 'SETUP_STAGE', 'Bu adım kurulumun şu aşamasında yapılamaz.');
    const wizardState = () => ({ step: wiz.step, recovery_ack: wiz.ack, skipped: wiz.skipped.slice() });

    function mockSourceTest(n, body) {
      body = body || {};
      const have = k => (body[k] !== undefined ? body[k] : wiz.sources[n].settings[k]);
      if (n === 'activitywatch') return wiz.env === 'tam' ? { ok: true, reason: null, watchers: { window: true, afk: true, web: false } } : { ok: false, reason: 'aw_unreachable', watchers: { window: false, afk: false, web: false } };
      if (n === 'superproductivity') return wiz.env === 'bos' ? { ok: false, reason: 'superproductivity_unavailable' } : have('token') ? { ok: true, reason: null } : { ok: false, reason: 'superproductivity_auth_required' };
      if (n === 'lastfm') {
        if (!have('api_key')) return { has_history: false, latest_at: null, now_playing: false, ok: false, reason: 'lastfm_key_missing' };
        if (have('username') === 'hatali') return { has_history: false, latest_at: null, now_playing: false, ok: false, reason: 'lastfm_user_not_found' };
        return { has_history: true, latest_at: tsOf(new Date(nowMs - 3600000)).replace('Z', '.000000Z'), now_playing: false, ok: true, reason: null };
      }
      if (MUSIC.indexOf(n) >= 0) return { has_history: true, latest_at: tsOf(new Date(nowMs - 7200000)).replace('Z', '.000000Z'), ok: true, reason: null };
      if (n === 'steam') return have('api_key') && have('steamid64') ? { game_count: 12, library_visible: true, now_playing: false, ok: true, reason: null } : { game_count: null, library_visible: false, now_playing: false, ok: false, reason: 'steam_credentials_missing' };
      if (n === 'hardcover') return have('token') ? { ok: true, reason: null } : { ok: false, reason: 'hardcover_auth_required' };
      return { client_ok: !!have('client_id'), connected: wiz.traktState === 'connected', connected_ok: wiz.traktState === 'connected', ok: !!have('client_id'), reason: have('client_id') ? null : 'trakt_invalid_client', secret_checked: false };
    }

    function putSourceMock(n, body) {
      if (!body || typeof body !== 'object') return err(400, 'FIELD_TYPE', 'geçersiz istek');
      const allowed = SRC_FIELDS[n].concat(['enabled', 'backfill_on_first_enable', 'backfill_days', 'replace_music_source']);
      if (!exactKeys(body, allowed)) return err(400, 'FIELD_INVALID', 'geçersiz istek');
      if (body.backfill_on_first_enable !== undefined) {
        const modes = n === 'activitywatch' || n === 'trakt' ? ['none', 'days', 'all'] : MUSIC.indexOf(n) >= 0 ? ['none', 'days', 'all', 'previous_source'] : [];
        if (modes.indexOf(body.backfill_on_first_enable) < 0) return err(400, 'FIELD_INVALID', 'geçersiz istek');
        const max = n === 'activitywatch' ? 90 : 36500;
        if (body.backfill_on_first_enable === 'days' && !(body.backfill_days >= 1 && body.backfill_days <= max)) return err(400, 'FIELD_INVALID', 'geçersiz istek');
      }
      if (body.replace_music_source !== undefined && (body.replace_music_source !== true || MUSIC.indexOf(n) < 0)) return err(400, 'FIELD_INVALID', 'geçersiz istek');
      if (body.enabled === true && MUSIC.indexOf(n) >= 0) {
        const other = MUSIC.filter(m => m !== n && wiz.sources[m].enabled);
        if (other.length && !body.replace_music_source) return err(400, 'FIELD_INVALID', 'geçersiz istek');
        other.forEach(m => { wiz.sources[m].enabled = false; });
      }
      Object.keys(body).forEach(k => {
        if (k === 'enabled') wiz.sources[n].enabled = body[k] === true;
        else if (SRC_FIELDS[n].indexOf(k) >= 0) wiz.sources[n].settings[k] = body[k];
      });
      return ok(srcDetail(n));
    }

    function setupHandle(method, path, body) {
      const phase = wizPhase();
      if (phase === 'done') { onDone(); return undefined; }
      if (wiz.finishedAt) return err(503, 'SETUP_REQUIRED', 'kurulum gerekli');
      if (path === '/v1/app/session') {
        if (wiz.noSession) return ok({ authenticated: false, kind: null, locked: false });
        return ok({ authenticated: true, kind: 'setup', locked: phase === 'resume', read_only: false });
      }
      if (path === '/v1/setup' && method === 'GET') return ok({ code_active: false, mode: 'app', setup_required: true, stage: phase });
      if (wiz.noSession) return err(401, 'UNAUTHORIZED', 'yetkisiz erişim');
      if (path === '/v1/setup/environment' && method === 'GET') {
        const tam = wiz.env === 'tam';
        return ok({ keyring: { available: wiz.keyMode !== 'yok' }, systemd_user: { available: true }, activitywatch: { installed_hint: tam }, superproductivity: { installed_hint: tam } });
      }
      if (path === '/v1/setup' && method === 'POST') {
        if (phase !== 'fresh') return err(404, 'NOT_FOUND', 'bulunamadı');
        if (!body || typeof body !== 'object') return err(400, 'FIELD_TYPE', 'geçersiz istek');
        if (!exactKeys(body, ['password', 'device_name', 'timezone'])) return err(400, 'FIELD_UNKNOWN', 'geçersiz istek');
        if (typeof body.password !== 'string') return err(400, 'FIELD_TYPE', 'geçersiz istek');
        if (Array.from(body.password).length < 8) return err(400, 'ACCOUNT_PASSWORD_SHORT', 'Parola çok kısa');
        if (body.timezone !== undefined && !KEY_OK.test(body.timezone) && body.timezone !== 'UTC') return err(400, 'TIMEZONE_INVALID', 'Bilinmeyen saat dilimi.');
        if (wiz.createFails) return err(500, 'SETUP_FAILED', 'Kurulum tamamlanamadı; veri dizini izinlerini kontrol et.');
        wiz.phase = 'wizard'; wiz.ack = false; wiz.step = 'recovery'; wiz.deviceName = body.device_name || wiz.deviceName; wiz.timezone = body.timezone || 'UTC';
        return ok({ recovery_key: KEY_FRESH });
      }
      if (path === '/v1/setup/resume' && method === 'POST') {
        if (phase !== 'resume') return stageErr();
        if (!body || typeof body.password !== 'string') return err(400, 'FIELD_TYPE', 'geçersiz istek');
        if (body.password === 'yanlis') return err(401, 'UNAUTHORIZED', 'yetkisiz erişim');
        wiz.phase = 'wizard';
        return ok({ recovery_key: wiz.ack ? null : KEY_RENEWED });
      }
      if (path === '/v1/account/recovery-key' && method === 'POST') {
        if (phase !== 'wizard') return err(503, 'SETUP_REQUIRED', 'kurulum gerekli');
        if (!body || typeof body.password !== 'string') return err(400, 'ACCOUNT_INPUT', 'geçersiz istek');
        if (body.password === 'yanlis') return err(400, 'ACCOUNT_PASSWORD_WRONG', 'Parola yanlış');
        return ok({ recovery_key: KEY_RENEWED });
      }
      if (path === '/v1/setup/device-key' && method === 'POST') {
        if (phase !== 'wizard') return stageErr();
        wiz.keyTries++;
        if (wiz.keyMode === 'yok' || (wiz.keyMode === 'ikinci' && wiz.keyTries < 2)) return err(409, 'SETUP_KEYRING_UNAVAILABLE', 'Anahtar zinciri yok.');
        if (wiz.keyMode === 'zaman') return err(504, 'SETUP_KEYRING_TIMEOUT', 'Anahtar zinciri yanıt vermedi.');
        wiz.enrolled = true;
        return ok({ enrolled: true });
      }
      if (path === '/v1/setup/wizard') {
        if (phase !== 'wizard') return stageErr();
        if (method === 'GET') return ok(wizardState());
        if (method === 'PUT') {
          if (!body || !exactKeys(body, ['step', 'recovery_ack', 'skipped'])) return err(400, 'FIELD_UNKNOWN', 'geçersiz istek');
          if (body.step !== undefined) { if (WIZ_STEPS.indexOf(body.step) < 0) return err(400, 'FIELD_INVALID', 'geçersiz istek'); wiz.step = body.step; }
          if (body.recovery_ack !== undefined) { if (body.recovery_ack !== true) return err(400, 'FIELD_INVALID', 'geçersiz istek'); wiz.ack = true; }
          if (body.skipped !== undefined) { if (!Array.isArray(body.skipped) || body.skipped.some(x => SKIPPABLE.indexOf(x) < 0)) return err(400, 'FIELD_INVALID', 'geçersiz istek'); wiz.skipped = body.skipped.filter((x, i, a) => a.indexOf(x) === i); }
          return ok(wizardState());
        }
      }
      if (path === '/v1/setup/finish' && method === 'POST') {
        if (phase !== 'wizard') return stageErr();
        if (!exactKeys(body, ['ack_no_device_key'])) return err(400, 'FIELD_UNKNOWN', 'geçersiz istek');
        if (!wiz.enrolled && !(body && body.ack_no_device_key === true)) return err(409, 'SETUP_NEEDS_DEVICE_KEY_ACK', 'Cihaz anahtarı kayıtlı değil; parolayla devam etmeyi onayla.');
        wiz.finishedAt = Date.now();
        return ok({ finished: true, device_key: wiz.enrolled });
      }
      if (path.indexOf('/v1/setup') === 0) return err(404, 'NOT_FOUND', 'bulunamadı');
      const sm = /^\/v1\/sources\/([^/]+)(\/test)?$/.exec(path);
      const allowed = (method === 'GET' && (path === '/v1/sources' || path === '/v1/settings' || path === '/v1/device' || path === '/v1/media/config' || path === '/v1/sources/trakt/auth'))
        || (method === 'PUT' && (path === '/v1/settings' || path === '/v1/device' || path === '/v1/media/config'))
        || (method === 'POST' && (path === '/v1/sources/trakt/auth' || path === '/v1/media/tmdb/test')) || (!!sm && (sm[2] ? method === 'POST' : method === 'GET' || method === 'PUT'));
      const vdsAllowed = (method === 'GET' && (path === '/v1/vds' || path === '/v1/vds/read-mode' || path === '/v1/sync/status'))
        || (method === 'POST' && (path === '/v1/sync/join' || path === '/v1/sync/join-step' || path === '/v1/sync/join-confirm' || path === '/v1/sync/join-finish'))
        || (method === 'PUT' && (path === '/v1/sync/push-target' || path === '/v1/vds/read-mode'));
      if (vdsAllowed && phase === 'wizard') { const vr = vdsHandle(method, path, body); if (vr) return vr; }
      if (!allowed) return phase === 'wizard' ? err(403, 'PASSWORD_REQUIRED', 'Bu işlem parola ister.') : err(503, 'SETUP_REQUIRED', 'kurulum gerekli');
      if (phase !== 'wizard') return err(503, 'SETUP_REQUIRED', 'kurulum gerekli');
      if (path === '/v1/sources') return ok(SRC_NAMES.map(n => ({ enabled: wiz.sources[n].enabled, name: n, status: srcStatus(n) })));
      if (path === '/v1/sources/trakt/auth') {
        if (method === 'POST') { wiz.traktPolls = 0; wiz.traktState = 'pending'; return ok({ expires_in: 600, user_code: '5AF3C0DE', verification_url: 'https://trakt.tv/activate' }); }
        if (wiz.traktState === 'pending') { wiz.traktPolls++; if (wiz.traktPolls >= 2) wiz.traktState = wiz.traktDenied ? 'expired' : 'connected'; }
        return ok({ reason: wiz.traktState === 'expired' ? 'trakt_auth_denied' : null, state: wiz.traktState });
      }
      if (sm) {
        const n = sm[1];
        if (SRC_NAMES.indexOf(n) < 0) return err(404, 'NOT_FOUND', 'bulunamadı');
        if (sm[2]) { if (!exactKeys(body, SRC_TEST[n])) return err(400, 'FIELD_INVALID', 'geçersiz istek'); return ok(mockSourceTest(n, body)); }
        return method === 'GET' ? ok(srcDetail(n)) : putSourceMock(n, body);
      }
      if (path === '/v1/media/config') {
        if (method === 'PUT') {
          if (!exactKeys(body, ['auto_enabled', 'igdb_client_id', 'igdb_client_secret', 'igdb_enabled', 'music_enabled', 'tmdb_enabled', 'tmdb_token', 'user_agent'])) return err(400, 'FIELD_INVALID', 'geçersiz istek');
          wiz.tmdb.enabled = body.tmdb_enabled === true; wiz.media.music_enabled = body.music_enabled === true; wiz.media.user_agent = body.user_agent || '';
          if (body.auto_enabled !== undefined) wiz.media.auto_enabled = body.auto_enabled;
          if (typeof body.igdb_enabled === 'boolean') wiz.media.igdb_enabled = body.igdb_enabled;
          if (typeof body.igdb_client_id === 'string' && body.igdb_client_id && typeof body.igdb_client_secret === 'string' && body.igdb_client_secret) wiz.media.igdb_configured = true;
          if (typeof body.tmdb_token === 'string' && body.tmdb_token) wiz.tmdb.token = true; else if (body.tmdb_token === null) wiz.tmdb.token = false;
        }
        return ok({ artist_image_supported: true, auto: { last_error: null, last_limited: null, last_rejected_host: null, last_results: { not_found: 0, ready: 0, ready_no_cover: 0, unavailable: {} }, last_round_at: null, last_round_processed: 0, total_processed: 0, total_results: { not_found: 0, ready: 0, ready_no_cover: 0, unavailable: {} } }, auto_enabled: wiz.media.auto_enabled, default_user_agent: 'kapi/0.1.0 (https://github.com/BnSirius/kapi)', igdb_configured: !!wiz.media.igdb_configured, igdb_enabled: !!wiz.media.igdb_enabled, music_enabled: wiz.media.music_enabled, tmdb_enabled: wiz.tmdb.enabled, tmdb_token_set: wiz.tmdb.token, user_agent: wiz.media.user_agent });
      }
      if (path === '/v1/media/tmdb/test') return wiz.tmdb.token ? ok({ ok: true }) : ok({ ok: false, reason: 'upstream_error' });
      if (path === '/v1/settings') {
        if (method === 'PUT') { if (!body || !exactKeys(body, ['timezone']) || typeof body.timezone !== 'string') return err(400, 'FIELD_INVALID', 'geçersiz istek'); wiz.timezone = body.timezone; }
        return ok({ timezone: wiz.timezone });
      }
      if (path === '/v1/device') {
        if (method === 'PUT') { if (!body || !exactKeys(body, ['name']) || typeof body.name !== 'string') return err(400, 'FIELD_INVALID', 'geçersiz istek'); wiz.deviceName = body.name; }
        return ok({ id: 'dev_mock0001', name: wiz.deviceName });
      }
      return err(404, 'NOT_FOUND', 'bulunamadı');
    }

    return { isFinished: () => wiz.finishedAt > 0, setupHandle };
  }

  root.__kapiAppMockModules = root.__kapiAppMockModules || {};
  root.__kapiAppMockModules.setup = { createSetupHandler };
})(typeof window !== 'undefined' ? window : globalThis);
