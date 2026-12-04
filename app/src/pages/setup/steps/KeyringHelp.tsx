import { L } from '../../../lib/i18n';
import { CopyLine, More } from '../ui';

/** Dağıtım ailesine göre anahtar zinciri kurulum komutları (sihirbaz ve onarım ekranı ortak kullanır). */
export const KEYRING_INSTALL: ReadonlyArray<{ family: string; command: string }> = [
  { family: 'Arch / CachyOS / Manjaro', command: 'sudo pacman -S gnome-keyring libsecret' },
  { family: 'Debian / Ubuntu / Mint', command: 'sudo apt install gnome-keyring libsecret-tools' },
  { family: 'Fedora', command: 'sudo dnf install gnome-keyring libsecret' },
];

export function KeyringHelp({ open = true }: { open?: boolean }) {
  return (
    <More summary={L('Anahtar zincirini nasıl kurarım?', 'How do I install a keyring?')} open={open}>
      <p>{L('Bir terminal aç, dağıtımına uyan satırı kopyalayıp çalıştır. Bitince bu ekrana dönüp “Yeniden dene”ye bas; olmazsa oturumu kapatıp açmak gerekebilir.', 'Open a terminal and run the line for your distribution. When it finishes, come back here and press “Try again”; you may need to log out and in.')}</p>
      <div className="k-setup-presets">
        {KEYRING_INSTALL.map((k) => (
          <div key={k.family}>
            <p className="k-setup-presets__name">{k.family}</p>
            <CopyLine text={k.command} label={k.family} />
          </div>
        ))}
      </div>
    </More>
  );
}
