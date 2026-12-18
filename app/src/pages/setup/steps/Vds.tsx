import { Server } from 'lucide-react';
import { useState } from 'react';
import { setVdsReadMode, type ReadMode } from '../../../api/setup';
import { L } from '../../../lib/i18n';
import { JoinFlow, type JoinMode } from '../../vds/JoinFlow';
import { ReadModeChoice } from '../../vds/ReadModeChoice';
import { Frame } from '../ui';

/**
 * 5. VDS'ye bağlan (yalnız karşılamada "VDS'ye bağla" seçildiyse; K34). Kasa ve cihaz anahtarından sonra gelir, çünkü katılım
 * açık bir kasa ister. Kurulum oturumu parolasızdır: parça `noGuard` ile çalışır. Önce katılım, sonra okuma biçimi (varsayılan
 * önbellek). Vazgeçilirse kurulum yalnız bu bilgisayar olarak sürer.
 */
export function Vds({ joining, onDone, onSkip }: { joining: 'requested' | 'confirmed' | null; onDone: () => void; onSkip: () => void }) {
  const [connected, setConnected] = useState(false);
  const [mode, setMode] = useState<ReadMode>('cache');
  const [joinMode, setJoinMode] = useState<JoinMode>('auto');
  return (
    <Frame
      icon={<Server size={24} />}
      hue="games"
      title={connected ? L('Okuma biçimini seç', 'Choose the read mode') : L('VDS’ye bağlan', 'Connect to your server (VPS/VDS)')}
      lead={connected
        ? L('Bağlandın. Verini bu bilgisayardan nasıl göreceğini seç; sonradan VDS sayfasından değiştirebilirsin.', 'You are connected. Choose how this computer shows your data; you can change it later on the Server page.')
        : joinMode === 'resume'
          ? L('Bağlantı yarım kaldı; VDS panelinden yeni bir kod alıp yeniden yapıştır. “Baştan başla”yla tek kodlu bağlantıya dönebilirsin.', 'The connection was left unfinished; get a new code from your server’s panel and paste it again. “Start over” takes you back to the single-code connection.')
          : joinMode === 'manual'
            ? L('VDS panelinde Senkron sayfasından davet oluşturup adımları sırayla izle: davet, teklif, tamamlama ve adres. Her adımda VDS panelinde yapılacak şey yazılı. VDS’de kapi kurulu olmalı.', 'Create an invite on the Sync page of your server’s panel and follow the steps in order: invite, offer, completion and address. Each step says what to do on your server’s panel. kapi must already be installed on your server.')
            : L('VDS panelinde “Bilgisayarını bağla” bölümünden “Bağlantı kodu oluştur”la aldığın tek kodu yapıştır; gerisi kendiliğinden olur, panelde yalnız “Bilgisayarın parmak izi” ile “VDS’nin (sunucunun) parmak izi”ni buradakilerle karşılaştırıp “Onayla”ya basarsın. VDS’de kapi kurulu olmalı.', 'Paste the single code you get from “Create a connection code” in the “Connect your computer” section of your server’s panel; the rest happens by itself, and on the panel you only compare “Your computer’s fingerprint” and “Your server’s fingerprint” with the ones here and press “Approve”. kapi must already be installed on your server.')}
      actions={connected
        ? <button type="button" className="k-btn k-setup-primary" onClick={onDone}>{L('Devam', 'Continue')}</button>
        : <button type="button" className="k-setup-linkbtn" onClick={onSkip}>{L('Şimdilik atla, yalnız bu bilgisayar', 'Skip for now, this computer only')}</button>}
    >
      <JoinFlow joining={joining} onModeChange={setJoinMode} onConnected={() => setConnected(true)} />
      {connected && (
        <ReadModeChoice value={mode} onSelect={async (m) => { await setVdsReadMode(m); setMode(m); }} />
      )}
    </Frame>
  );
}
