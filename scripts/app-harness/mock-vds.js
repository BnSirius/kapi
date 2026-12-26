/* kapi özet uygulaması mock — VDS senkronizasyon, eşleşme (K34/K59) ve yerel kopya durumu. */
(function (root) {
  'use strict';

  /* Parmak izi: panel harness'ıyla (scripts/panel-harness/mock.js) aynı üretici ve tohumlar; 64 onaltılık hane, arayüzde 8'er karakterlik 8 grup. */
  const hex = (seed) => { let out = ''; for (let i = 0; out.length < 64; i++) out += ((seed * 2654435761 + i * 40503) >>> 0).toString(16).padStart(8, '0'); return out.slice(0, 64); };

  function createVdsHandler(ctx) {
    const { options, scenario, err, ok } = ctx;
    const vdsMode0 = ['local', 'pairing', 'vds'].indexOf(options.vds) >= 0 ? options.vds : 'local';
    const vdsSt = {
      mode: vdsMode0,
      joining: vdsMode0 === 'pairing' ? 'requested' : null,
      readMode: 'cache',
      elevated: false,
      origin: vdsMode0 === 'vds' ? 'https://vds.example.test' : null,
      copy: { imported_total: options.kopya === 'var' ? 42 : 0, through: options.kopya === 'var' ? 17 : 0 },
      auto: false,
      polls: 0,
    };
    const vdsNeedsPw = () => (scenario === 'yerel' || options.vdsparola === '1') && !vdsSt.elevated;
    const vdsBody = () => ({
      mode: vdsSt.mode,
      origin: vdsSt.origin,
      server_device_id: vdsSt.mode === 'vds' ? 'dev_srv00001' : null,
      server_status: vdsSt.mode === 'vds' ? 'active' : null,
      acked_through: vdsSt.mode === 'vds' ? 128 : null,
      push_error: null,
      joining: vdsSt.joining,
      read_mode: vdsSt.readMode,
      reads_from_vds: vdsSt.mode === 'vds' && vdsSt.readMode === 'cache',
      panel_grant: false,
      copy: {
        active: vdsSt.mode === 'vds' && vdsSt.readMode === 'full',
        last_attempt_at: vdsSt.copy.through ? 1764000000 : null,
        last_ok_at: vdsSt.copy.through ? 1764000000 : null,
        error: null,
        imported_total: vdsSt.copy.imported_total,
        through: vdsSt.copy.through,
        applied: vdsSt.mode === 'vds' ? vdsSt.copy.through : 0,
        total: vdsSt.mode === 'vds' && vdsSt.copy.through ? vdsSt.copy.through : null,
        percent: vdsSt.mode === 'vds' && vdsSt.copy.through ? 100 : null,
        complete: vdsSt.mode === 'vds' && vdsSt.copy.through > 0,
      },
    });

    function vdsHandle(method, path, body) {
      if (path === '/v1/panel/login' && method === 'POST') {
        if (!body || typeof body.password !== 'string') return err(400, 'FIELD_INVALID', 'geçersiz istek');
        if (body.password === 'yanlis') return err(401, 'UNAUTHORIZED', 'parola yanlış');
        vdsSt.elevated = true;
        return { status: 204, body: null, headers: {} };
      }
      if (path === '/v1/vds' && method === 'GET') return ok(vdsBody());
      if (path === '/v1/sync/status' && method === 'GET' && ['yok', 'normal', 'dolu'].includes(options.relay)) {
        const GIB = 1073741824;
        const relay = options.relay === 'dolu'
          ? { packets: 48200, bytes: 38 * GIB, disk_free_bytes: GIB, disk_total_bytes: 40 * GIB, near_full: true }
          : { packets: 3400, bytes: Math.round(1.2 * GIB), disk_free_bytes: 30 * GIB, disk_total_bytes: 40 * GIB, near_full: false };
        return ok({ enabled: true, folder: null, instance_role: 'server', join: null, left_group: false, pairing: null, push: null, ...(options.relay === 'yok' ? {} : { relay }) });
      }
      if (path === '/v1/vds/read-mode') {
        if (method === 'GET') return ok({ read_mode: vdsSt.readMode });
        if (method !== 'PUT') return undefined;
        if (vdsNeedsPw()) return err(403, 'PASSWORD_REQUIRED', 'Bu işlem parola ister.');
        if (!body || (body.read_mode !== 'cache' && body.read_mode !== 'full')) return err(400, 'FIELD_INVALID', 'geçersiz istek');
        vdsSt.readMode = body.read_mode;
        return ok({ read_mode: vdsSt.readMode });
      }
      if (path === '/v1/vds/copy' && method === 'DELETE') {
        if (vdsNeedsPw()) return err(403, 'PASSWORD_REQUIRED', 'Bu işlem parola ister.');
        if (vdsSt.readMode === 'full') return err(409, 'COPY_ACTIVE', 'tam kopya açık');
        const n = vdsSt.copy.imported_total;
        vdsSt.copy = { imported_total: 0, through: 0 };
        return ok({ events_removed: n * 20, usage_removed: n * 5, snapshots_removed: n ? 3 : 0, authors_reset: n ? 2 : 0 });
      }
      if (method === 'POST' && path === '/v1/sync/join-step') {
        if (vdsNeedsPw()) return err(403, 'PASSWORD_REQUIRED', 'Bu işlem parola ister.');
        if (!vdsSt.auto) return err(404, 'NOT_FOUND', 'bekleyen otomatik katılım yok');
        const sc = options.katilim || 'basari';
        vdsSt.polls++;
        if (sc === 'ulasilamaz' && vdsSt.polls <= 2) return err(503, 'VDS_UNAVAILABLE', 'VDS yanıt vermedi');
        const fail = code => { vdsSt.auto = false; vdsSt.joining = null; vdsSt.mode = 'local'; return ok({ state: 'failed', code }); };
        if (sc === 'reddedildi') return vdsSt.polls > 2 ? fail('PAIR_REJECTED') : ok({ state: 'waiting' });
        if (sc === 'doldu') return vdsSt.polls > 2 ? fail('PAIR_EXPIRED') : ok({ state: 'waiting' });
        if (sc === 'bilinmiyor') return vdsSt.polls > 2 ? fail('PAIR_UNKNOWN') : ok({ state: 'waiting' });
        if (vdsSt.polls < (sc === 'ulasilamaz' ? 5 : 4)) return ok({ state: 'waiting' });
        vdsSt.auto = false;
        vdsSt.joining = null;
        vdsSt.mode = 'vds';
        vdsSt.origin = 'https://vds.example.test';
        return ok({ state: 'done', head_revision: 3, key_epoch: 1, reconciled_sources: [], push: { url: vdsSt.origin, server_device_id: 'dev_srv00001', server_status: 'active', acked_through: 0 } });
      }
      if (method === 'POST' && (path === '/v1/sync/join' || path === '/v1/sync/join-confirm' || path === '/v1/sync/join-finish')) {
        if (vdsNeedsPw()) return err(403, 'PASSWORD_REQUIRED', 'Bu işlem parola ister.');
        if (!body || typeof body !== 'object') return err(400, 'FIELD_INVALID', 'geçersiz istek');
        if (path === '/v1/sync/join' && body.connect !== undefined) {
          if (typeof body.connect !== 'string' || !body.connect || body.invite !== undefined || body.fingerprint !== undefined) return err(400, 'FIELD_INVALID', 'geçersiz istek');
          if (body.connect === 'ulasilamaz') return err(503, 'VDS_UNAVAILABLE', 'VDS yanıt vermedi');
          if (body.connect === 'yanlis') return err(409, 'PAIR_UNKNOWN', 'VDS daveti tanımıyor');
          vdsSt.auto = true; vdsSt.polls = 0; vdsSt.joining = 'requested'; vdsSt.mode = 'pairing';
          return ok({ auto: true, request: 'KAPI-ISTEK-v1:AAAAAAAAAAAAAAAAAAAAAAAAAAAA', owner_fingerprint: hex(52), sign_fingerprint: hex(54), kx_fingerprint: hex(51), folder: null });
        }
        if (path === '/v1/sync/join') {
          if (!body.invite || !body.fingerprint) return err(400, 'SYNC_INPUT', 'geçersiz istek');
          if (body.fingerprint === 'yanlis') return err(409, 'PAIR_FINGERPRINT', 'parmak izi uyuşmuyor');
          vdsSt.joining = 'requested'; vdsSt.mode = 'pairing';
          return ok({ request: 'KAPI-ISTEK-v1:AAAAAAAAAAAAAAAAAAAAAAAAAAAA', owner_fingerprint: hex(52), sign_fingerprint: hex(54), kx_fingerprint: hex(51), folder: null });
        }
        if (path === '/v1/sync/join-confirm') {
          if (!body.offer) return err(400, 'SYNC_INPUT', 'geçersiz istek');
          if (vdsSt.joining !== 'requested') return err(409, 'PAIR_PHASE', 'sırayla ilerle');
          vdsSt.joining = 'confirmed';
          return ok({ confirm: 'KAPI-ONAY-v1:BBBBBBBBBBBBBBBBBBBBBBBBBBBB' });
        }
        if (!body.complete) return err(400, 'SYNC_INPUT', 'geçersiz istek');
        if (vdsSt.joining !== 'confirmed') return err(409, 'PAIR_PHASE', 'sırayla ilerle');
        vdsSt.joining = null;
        vdsSt.mode = 'local';
        return ok({ head_revision: 3, key_epoch: 1, reconciled_sources: [] });
      }
      if (method === 'PUT' && path === '/v1/sync/push-target') {
        if (vdsNeedsPw()) return err(403, 'PASSWORD_REQUIRED', 'Bu işlem parola ister.');
        const m = body && typeof body.url === 'string' ? /^https:\/\/([^/?#@\s]+)$/i.exec(body.url) : null;
        if (!m) return err(400, 'SYNC_PUSH_URL', 'adres kabul edilmedi');
        vdsSt.mode = 'vds';
        vdsSt.origin = 'https://' + m[1].toLowerCase();
        return ok({ url: vdsSt.origin, server_device_id: 'dev_srv00001', server_status: 'active', acked_through: 0 });
      }
      return undefined;
    }

    return { vdsHandle };
  }

  root.__kapiAppMockModules = root.__kapiAppMockModules || {};
  root.__kapiAppMockModules.vds = { hex, createVdsHandler };
})(typeof window !== 'undefined' ? window : globalThis);
