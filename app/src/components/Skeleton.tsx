export interface SkeletonProps {
  width?: number | string;
  height?: number | string;
  /** `text` (varsayılan), `block`, `poster` (2:3), `square` (1:1), `circle`. */
  variant?: 'text' | 'block' | 'poster' | 'square' | 'circle';
  className?: string;
}

/** Yükleniyor yer tutucusu; React `style` prop'u CSP ile uyumludur. */
export function Skeleton({ width, height, variant = 'text', className }: SkeletonProps) {
  return (
    <span
      className={['k-skel', className].filter(Boolean).join(' ')}
      data-variant={variant}
      style={{ width, height }}
      aria-hidden="true"
    />
  );
}
