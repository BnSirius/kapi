// Paylaşım görseli penceresi: biçim (hikâye 9:16 / kare 1:1), canvas önizlemesi, "İndir" ve (destekleniyorsa) "Paylaş".
// Önizleme DOM'daki canvas'a çizilir: CSP `img-src 'self'` blob:/data: görsele izin vermediğinden <img> önizleme yoktur.
import { Download, Share2, X } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { L } from '../../lib/i18n';
import type { ShareSummary } from './model';
import {
  browserDeps, canShareFiles, downloadBlob, drawShare, layoutShare, loadShareImages, renderShareImage, SHARE_SIZE, shareBlob, shareFileName,
  type ShareDeps, type ShareFormat,
} from './share';

type Status = { kind: 'idle' | 'busy' | 'done' | 'error'; text?: string };

export function ShareSheet({ summary, onClose, deps = browserDeps }: { summary: ShareSummary; onClose: () => void; deps?: ShareDeps }) {
  const [format, setFormat] = useState<ShareFormat>('story');
  const [status, setStatus] = useState<Status>({ kind: 'idle' });
  const [previewOk, setPreviewOk] = useState(true);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const shareable = useState(canShareFiles)[0];
  const { w, h } = SHARE_SIZE[format];

  // Açılışta odak pencereye; Esc kapatır; kapanınca odak eski yerine döner.
  useEffect(() => {
    const before = document.activeElement as HTMLElement | null;
    panelRef.current?.querySelector<HTMLElement>('button')?.focus();
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.stopPropagation();
        onClose();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('keydown', onKey);
      before?.focus?.();
    };
  }, [onClose]);

  // Önizleme: aynı yerleşim, görünen canvas'a.
  useEffect(() => {
    let live = true;
    const ops = layoutShare(summary, format);
    void loadShareImages(ops, deps).then((images) => {
      if (!live || !canvasRef.current) return;
      try {
        drawShare(canvasRef.current, ops, images);
        setPreviewOk(true);
      } catch {
        setPreviewOk(false);
      }
    });
    return () => { live = false; };
  }, [summary, format, deps]);

  const produce = async () => {
    setStatus({ kind: 'busy', text: L('Görsel hazırlanıyor…', 'Preparing the image…') });
    const img = await renderShareImage(summary, format, deps);
    return img;
  };
  const note = (withImages: boolean) => (withImages ? '' : L(' Kapaklar eklenemedi; görsel kapaksız hazırlandı.', ' Covers could not be added; the image has no covers.'));

  const onDownload = async () => {
    try {
      const img = await produce();
      downloadBlob(img.blob, shareFileName(summary.year, format));
      setStatus({ kind: 'done', text: L(`İndirildi (${img.width}×${img.height}).`, `Downloaded (${img.width}×${img.height}).`) + note(img.withImages) });
    } catch {
      setStatus({ kind: 'error', text: L('Görsel üretilemedi; tarayıcı canvas desteklemiyor olabilir.', 'Could not create the image; the browser may not support canvas.') });
    }
  };
  const onShare = async () => {
    try {
      const img = await produce();
      const done = await shareBlob(img.blob, shareFileName(summary.year, format), L(`kapi · ${summary.year}`, `kapi · ${summary.year}`));
      setStatus(done ? { kind: 'done', text: L('Paylaşıldı.', 'Shared.') + note(img.withImages) } : { kind: 'idle' });
    } catch {
      setStatus({ kind: 'error', text: L('Paylaşılamadı; görseli indirip elle paylaşabilirsin.', 'Could not share; download the image and share it yourself.') });
    }
  };

  return (
    <div className="wr-sheet" role="dialog" aria-modal="true" aria-labelledby="wr-sheet-title">
      <button type="button" className="wr-sheet__scrim" aria-label={L('Kapat', 'Close')} tabIndex={-1} onClick={onClose} />
      <div className="wr-sheet__panel" ref={panelRef}>
        <div className="wr-sheet__head">
          <h2 id="wr-sheet-title">{L('Paylaşım görseli', 'Share image')}</h2>
          <button type="button" className="k-iconbtn" aria-label={L('Kapat', 'Close')} onClick={onClose}><X size={18} /></button>
        </div>
        <div className="k-seg" role="group" aria-label={L('Biçim', 'Format')}>
          {(['story', 'square'] as const).map((f) => (
            <button key={f} type="button" className="k-seg__btn" aria-pressed={format === f} onClick={() => { setFormat(f); setStatus({ kind: 'idle' }); }}>
              {f === 'story' ? L('Hikâye 9:16', 'Story 9:16') : L('Kare 1:1', 'Square 1:1')}
            </button>
          ))}
        </div>
        <div className="wr-sheet__preview" data-format={format}>
          <canvas ref={canvasRef} width={w} height={h} aria-label={L(`Önizleme, ${w}×${h}`, `Preview, ${w}×${h}`)} role="img" />
          {!previewOk && <p className="wr-sheet__nopreview">{L('Önizleme gösterilemiyor.', 'Preview unavailable.')}</p>}
        </div>
        <p className="wr-sheet__privacy">{L('Görselde yalnız kartlarda gördüğün sayılar ve adlar var; cihaz adı ya da bilgisayar adı yok.', 'The image only has the numbers and names you saw on the cards; no device or computer names.')}</p>
        <div className="wr-sheet__actions">
          <button type="button" className="k-btn wr-cta" onClick={onDownload} disabled={status.kind === 'busy'}>
            <Download size={16} aria-hidden="true" /> {L('İndir', 'Download')} <span className="wr-sheet__size">{w}×{h}</span>
          </button>
          {shareable && (
            <button type="button" className="k-btn" onClick={onShare} disabled={status.kind === 'busy'}>
              <Share2 size={16} aria-hidden="true" /> {L('Paylaş', 'Share')}
            </button>
          )}
        </div>
        <p className="wr-sheet__status" role="status" data-kind={status.kind}>{status.text ?? ''}</p>
      </div>
    </div>
  );
}
