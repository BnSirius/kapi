import { Eye, EyeOff } from 'lucide-react';
import { useState, type ChangeEvent, type KeyboardEvent } from 'react';
import { L } from '../lib/i18n';

export interface PasswordInputProps {
  id: string;
  value: string;
  onChange: (value: string) => void;
  autoComplete: 'current-password' | 'new-password';
  disabled?: boolean;
  autoFocus?: boolean;
  invalid?: boolean;
  maxLength?: number;
  /** Göster/gizle durumu dışarıdan yönetilirse (iki alan birlikte açılıp kapansın diye). */
  shown?: boolean;
  onShownChange?: (shown: boolean) => void;
  /** Göster/gizle düğmesini çizme (ikinci alan, ilkinin düğmesini kullanır). */
  hideToggle?: boolean;
  /** Dışarıdaki düğmenin `aria-controls` listesi için ek alan kimlikleri. */
  controls?: string[];
}

/**
 * Parola alanı: "Caps Lock açık" uyarısı ve "göster/gizle" düğmesi. Değere dokunmaz; yazılan metin olduğu gibi
 * `onChange`'e gider. Etiketi çağıran `Field` verir (`htmlFor={id}`), uyarı ayrı bir `role="status"` bölgesindedir.
 */
export function PasswordInput({ id, value, onChange, autoComplete, disabled, autoFocus, invalid, maxLength = 512, shown, onShownChange, hideToggle, controls }: PasswordInputProps) {
  const [ownShown, setOwnShown] = useState(false);
  const [caps, setCaps] = useState(false);
  const visible = shown ?? ownShown;
  const toggle = () => {
    if (onShownChange) onShownChange(!visible);
    else setOwnShown(!visible);
  };
  const track = (e: KeyboardEvent<HTMLInputElement>) => setCaps(e.getModifierState?.('CapsLock') === true);
  const label = visible ? L('Parolayı gizle', 'Hide password') : L('Parolayı göster', 'Show password');
  return (
    <div className="k-setup-pwwrap">
      <div className="k-setup-pwbox">
        <input
          id={id}
          className="k-setup-input"
          type={visible ? 'text' : 'password'}
          autoComplete={autoComplete}
          maxLength={maxLength}
          value={value}
          onChange={(e: ChangeEvent<HTMLInputElement>) => onChange(e.target.value)}
          onKeyDown={track}
          onKeyUp={track}
          onBlur={() => setCaps(false)}
          disabled={disabled}
          autoFocus={autoFocus}
          aria-invalid={invalid || undefined}
          aria-describedby={`${id}-caps`}
        />
        {!hideToggle && (
          <button type="button" className="k-setup-pwbox__eye" onClick={toggle} aria-pressed={visible} aria-controls={[id, ...(controls ?? [])].join(' ')} disabled={disabled} aria-label={label} title={label}>
            {visible ? <EyeOff size={17} aria-hidden="true" /> : <Eye size={17} aria-hidden="true" />}
          </button>
        )}
      </div>
      <p className="k-setup-caps" id={`${id}-caps`} role="status" aria-live="polite">
        {caps ? L('Caps Lock açık: büyük harfle yazıyor olabilirsin.', 'Caps Lock is on: you may be typing capital letters.') : ''}
      </p>
    </div>
  );
}
