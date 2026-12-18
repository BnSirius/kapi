import { Check, CircleCheck, Info, PartyPopper } from 'lucide-react';
import { useState } from 'react';
import { isApiError } from '../../../api/errors';
import { finishSetup } from '../../../api/setup';
import { L } from '../../../lib/i18n';
import { describeSetupError } from '../errors';
import { Frame, More, Notice, Spinner } from '../ui';

export type DeviceKeyState = 'enrolled' | 'skipped' | 'unknown';

/**
 * 7. Özet ve bitir. Cihaz anahtarı kayıtsızsa (bilinçli atlama) `ack_no_device_key` gider; durum bilinmiyorsa
 * (devam eden kurulum) önce onaysız denenir, `SETUP_NEEDS_DEVICE_KEY_ACK` gelirse kullanıcıdan açıkça onay istenir.
 * Güncelleme denetimi bilgisi (K28, ILK-ACILIS §11.5) karar vermeden önce okunabilir olması için burada durur.
 */
export function Finish({ deviceKey, enabledTitles, vds, onBack, onDeviceKey, onFinished, onError }: {
  deviceKey: DeviceKeyState;
  enabledTitles: string[];
  /** Bu kurulumda bilgisayar bir VDS'ye bağlandı. */
  vds?: boolean;
  onBack: () => void;
  onDeviceKey: () => void;
  onFinished: () => void;
  onError: (e: unknown) => boolean;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [needAck, setNeedAck] = useState(false);

  async function finish(ack: boolean) {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      await finishSetup(ack ? { ack_no_device_key: true } : {});
      onFinished();
    } catch (err) {
      setBusy(false);
      if (isApiError(err) && err.code === 'SETUP_NEEDS_DEVICE_KEY_ACK') {
        setNeedAck(true);
        return;
      }
      if (!onError(err)) setError(describeSetupError(err, { action: 'finish' }));
    }
  }

  return (
    <Frame
      title={L('Her şey hazır', 'All set')}
      icon={<PartyPopper size={24} />}
      hue="usage"
      lead={L('Bitirdiğinde kapi arka plan servisini kurar ve uygulamayı açar. Bu sırada pencere kısa süre yanıt vermeyebilir.', 'When you finish, kapi installs its background service and opens the app. The window may briefly be unresponsive.')}
      actions={<>
        <button type="button" className="k-btn" onClick={onBack} disabled={busy}>{L('Geri', 'Back')}</button>
        <button type="button" className="k-btn k-setup-primary" onClick={() => finish(deviceKey === 'skipped' || needAck)} disabled={busy}>
          <Check size={15} aria-hidden="true" />{needAck ? L('Parolayla devam ediyorum, bitir', 'I’ll use my password, finish') : L('Kurulumu bitir', 'Finish setup')}
        </button>
        {busy && <Spinner label={L('Bitiriliyor…', 'Finishing…')} />}
      </>}
    >
      <ul className="k-setup-list k-setup-summary">
        <li className="k-setup-row" data-state="ok"><CircleCheck className="k-setup-row__icon" size={20} aria-hidden="true" /><div><p className="k-setup-row__title">{L('Kasa oluşturuldu', 'Vault created')}</p><p className="k-setup-row__text">{L('Kurtarma anahtarını kaydettin.', 'You saved the recovery key.')}</p></div></li>
        <li className="k-setup-row" data-state={deviceKey === 'enrolled' ? 'ok' : 'warn'}>
          <CircleCheck className="k-setup-row__icon" size={20} aria-hidden="true" />
          <div>
            <p className="k-setup-row__title">{deviceKey === 'enrolled' ? L('Otomatik açılış etkin', 'Automatic unlock on') : deviceKey === 'skipped' ? L('Parolayla devam', 'Continuing with password') : L('Otomatik açılış durumu bilinmiyor', 'Automatic unlock status unknown')}</p>
            <p className="k-setup-row__text">{deviceKey === 'enrolled' ? L('Oturum açınca kasa kendiliğinden açılır.', 'The vault opens by itself when you log in.') : L('kapi her açılışta parola ister; özetler parolayı girene kadar durur.', 'kapi will ask for your password at every start; summaries pause until you enter it.')}</p>
          </div>
        </li>
        {vds && (
          <li className="k-setup-row" data-state="ok">
            <CircleCheck className="k-setup-row__icon" size={20} aria-hidden="true" />
            <div><p className="k-setup-row__title">{L('VDS’ye bağlandı', 'Connected to your server (VPS/VDS)')}</p><p className="k-setup-row__text">{L('Verin VDS’de toplanır. Sonradan değiştirmek için uygulamadaki VDS sayfasına bak.', 'Your data is gathered on your server. To change this later, see the Server page in the app.')}</p></div>
          </li>
        )}
        <li className="k-setup-row" data-state={enabledTitles.length ? 'ok' : 'info'}>
          {enabledTitles.length ? <CircleCheck className="k-setup-row__icon" size={20} aria-hidden="true" /> : <Info className="k-setup-row__icon" size={20} aria-hidden="true" />}
          <div>
            <p className="k-setup-row__title">{enabledTitles.length ? L(`${enabledTitles.length} kaynak açık`, `${enabledTitles.length} source${enabledTitles.length === 1 ? '' : 's'} on`) : L('Kaynak bağlanmadı', 'No sources connected')}</p>
            <p className="k-setup-row__text">{enabledTitles.length ? enabledTitles.join(', ') : vds ? L('Hesap kaynaklarını VDS panelinde açarsın.', 'You turn on account sources on your server’s panel.') : L('Sonra panelin Kaynaklar sayfasından bağlayabilirsin.', 'You can connect them later on the panel’s Sources page.')}</p>
          </div>
        </li>
      </ul>
      <Notice tone="info" title={L('Güncelleme denetimi', 'Update check')}>
        <p>{L(
          'kapi, yeni sürüm çıkıp çıkmadığını günde bir kez GitHub’dan sorar; kasandaki hiçbir veri gönderilmez. Varsayılan açıktır, Ayarlar’dan kapatabilirsin.',
          'kapi asks GitHub once a day whether a new version is out; no vault data is sent. It is on by default and you can turn it off in Settings.',
        )}</p>
        <More summary={L('Ayrıntı', 'Details')}>
          <p>{L(
            'Bu istek GitHub’a IP adresini ve kapi’nin sürümünü gösterir; hesap ya da cihaz kimliği gitmez. Gelen bildirim kapi’nin içindeki açık anahtarla doğrulanır; doğrulanamazsa yok sayılır.',
            'The request shows GitHub your IP address and kapi’s version; no account or device ID is sent. The notice is verified with a public key built into kapi and ignored if it cannot be verified.',
          )}</p>
        </More>
      </Notice>
      {needAck && (
        <Notice tone="warn" title={L('Cihaz anahtarı kayıtlı değil', 'The device key is not saved')}>
          {L('kapi her açılışta parola isteyecek. Devam etmek için aşağıdaki düğmeyle onayla ya da cihaz anahtarını etkinleştirmeyi dene.', 'kapi will ask for the password at every start. Confirm with the button below, or try enabling the device key.')}
          <span><button type="button" className="k-setup-linkbtn" onClick={onDeviceKey}>{L('Cihaz anahtarı adımına git', 'Go to the device key step')}</button></span>
        </Notice>
      )}
      {error && <Notice tone="error">{error}</Notice>}
    </Frame>
  );
}
