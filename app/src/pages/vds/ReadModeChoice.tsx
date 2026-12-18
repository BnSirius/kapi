// Okuma biçimi seçimi (K31): "Önbellek" ya da "Tam kopya". Yeniden kullanılabilir: kaydetme `onSelect` ile dışarıdan gelir
// (sayfa parola kapısıyla, sihirbaz doğrudan çağırır). `full`'a geçiş kayıtlı yanıt önbelleğini siler; önce açıkça onaylanır.
import { useState } from 'react';
import type { ReadMode } from '../../api/setup';
import { L } from '../../lib/i18n';
import { Notice, Spinner } from '../setup/ui';
import './vds.css';
import { isGateCancelled } from './gate';
import { vdsErrorText } from './vdsText';

export function ReadModeChoice({ value, onSelect, disabled }: { value: ReadMode; onSelect: (mode: ReadMode) => Promise<void>; disabled?: boolean }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [confirmFull, setConfirmFull] = useState(false);

  async function apply(mode: ReadMode) {
    setBusy(true);
    setError(null);
    try {
      await onSelect(mode);
      setConfirmFull(false);
    } catch (e) {
      if (!isGateCancelled(e)) setError(vdsErrorText(e));
    } finally {
      setBusy(false);
    }
  }

  function pick(mode: ReadMode) {
    if (busy || disabled || mode === value) return;
    if (mode === 'full') {
      setError(null);
      setConfirmFull(true);
    } else {
      setConfirmFull(false);
      void apply('cache');
    }
  }

  const cards: Array<{ mode: ReadMode; title: string; text: string }> = [
    {
      mode: 'cache',
      title: L('Önbellek (önerilen)', 'Cache (recommended)'),
      text: L('Veri VDS’den istenir, son hali bu bilgisayarda şifreli saklanır; internet yokken “güncel değil” diye gösterilir.', 'Data is requested from your server and the latest copy is kept encrypted on this computer; without internet it is shown as “not up to date”.'),
    },
    {
      mode: 'full',
      title: L('Tam kopya', 'Full copy'),
      text: L('Bütün veri bu bilgisayara da iner; internetsiz tam çalışır, daha çok yer kaplar.', 'All the data is downloaded to this computer too; it works fully offline but takes more space.'),
    },
  ];

  return (
    <div className="k-vds-readmode">
      <fieldset className="k-vds-choices" disabled={busy || disabled}>
        <legend className="k-setup-label">{L('Veriyi nasıl göreceksin?', 'How do you want to see your data?')}</legend>
        {cards.map((c) => (
          <label key={c.mode} className="k-vds-choice" data-checked={value === c.mode ? 'true' : undefined}>
            <input type="radio" name="k-vds-readmode" value={c.mode} checked={value === c.mode} onChange={() => pick(c.mode)} />
            <span className="k-vds-choice__body">
              <span className="k-vds-choice__title">{c.title}</span>
              <span className="k-vds-choice__text">{c.text}</span>
            </span>
          </label>
        ))}
      </fieldset>
      {confirmFull && (
        <Notice tone="warn" title={L('Tam kopyaya geçilsin mi?', 'Switch to full copy?')}>
          <p>{L('Geçince bu bilgisayarda saklanan önbellek yanıtları silinir ve VDS’teki bütün veri bu bilgisayara inmeye başlar. Veri çoksa biraz sürer ve yer kaplar.', 'Switching deletes the cached replies stored on this computer and starts downloading all the data from your server. It can take a while and takes space if there is a lot.')}</p>
          <div className="k-setup-actions">
            <button type="button" className="k-btn k-setup-primary" onClick={() => void apply('full')} disabled={busy}>{L('Tam kopyaya geç', 'Switch to full copy')}</button>
            <button type="button" className="k-btn" onClick={() => setConfirmFull(false)} disabled={busy}>{L('Vazgeç', 'Cancel')}</button>
          </div>
        </Notice>
      )}
      {busy && <Spinner label={L('Kaydediliyor…', 'Saving…')} />}
      {error && <Notice tone="error">{error}</Notice>}
    </div>
  );
}
