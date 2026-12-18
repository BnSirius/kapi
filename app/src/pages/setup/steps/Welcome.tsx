import { ArrowRight, Laptop, Server, Sparkles } from 'lucide-react';
import { useState } from 'react';
import { Frame, Spinner } from '../ui';
import { L } from '../../../lib/i18n';

/** 0. Karşılama: ne kurulacak ve verinin nerede duracağı ("yalnız bu bilgisayar" ya da "VDS'ye bağla"; K34). */
export function Welcome({ onNext }: { onNext: (vds: boolean) => void | Promise<void> }) {
  const [busy, setBusy] = useState(false);
  const [vds, setVds] = useState(false);
  async function next() {
    if (busy) return;
    setBusy(true);
    try { await onNext(vds); } finally { setBusy(false); }
  }
  const cards: Array<{ vds: boolean; title: string; text: string }> = [
    {
      vds: false,
      title: L('Yalnız bu bilgisayar', 'This computer only'),
      text: L('Verin bu bilgisayarda kalır. İstersen sonra VDS sayfasından bağlanırsın.', 'Your data stays on this computer. You can connect to your server (VPS/VDS) later from the Server page.'),
    },
    {
      vds: true,
      title: L('VDS’ye bağla', 'Connect to your server'),
      text: L('Verin kendi sunucunda (VDS) durur; bu bilgisayar ActivityWatch gibi yerel verileri oraya gönderir. VDS’de kapi kurulu olmalı.', 'Your data lives on your own server; this computer sends local data such as ActivityWatch to it. kapi must already be installed on your server.'),
    },
  ];
  const road = [
    { title: L('Kasa ve parola', 'Vault and password'), text: L('Verin diskte yalnız şifreli durur. Parolayı ve kurtarma anahtarını sen belirlersin.', 'Your data sits on disk encrypted only. You choose the password and get a recovery key.') },
    { title: L('Otomatik açılış', 'Automatic unlock'), text: L('Kasa oturum açınca kendiliğinden açılır (anahtar zincirin sayesinde). İstersen parolayla devam edersin.', 'The vault opens by itself when you log in (via your keyring). Or you can keep using your password.') },
    vds
      ? { title: L('VDS ve kaynaklar', 'Your server and sources'), text: L('VDS’ye tek bir bağlantı koduyla bağlanırsın; panelde parmak izlerini karşılaştırıp onaylarsın. Last.fm, Trakt gibi hesap kaynaklarını VDS panelinde açarsın; burada yalnız bu bilgisayardaki ActivityWatch ve Super Productivity kalır.', 'You connect to your server with a single connection code; on the panel you compare the fingerprints and approve. You turn on account sources like Last.fm and Trakt on your server’s panel; only ActivityWatch and Super Productivity on this computer remain here.') }
      : { title: L('Kaynaklar', 'Sources'), text: L('Last.fm, Trakt, Steam, ActivityWatch ve diğerleri. Yalnız şimdi istediklerini aç; kalanı sonra panelden bağlarsın.', 'Last.fm, Trakt, Steam, ActivityWatch and more. Turn on only what you want now; connect the rest later in the panel.') },
  ];
  return (
    <Frame
      title={L('kapi’ye hoş geldin', 'Welcome to kapi')}
      icon={<Sparkles size={24} />}
      lead={L(
        'kapi, dinlediklerin, izlediklerin, oynadıkların ve çalıştıkların şifreli bir kasada toplar. Kurulum birkaç dakika sürer ve istediğin an bırakıp kaldığın yerden sürdürebilirsin.',
        'kapi gathers what you listen to, watch, play and work on into an encrypted vault. Setup takes a few minutes and you can stop and pick up where you left off.',
      )}
      actions={<><button type="button" className="k-btn k-setup-primary" onClick={next} disabled={busy}>{vds ? L('VDS’ye bağlanarak kur', 'Set up and connect to your server') : L('Bu bilgisayara kur', 'Set up on this computer')}<ArrowRight size={16} aria-hidden="true" /></button>{busy && <Spinner label={L('Bilgisayar denetleniyor…', 'Checking this computer…')} />}</>}
    >
      <p className="k-setup-hero" aria-hidden="true">
        {L('Tek kasada: ', 'One vault for ')}
        <em data-source="music">{L('müzik', 'music')}</em>, <em data-source="watch">{L('dizi ve film', 'shows and films')}</em>, <em data-source="games">{L('oyun', 'games')}</em>, <em data-source="books">{L('kitap', 'books')}</em>, <em data-source="usage">{L('ekran süresi', 'screen time')}</em> {L('ve', 'and')} <em data-source="work">{L('çalışma', 'work')}</em>.
      </p>
      <fieldset className="k-setup-where" disabled={busy}>
        <legend>{L('Verin nerede dursun?', 'Where should your data live?')}</legend>
        {cards.map((c) => (
          <label key={String(c.vds)} className="k-setup-choice" data-checked={vds === c.vds ? 'true' : undefined}>
            <input type="radio" name="k-setup-where" value={c.vds ? 'vds' : 'local'} checked={vds === c.vds} onChange={() => setVds(c.vds)} />
            <span className="k-setup-choice__icon" aria-hidden="true">{c.vds ? <Server size={20} /> : <Laptop size={20} />}</span>
            <span className="k-setup-choice__title">{c.title}</span>
            <span className="k-setup-choice__text">{c.text}</span>
          </label>
        ))}
      </fieldset>
      <ol className="k-setup-road" aria-label={L('Neler yapacağız', 'What we will do')}>
        {road.map((r, i) => (
          <li key={i}>
            <span className="k-setup-road__n" aria-hidden="true">0{i + 1}</span>
            <p className="k-setup-road__title">{r.title}</p>
            <p className="k-setup-road__text">{r.text}</p>
          </li>
        ))}
      </ol>
    </Frame>
  );
}
