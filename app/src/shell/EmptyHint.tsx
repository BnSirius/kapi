import { L } from '../lib/i18n';
import { SourcesLink } from './AdminLinks';

/**
 * Veri yokken gösterilen ortak açıklama. Uygulama oturumu hangi kaynakların açık olduğunu okuyamaz (`/v1/sources` ve
 * `/v1/status` yönetim uçlarıdır), bu yüzden iki olasılığı da söyler: kaynak yoksa nereden bağlanacağı, varsa beklemenin normal olduğu.
 */
export function EmptyHint({ lead }: { lead?: string }) {
  return (
    <>
      {lead && <>{lead} </>}
      {L('Henüz kaynak bağlamadıysan Kaynaklar sayfasından bağla. Bağladıysan ilk veriler birkaç dakika içinde gelir; sayfayı sonra yenile.', 'If you have not connected a source yet, do it on the Sources page. If you have, the first data arrives within a few minutes; refresh later.')}
    </>
  );
}

export const emptyAction = () => <SourcesLink />;
