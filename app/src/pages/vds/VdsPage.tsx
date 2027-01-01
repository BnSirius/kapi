// "VDS" sayfası (K34, `/vds`): bu bilgisayarın VDS'ye bağlanması (B kipi), okuma biçimi ve indirilen kopyanın silinmesi.
// Uygulama parolasız salt okunur açılır; yazan eylemler `PASSWORD_REQUIRED` alırsa parola formu çıkar (gate.tsx).
// Katılım ve okuma biçimi parçaları (JoinFlow, ReadModeChoice) kurulum sihirbazında da kullanılsın diye bağımsızdır.
import { useState } from 'react';
import { deleteVdsCopy, getSyncRelay, getVds, setVdsReadMode, type ReadMode, type SyncRelay, type VdsCopyRemoved, type VdsStatus } from '../../api/setup';
import { isAbort } from '../../api/errors';
import { useQuery } from '../../api/useQuery';
import { formatRelative } from '../../lib/format';
import { L } from '../../lib/i18n';
import { Notice, Spinner } from '../setup/ui';
import '../setup/setup.css';
import './vds.css';
import { isGateCancelled, usePasswordGate, type Guard } from './gate';
import { JoinFlow } from './JoinFlow';
import { ReadModeChoice } from './ReadModeChoice';
import { bytesText, relayDisk, relayStoredText, statusCodeText, vdsErrorText } from './vdsText';

const SERVER_STATUS: Record<string, () => string> = {
  active: () => L('çalışıyor', 'running'),
  revoked: () => L('erişimi iptal edilmiş', 'access revoked'),
  left: () => L('gruptan ayrılmış', 'left the group'),
};
const serverStatusText = (s: string | null): string => (s ? (SERVER_STATUS[s]?.() ?? L('bilinmiyor', 'unknown')) : L('bilinmiyor', 'unknown'));
const when = (sec: number | null): string => (sec ? formatRelative(new Date(sec * 1000)) : L('henüz yok', 'not yet'));

export function VdsPage() {
  const q = useQuery<VdsStatus>('vds:status', (signal) => getVds({ signal }), { staleMs: 0 });
  // K47: `relay` yalnız sunucu rolünde gelir; hata (yetki, eski çekirdek) ya da alan yoksa bölüm çizilmez.
  const relayQ = useQuery<SyncRelay | null>('vds:relay', (signal) => getSyncRelay({ signal }).catch((e: unknown) => { if (isAbort(e)) throw e; return null; }), { staleMs: 0 });
  const { guard, gate } = usePasswordGate();
  const [joinOpen, setJoinOpen] = useState(false);
  const [addressOnly, setAddressOnly] = useState(false);
  const vds = q.data;

  return (
    <div className="k-page">
      <div className="k-vds">
        <p className="k-setup-lead">{L('Bu bilgisayarı kendi VDS’ine bağlayınca verin orada toplanır; bilgisayarın kapalıyken de VDS’te durur.', 'Connecting this computer to your own server (VPS/VDS) gathers your data there, so it stays available while this computer is off.')}</p>
        {gate}
        {q.loading && <Spinner label={L('Yükleniyor…', 'Loading…')} />}
        {!vds && q.error !== undefined && (
          <Notice tone="error" title={L('Durum alınamadı', 'Could not load the status')}>
            <p>{vdsErrorText(q.error)}</p>
            <div className="k-setup-actions"><button type="button" className="k-btn" onClick={q.refetch}>{L('Yeniden dene', 'Try again')}</button></div>
          </Notice>
        )}
        {vds && (
          <div className="k-vds-panels">
            <StatusCard vds={vds} onConnect={() => setJoinOpen(true)} onAddress={() => { setAddressOnly(true); setJoinOpen(true); }} />
            {(joinOpen || vds.mode === 'pairing') && (
              <section className="k-setup-card k-vds-join" aria-label={L('VDS’ye bağlan', 'Connect to your server')}>
                <p className="k-setup-card__title">{L('VDS’ye bağlan', 'Connect to your server')}</p>
                <JoinFlow key="join" joining={vds.joining} startAt={addressOnly ? 'address' : undefined} guard={guard} onChanged={q.refetch} onConnected={q.refetch} />
              </section>
            )}
            {relayQ.data && <RelayCard relay={relayQ.data} />}
            {vds.mode === 'vds' && (
              <>
                <section className="k-setup-card" aria-label={L('Okuma biçimi', 'Read mode')}>
                  <p className="k-setup-card__title">{L('Okuma biçimi', 'Read mode')}</p>
                  <ReadModeChoice
                    value={vds.read_mode}
                    onSelect={async (m: ReadMode) => {
                      await guard(() => setVdsReadMode(m));
                      q.refetch();
                    }}
                  />
                </section>
                <CopyCard vds={vds} guard={guard} onChanged={q.refetch} />
              </>
            )}
          </div>
        )}
      </div>
    </div>
  );
}

function originLabel(origin: VdsStatus['origin']) {
  if (origin) {
    try {
      const host = new URL(origin).host;
      if (host) return host;
    } catch {
      // Older or malformed status data can contain an invalid origin.
    }
  }
  return L('bilinmiyor', 'unknown');
}

function StatusCard({ vds, onConnect, onAddress }: { vds: VdsStatus; onConnect: () => void; onAddress: () => void }) {
  if (vds.mode === 'local') {
    return (
      <section className="k-setup-card" aria-label={L('Bağlantı durumu', 'Connection status')}>
        <p className="k-setup-card__title">{L('Bu bilgisayar bir VDS’ye bağlı değil', 'This computer is not connected to your server')}</p>
        <p className="k-setup-hint">{L('VDS panelinde bir bağlantı kodu oluşturup buraya yapıştıracaksın; sonra iki ekrandaki parmak izlerini karşılaştırıp panelde onaylayacaksın.', 'You will create a connection code on your server’s panel and paste it here; then you compare the fingerprints on both screens and approve on the panel.')}</p>
        <div className="k-setup-actions">
          <button type="button" className="k-btn k-setup-primary" onClick={onConnect}>{L('Bağlan', 'Connect')}</button>
          <button type="button" className="k-setup-linkbtn" onClick={onAddress}>{L('Gelişmiş: elle katılımı bitirdim, yalnız VDS adresini gireceğim', 'Advanced: I finished joining by hand, I only need to enter the server address')}</button>
        </div>
      </section>
    );
  }
  if (vds.mode === 'pairing') {
    return (
      <section className="k-setup-card" aria-label={L('Bağlantı durumu', 'Connection status')}>
        <p className="k-setup-card__title">{L('Bağlantı yarım kalmış', 'The connection is half done')}</p>
        <p className="k-setup-hint">{vds.joining === 'confirmed' ? L('Onay metnini üretmişsin; şimdi VDS’ten gelen tamamlamayı yapıştırman gerekiyor.', 'You created the confirmation; now paste the completion from your server.') : L('İsteğin oluşturulmuş; şimdi VDS’ten gelen teklifi yapıştırman gerekiyor.', 'Your request was created; now paste the offer from your server.')}</p>
      </section>
    );
  }
  return (
    <section className="k-setup-card" aria-label={L('Bağlantı durumu', 'Connection status')}>
      <p className="k-setup-card__title">{L('Bu bilgisayar bir VDS’ye bağlı', 'This computer is connected to your server')}</p>
      <dl className="k-vds-grid">
        <dt>{L('VDS adresi', 'Server address')}</dt>
        <dd>{originLabel(vds.origin)}</dd>
        <dt>{L('VDS durumu', 'Server state')}</dt>
        <dd>{serverStatusText(vds.server_status)}</dd>
        <dt>{L('Son gönderme', 'Last upload')}</dt>
        <dd>{vds.push_error ? <span role="alert">{statusCodeText(vds.push_error)}</span> : L('sorun yok', 'no problem')}</dd>
        <dt>{L('Okuma biçimi', 'Read mode')}</dt>
        <dd>{vds.read_mode === 'full' ? L('Tam kopya', 'Full copy') : L('Önbellek', 'Cache')}</dd>
        {vds.read_mode === 'full' && (
          <>
            <dt>{L('Kopya', 'Copy')}</dt>
            <dd>
              {vds.copy.active ? L('iniyor', 'downloading') : L('durdu', 'stopped')}
              {` · ${L('son başarılı', 'last success')}: ${when(vds.copy.last_ok_at)} · ${L('alınan paket', 'packages received')}: ${vds.copy.imported_total}`}
              {vds.copy.error && <span role="alert"> · {statusCodeText(vds.copy.error)}</span>}
            </dd>
          </>
        )}
      </dl>
      <p className="k-setup-hint">{L('Bu bilgisayar ActivityWatch ile veri topluyorsa VDS panelinde “ActivityWatch izni”ni çalıştırmayı unutma.', 'If this computer collects data with ActivityWatch, remember to run “ActivityWatch permission” on your server’s panel.')}</p>
    </section>
  );
}

function RelayCard({ relay }: { relay: SyncRelay }) {
  const disk = relayDisk(relay);
  return (
    <section className="k-setup-card" aria-label={L('VDS’de saklanan veri', 'Data stored on your server')} data-testid="relay-card" data-near-full={relay.near_full ? 'true' : 'false'}>
      <p className="k-setup-card__title">{L('VDS’de saklanan veri', 'Data stored on your server')}</p>
      <p className="k-vds-stored">{relayStoredText(relay)}</p>
      {relay.near_full && (
        <Notice tone="warn" title={L('VDS diski dolmak üzere', 'Your server’s disk is almost full')}>
          <p>{L('Veri kendiliğinden silinmez. Yer açmazsan yeni paketler kabul edilemeyebilir.', 'Data is not deleted automatically. If you do not free up space, new packages may not be accepted.')}</p>
        </Notice>
      )}
      {disk && (
        <div className="k-vds-disk" data-full={relay.near_full ? 'true' : 'false'}>
          <div
            className="k-vds-disk__bar"
            role="progressbar"
            aria-label={L('VDS disk doluluğu', 'Server disk usage')}
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={disk.percent}
            aria-valuetext={`%${disk.percent}`}
          >
            <span ref={(el) => el?.style.setProperty('--pct', `${disk.percent}%`)} />
          </div>
          <p className="k-setup-hint">{L(`Disk: ${bytesText(disk.used)} dolu, ${bytesText(disk.free)} boş (toplam ${bytesText(disk.total)})`, `Disk: ${bytesText(disk.used)} used, ${bytesText(disk.free)} free (${bytesText(disk.total)} total)`)}</p>
        </div>
      )}
    </section>
  );
}

function CopyCard({ vds, guard, onChanged }: { vds: VdsStatus; guard: Guard; onChanged: () => void }) {
  const [confirm, setConfirm] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [removed, setRemoved] = useState<VdsCopyRemoved | null>(null);
  const hasCopy = vds.copy.imported_total > 0 || vds.copy.through > 0;
  if (!hasCopy && !removed) return null;

  async function remove() {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      const r = await guard(() => deleteVdsCopy());
      setRemoved(r);
      setConfirm(false);
      onChanged();
    } catch (e) {
      if (!isGateCancelled(e)) setError(vdsErrorText(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <section className="k-setup-card" aria-label={L('Bu bilgisayardaki kopya', 'Copy on this computer')}>
      <p className="k-setup-card__title">{L('Bu bilgisayardaki kopya', 'Copy on this computer')}</p>
      {removed && (
        <Notice tone="ok" title={L('Kopya silindi', 'Copy deleted')}>
          {L(
            `${removed.events_removed} olay, ${removed.usage_removed} kullanım kaydı ve ${removed.snapshots_removed} anlık görüntü silindi; ${removed.authors_reset} kaynağın indirme konumu sıfırlandı.`,
            `${removed.events_removed} events, ${removed.usage_removed} usage records and ${removed.snapshots_removed} snapshots were deleted; the download position of ${removed.authors_reset} sources was reset.`,
          )}
        </Notice>
      )}
      {hasCopy && vds.read_mode === 'cache' && (
        <>
          <p className="k-setup-hint">{L('Daha önce tam kopya kullandığın için VDS’ten inen veri bu bilgisayarda duruyor. İstersen silebilirsin; VDS’teki veriye dokunulmaz. Önbellek biçiminde veri zaten VDS’ten okunur.', 'The data downloaded from your server while you used full copy is still on this computer. You can delete it; the data on your server is not touched. In cache mode data is read from your server anyway.')}</p>
          {!confirm && (
            <div className="k-setup-actions">
              <button type="button" className="k-btn" onClick={() => { setConfirm(true); setError(null); setRemoved(null); }}>{L('Bu bilgisayardaki kopyayı sil', 'Delete the copy on this computer')}</button>
            </div>
          )}
          {confirm && (
            <Notice tone="warn" title={L('Kopya silinsin mi?', 'Delete the copy?')}>
              <p>{L('VDS’ten inmiş veri bu bilgisayardan silinir. Bunu geri alamazsın; yalnız yeniden “Tam kopya”ya geçip baştan indirebilirsin. Bu bilgisayarın kendi topladığı veri silinmez.', 'The data downloaded from your server is deleted from this computer. You cannot undo it; you can only switch to “Full copy” again and download it from scratch. Data this computer collected itself is not deleted.')}</p>
              <div className="k-setup-actions">
                <button type="button" className="k-btn k-setup-primary" onClick={() => void remove()} disabled={busy}>{L('Evet, kopyayı sil', 'Yes, delete the copy')}</button>
                <button type="button" className="k-btn" onClick={() => setConfirm(false)} disabled={busy}>{L('Vazgeç', 'Cancel')}</button>
                {busy && <Spinner label={L('Siliniyor…', 'Deleting…')} />}
              </div>
            </Notice>
          )}
        </>
      )}
      {hasCopy && vds.read_mode === 'full' && (
        <p className="k-setup-hint">{L('Tam kopya açıkken kopya silinemez; hemen yeniden inerdi. Silmek istersen önce “Önbellek”e geç.', 'The copy cannot be deleted while full copy is on; it would download again at once. To delete it, switch to “Cache” first.')}</p>
      )}
      {error && <Notice tone="error">{error}</Notice>}
    </section>
  );
}
