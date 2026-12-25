import { X } from 'lucide-react';
import { L } from '../lib/i18n';

export interface RatingPickerProps {
  value: number | null;
  disabled?: boolean;
  label?: string;
  onChange: (next: number | null) => void;
}

const SCORES = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10] as const;

/** Etkileşimli 1–10 puan seçici. Etkin puana tekrar basmak seçimi temizler. */
export function RatingPicker({ value, disabled = false, label, onChange }: RatingPickerProps) {
  return (
    <div className="k-rating-pick">
      <div className="k-rating-pick__row" role="group" aria-label={label ?? L('Puan (1–10)', 'Rating (1–10)')}>
        {SCORES.map((n) => {
          const active = value === n;
          return (
            <button
              key={n}
              type="button"
              className="k-rating-pick__btn k-num"
              disabled={disabled}
              aria-pressed={active}
              aria-label={L(`${n} / 10`, `${n} out of 10`)}
              data-filled={value !== null && n <= value ? 'true' : undefined}
              onClick={() => onChange(active ? null : n)}
            >
              {n}
            </button>
          );
        })}
      </div>
      {value !== null && (
        <button
          type="button"
          className="k-rating-pick__clear"
          disabled={disabled}
          aria-label={L('Puanı temizle', 'Clear rating')}
          onClick={() => onChange(null)}
        >
          <X size={13} aria-hidden="true" />
          <span>{L('Temizle', 'Clear')}</span>
        </button>
      )}
    </div>
  );
}
