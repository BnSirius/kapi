import { formatDuration } from '../lib/format';

/** `38 sa 12 dk`; bilinmeyen süre (null) "—". */
export function Duration({ seconds, withSeconds }: { seconds: number | null | undefined; withSeconds?: boolean }) {
  const exact = typeof seconds === 'number' ? `${Math.round(seconds)} sn` : undefined;
  return (
    <span className="k-num" title={exact}>
      {formatDuration(seconds, { seconds: withSeconds })}
    </span>
  );
}
