import { L } from '../i18n.js';
import { date } from '../format.js';
import { el, text, card, button, actions, empty, errorBox, showError, submit } from './ui.js';

function formatBytes(value) {
  const bytes = Number(value);
  if (!Number.isFinite(bytes) || bytes < 0) return '—';
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  const kb = bytes / 1024;
  if (kb < 1024) return `${kb.toFixed(1)} KB`;
  const mb = kb / 1024;
  if (mb < 1024) return `${mb.toFixed(1)} MB`;
  return `${(mb / 1024).toFixed(2)} GB`;
}

function shaPrefix(value) {
  if (typeof value !== 'string' || !value) return '—';
  return value.slice(0, 12);
}

function jobLabel(kind) {
  if (kind === 'summary') return L('Özet hesaplama', 'Summary calculation');
  if (kind === 'media_enrich') return L('Medya zenginleştirme', 'Media enrichment');
  return text(kind);
}

function jobStateLabel(state) {
  if (state === 'running') return L('Çalışıyor', 'Running');
  if (state === 'idle') return L('Beklemede', 'Idle');
  return text(state);
}

function vaultStateLabel(vault) {
  if (vault === 'unlocked') return L('Açık', 'Unlocked');
  if (vault === 'locked') return L('Kilitli', 'Locked');
  return text(vault);
}

function backupErrorText(error) {
  if (error?.status === 403 && error?.code === 'PASSWORD_REQUIRED') {
    return L('Bu işlem için parolanla giriş yapman gerekiyor.', 'You need to sign in with your password for this action.');
  }
  const byStatus = {
    401: L('Oturum sona erdi. Yeniden giriş yap.', 'Your session has ended. Sign in again.'),
    403: L('İşlem doğrulanamadı. Sayfayı yenileyip yeniden dene.', 'The action couldn’t be verified. Refresh the page and try again.'),
    404: L('Yedek dosyası bulunamadı.', 'Backup file not found.'),
    409: L('Yedek için yeterli disk alanı yok.', 'Not enough disk space for the backup.'),
    413: L('Yedek boyut sınırını aşıyor.', 'The backup exceeds the size limit.'),
    422: L('Yedek doğrulanamadı: dosya şifresiz, bozuk veya güvenli değil.', 'Backup verification failed: the file is unencrypted, corrupt or unsafe.'),
    503: L('kapi kilitli. Yeniden giriş yap.', 'kapi is locked. Sign in again.'),
  };
  return byStatus[error?.status] ?? (error?.message || L('İşlem tamamlanamadı. Yeniden dene.', 'The action couldn’t be completed. Try again.'));
}

function kvRow(label, value) {
  return el('div', {}, el('dt', {}, label), el('dd', { class: 'mono' }, value));
}

function isStoragePayload(value) {
  return value && typeof value === 'object' && typeof value.db_bytes === 'number';
}

function isHealthPayload(value) {
  return value && typeof value === 'object' && typeof value.vault === 'string' && typeof value.status === 'string';
}

function isJobsPayload(value) {
  return value && typeof value === 'object' && Array.isArray(value.jobs);
}

export function systemCard(ctx) {
  let disposed = false;
  const alive = () => !disposed && !ctx.signal?.aborted;
  const details = el('dl', { class: 'kv' });
  const webhookWarning = el('p', { class: 'error', role: 'alert', hidden: true });
  const jobsBox = el('div', { class: 'system-jobs' });
  const status = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' }, L('Sistem durumu okunuyor…', 'Reading system status…'));
  const error = errorBox();
  const refresh = button(L('Yenile', 'Refresh'), () => load(true));

  function render(storage, health, jobs) {
    const rows = [];
    if (health) {
      rows.push(kvRow(L('Durum', 'Status'), health.status === 'ok' ? L('Sağlıklı', 'Healthy') : text(health.status)));
      rows.push(kvRow(L('Kasa', 'Vault'), vaultStateLabel(health.vault)));
      if (health.role) rows.push(kvRow(L('Rol', 'Role'), health.role === 'server' ? L('Sunucu', 'Server') : health.role === 'desktop' ? L('Masaüstü', 'Desktop') : text(health.role)));
    }
    if (health?.webhook_transport === 'init_failed') {
      webhookWarning.hidden = false;
      webhookWarning.textContent = L(
        'Webhook iletim istemcisi başlatılamadı; arka plan webhook teslimatları şu anda devre dışı.',
        'Webhook delivery client failed to initialize; background webhook deliveries are currently unavailable.',
      );
    } else {
      webhookWarning.hidden = true;
      webhookWarning.textContent = '';
    }
    const schemaVersion = storage?.schema_version ?? health?.schema_version;
    if (schemaVersion !== undefined && schemaVersion !== null) {
      rows.push(kvRow(L('Şema sürümü', 'Schema version'), String(schemaVersion)));
    }
    if (storage) {
      rows.push(kvRow(L('Veritabanı boyutu', 'Database size'), formatBytes(storage.db_bytes)));
      rows.push(kvRow(L('WAL boyutu', 'WAL size'), formatBytes(storage.wal_bytes)));
      rows.push(kvRow(L('Yedek sayısı / toplam', 'Backups count / total'), `${text(storage.backups_count, '0')} · ${formatBytes(storage.backups_total_bytes)}`));
      rows.push(kvRow(L('Olay sayısı', 'Events count'), text(storage.events_count, '0')));
      rows.push(kvRow(L('Medya öğesi sayısı', 'Media items count'), text(storage.media_items_count, '0')));
      rows.push(kvRow(L('İnceleme sayısı', 'Reviews count'), text(storage.reviews_count, '0')));
    }
    details.replaceChildren(...rows);

    if (jobs && jobs.jobs.length) {
      const items = jobs.jobs.filter(item => item && typeof item.kind === 'string').map(item => {
        const active = Number.isFinite(Number(item.active)) ? Number(item.active) : 0;
        return el('li', { class: 'health-row' },
          el('span', {}, jobLabel(item.kind)),
          el('span', { class: item.state === 'running' ? 'badge good' : 'badge' }, `${jobStateLabel(item.state)} · ${active}`));
      });
      jobsBox.replaceChildren(el('h3', {}, L('Arka plan işleri', 'Background jobs')), el('ul', { class: 'plain-list' }, ...items));
    } else {
      jobsBox.replaceChildren();
    }

    if (!rows.length && !(jobs && jobs.jobs.length)) {
      status.textContent = L('Sistem tanılama verisi kullanılamıyor.', 'System diagnostics are unavailable.');
    } else {
      status.textContent = '';
    }
  }

  let loadSeq = 0;
  async function load(manual = false) {
    if (!alive()) return;
    const seq = ++loadSeq;
    if (manual) {
      refresh.disabled = true;
      error.hidden = true;
      status.textContent = L('Yenileniyor…', 'Refreshing…');
    }
    try {
      const [storageRes, healthRes, jobsRes] = await Promise.allSettled([
        ctx.api('/v1/system/storage'),
        ctx.api('/v1/system/health'),
        ctx.api('/v1/system/jobs'),
      ]);
      if (!alive() || seq !== loadSeq) return;
      const storage = storageRes.status === 'fulfilled' && isStoragePayload(storageRes.value) ? storageRes.value : null;
      const health = healthRes.status === 'fulfilled' && isHealthPayload(healthRes.value) ? healthRes.value : null;
      const jobs = jobsRes.status === 'fulfilled' && isJobsPayload(jobsRes.value) ? jobsRes.value : null;
      render(storage, health, jobs);
      if (manual && !storage && !health && !jobs) {
        const failure = [storageRes, healthRes, jobsRes].find(res => res.status === 'rejected')?.reason;
        if (failure && failure.name !== 'AbortError') showError(error, new Error(backupErrorText(failure)));
      }
    } finally {
      if (alive() && seq === loadSeq) refresh.disabled = false;
    }
  }

  load(false);
  const node = card(L('Sistem tanılama', 'System diagnostics'),
    el('p', {}, L('Veritabanı ve yedek boyutları, kayıt sayıları, şema sürümü ve aktif arka plan işleri.', 'Database and backup sizes, record counts, schema version and active background jobs.')),
    status, error, webhookWarning, details, jobsBox, actions(refresh));
  return { node, dispose() { disposed = true; } };
}

export function backupsCard(ctx) {
  let disposed = false;
  const alive = () => !disposed && !ctx.signal?.aborted;
  const list = el('ul', { class: 'backup-list' });
  const status = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const error = errorBox();
  const createBtn = button(L('Yeni şifreli yedek oluştur', 'Create encrypted backup'), () => {
    if (!alive()) return;
    return submit(createBtn, error, async () => {
      status.textContent = L('Şifreli yedek oluşturuluyor…', 'Creating encrypted backup…');
      let result;
      try { result = await ctx.api('/v1/backups', { method: 'POST', body: { prune: true } }); }
      catch (failure) {
        status.textContent = '';
        throw failure.name === 'AbortError' ? failure : new Error(backupErrorText(failure));
      }
      if (!alive()) return;
      const created = result?.backup;
      const pruned = Number.isFinite(Number(result?.pruned)) ? Number(result.pruned) : 0;
      const summary = created
        ? L(`Yedek oluşturuldu: ${text(created.id)} (${formatBytes(created.size_bytes)})${pruned > 0 ? ` · ${pruned} eski yedek temizlendi.` : '.'}`, `Backup created: ${text(created.id)} (${formatBytes(created.size_bytes)})${pruned > 0 ? ` · ${pruned} old backup(s) pruned.` : '.'}`)
        : L('Şifreli yedek oluşturuldu.', 'Encrypted backup created.');
      status.textContent = summary;
      ctx.notify?.(summary);
      await load(false);
    });
  }, 'primary');
  const refresh = button(L('Listeyi yenile', 'Refresh list'), () => load(true));

  function renderBackupRow(entry) {
    const verifyResult = el('p', { class: 'hint backup-verify', role: 'status', 'aria-live': 'polite', hidden: true });
    const verifyBadge = el('span', { class: entry.verified ? 'badge good' : 'badge' }, entry.verified ? L('Doğrulandı', 'Verified') : L('Doğrulanmadı', 'Not verified'));
    const verifyBtn = button(L('Doğrula', 'Verify'), async () => {
      if (!alive() || verifyBtn.disabled) return;
      verifyBtn.disabled = true;
      verifyResult.hidden = false;
      verifyResult.textContent = L('Doğrulanıyor…', 'Verifying…');
      try {
        const res = await ctx.api(`/v1/backups/${encodeURIComponent(entry.id)}/verify`, { method: 'POST', body: {} });
        if (!alive()) return;
        const ok = Boolean(res?.ok);
        verifyBadge.className = ok ? 'badge good' : 'badge bad';
        verifyBadge.textContent = ok ? L('Doğrulandı', 'Verified') : L('Başarısız', 'Failed');
        const enc = res?.encrypted ? L('şifreli', 'encrypted') : L('şifresiz', 'unencrypted');
        const integrity = text(res?.integrity, ok ? 'ok' : '—');
        const events = text(res?.events_count, '0');
        verifyResult.textContent = ok
          ? L(`Bütünlük: ${integrity} · ${enc} · ${events} olay · SHA-256: ${shaPrefix(res?.sha256)}`, `Integrity: ${integrity} · ${enc} · ${events} events · SHA-256: ${shaPrefix(res?.sha256)}`)
          : L(`Doğrulama başarısız · bütünlük: ${integrity} · ${enc}`, `Verification failed · integrity: ${integrity} · ${enc}`);
      } catch (failure) {
        if (!alive() || failure?.name === 'AbortError') return;
        verifyResult.textContent = backupErrorText(failure);
      } finally {
        if (alive()) verifyBtn.disabled = false;
      }
    });
    return el('li', { class: 'backup-row' },
      el('div', { class: 'backup-meta' },
        el('strong', { class: 'mono' }, text(entry.id)),
        verifyBadge,
        el('p', { class: 'hint' }, L(`${date(entry.created_at)} · ${formatBytes(entry.size_bytes)} · SHA-256: ${shaPrefix(entry.sha256)}`, `${date(entry.created_at)} · ${formatBytes(entry.size_bytes)} · SHA-256: ${shaPrefix(entry.sha256)}`)),
        verifyResult),
      verifyBtn);
  }

  function renderList(entries) {
    if (!entries.length) {
      list.replaceChildren(el('li', {}, empty(L('Henüz şifreli yedek yok.', 'No encrypted backups yet.'))));
      return;
    }
    list.replaceChildren(...entries.filter(item => item && typeof item.id === 'string').map(renderBackupRow));
  }

  let loadSeq = 0;
  async function load(manual = false) {
    if (!alive()) return;
    const seq = ++loadSeq;
    if (manual) {
      refresh.disabled = true;
      error.hidden = true;
    }
    try {
      const response = await ctx.api('/v1/backups');
      if (!alive() || seq !== loadSeq) return;
      if (Array.isArray(response?.backups)) renderList(response.backups);
      else list.replaceChildren(el('li', {}, empty(L('Yedek listesi kullanılamıyor.', 'Backup list is unavailable.'))));
    } catch (failure) {
      if (!alive() || seq !== loadSeq || failure?.name === 'AbortError') return;
      if (manual || (failure?.status === 403 && failure?.code === 'PASSWORD_REQUIRED')) {
        showError(error, new Error(backupErrorText(failure)));
      }
      list.replaceChildren(el('li', {}, empty(L('Yedek listesi yüklenemedi.', 'Couldn’t load the backup list.'))));
    } finally {
      if (alive() && seq === loadSeq) refresh.disabled = false;
    }
  }

  load(false);
  const node = card(L('Şifreli yedekler', 'Encrypted backups'),
    el('p', {}, L('Kasanın şifreli yedeğini alabilir ve her yedeğin şifreleme, bütünlük ve olay sayısını doğrulayabilirsin.', 'Create an encrypted vault backup and verify each backup’s encryption, integrity and event count.')),
    actions(createBtn, refresh), status, error, list);
  return { node, dispose() { disposed = true; } };
}
