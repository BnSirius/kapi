import { Server } from 'lucide-react';
import { useState } from 'react';
import { setVdsReadMode, type ReadMode } from '../../../api/setup';
import { L } from '../../../lib/i18n';
import { JoinFlow } from '../../vds/JoinFlow';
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
  return (
    <Frame
      icon={<Server size={24} />}
      hue="games"
      title={connected ? L('Okuma biçimini seç', 'Choose the read mode') : L('VDS’ye bağlan', 'Connect to the VDS')}
      lead={connected
        ? L('Bağlandın. Verini bu bilgisayardan nasıl göreceğini seç; sonradan VDS sayfasından değiştirebilirsin.', 'You are connected. Choose how this computer shows your data; you can change it later on the VDS page.')
        : L('VDS panelini açıp birkaç kopyala-yapıştır adımı yapacaksın; her adımda ne yapacağın yazıyor. VDS’de kapi kurulu olmalı.', 'You will open the VDS panel and do a few copy-paste steps; each step says what to do. kapi must already be installed on the VDS.')}
      actions={connected
        ? <button type="button" className="k-btn k-setup-primary" onClick={onDone}>{L('Devam', 'Continue')}</button>
        : <button type="button" className="k-setup-linkbtn" onClick={onSkip}>{L('Şimdilik atla, yalnız bu bilgisayar', 'Skip for now, this computer only')}</button>}
    >
      <JoinFlow joining={joining} onConnected={() => setConnected(true)} />
      {connected && (
        <ReadModeChoice value={mode} onSelect={async (m) => { await setVdsReadMode(m); setMode(m); }} />
      )}
    </Frame>
  );
}
