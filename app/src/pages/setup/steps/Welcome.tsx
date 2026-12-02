import { Frame, Notice } from '../ui';
import { L } from '../../../lib/i18n';

/** 0. Karşılama: ne kurulacak; "yalnız bu bilgisayar". Sunucuya bağlanma (7.6) henüz yok, pasif not olarak durur. */
export function Welcome({ onNext }: { onNext: () => void }) {
  return (
    <Frame
      title={L('kapi’ye hoş geldin', 'Welcome to kapi')}
      lead={L(
        'kapi, dinlediklerin, izlediklerin, oynadıkların ve çalıştıkların kendi bilgisayarında, şifreli bir kasada toplar. Kurulum birkaç dakika sürer ve istediğin an bırakıp kaldığın yerden sürdürebilirsin.',
        'kapi gathers what you listen to, watch, play and work on into an encrypted vault on your own computer. Setup takes a few minutes and you can stop and pick up where you left off.',
      )}
      actions={<button type="button" className="k-btn k-setup-primary" onClick={onNext}>{L('Bu bilgisayara kur', 'Set up on this computer')}</button>}
    >
      <ul className="k-setup-list">
        <li className="k-setup-row"><div><p className="k-setup-row__title">{L('1. Kasa ve parola', '1. Vault and password')}</p><p className="k-setup-row__text">{L('Verin diskte yalnız şifreli durur. Parolayı ve kurtarma anahtarını sen belirlersin.', 'Your data sits on disk encrypted only. You choose the password and get a recovery key.')}</p></div></li>
        <li className="k-setup-row"><div><p className="k-setup-row__title">{L('2. Otomatik açılış', '2. Automatic unlock')}</p><p className="k-setup-row__text">{L('Kasa oturum açınca kendiliğinden açılır (anahtar zincirin sayesinde). İstersen parolayla devam edersin.', 'The vault opens by itself when you log in (via your keyring). Or you can keep using your password.')}</p></div></li>
        <li className="k-setup-row"><div><p className="k-setup-row__title">{L('3. Kaynaklar', '3. Sources')}</p><p className="k-setup-row__text">{L('Last.fm, Trakt, Steam, ActivityWatch ve diğerleri. Yalnız şimdi istediklerini aç; kalanı sonra panelden bağlarsın.', 'Last.fm, Trakt, Steam, ActivityWatch and more. Turn on only what you want now; connect the rest later in the panel.')}</p></div></li>
      </ul>
      <Notice tone="info" title={L('Yalnız bu bilgisayar', 'This computer only')}>
        {L('Verin bu bilgisayarda kalır. Bir sunucuya bağlanma seçeneği (VDS) sonraki bir sürümde gelecek.', 'Your data stays on this computer. Connecting to a server (VDS) will come in a later version.')}
      </Notice>
    </Frame>
  );
}
