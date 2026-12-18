import { Rocket } from 'lucide-react';
import { useEffect, useState } from 'react';
import { getSession } from '../../../api/endpoints';
import { L } from '../../../lib/i18n';
import { setupTiming } from '../timing';
import { Frame, Spinner } from '../ui';

/**
 * Bitişten sonra: çekirdek kapanıp normal çekirdek (systemd birimi) açılırken bekleme ekranı. Masaüstü kabuğu (7.4c)
 * pencereyi kendisi `/app/`'e götürür; kabuk yoksa (tarayıcı, harness) yeni çekirdek oturum bildirince biz gideriz,
 * o da olmazsa bir süre sonra elle geçiş bağlantısı çıkar.
 */
export function Done({ goto = (url: string) => window.location.assign(url), vds }: { goto?: (url: string) => void; vds?: boolean }) {
  const [manual, setManual] = useState(false);
  useEffect(() => {
    let live = true;
    const started = Date.now();
    const timer = setInterval(() => {
      if (Date.now() - started > setupTiming.manualAfterMs) setManual(true);
      getSession()
        .then((s) => { if (live && s.authenticated && s.kind !== 'setup') goto('/app/'); })
        .catch(() => undefined); // çekirdek kapanırken istekler düşer: beklenir
    }, setupTiming.readyPollMs);
    return () => { live = false; clearInterval(timer); };
  }, [goto]);
  return (
    <Frame icon={<Rocket size={24} />} hue="games" title={L('kapi başlatılıyor…', 'Starting kapi…')} lead={L('Kurulum bitti. Arka plan servisi başlatılıyor; uygulama birkaç saniye içinde açılır.', 'Setup is done. The background service is starting; the app opens in a few seconds.')}>
      <div className="k-setup-orbit" aria-hidden="true"><span /><span /><span /></div>
      <Spinner label={L('Servis hazırlanıyor…', 'Preparing the service…')} />
      {vds && <p className="k-setup-hint">{L('Bu bilgisayar VDS’ye bağlı. Okuma biçimini ya da bağlantıyı sonra uygulamadaki VDS sayfasından değiştirebilirsin.', 'This computer is connected to your server. You can change the read mode or the connection later on the Server page in the app.')}</p>}
      <p className="k-setup-hint">{L('Tepsideki kapi simgesinden her zaman açabilirsin.', 'You can always open kapi from its icon in the tray.')}</p>
      {manual && (
        <p className="k-setup-hint">
          {L('Pencere kendiliğinden açılmadı mı?', 'Did the window not open by itself?')}{' '}
          <a className="k-setup-linkbtn" href="/app/">{L('Uygulamaya git', 'Go to the app')}</a>
        </p>
      )}
    </Frame>
  );
}
