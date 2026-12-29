import { L, locale } from './i18n.js';
const relative = new Intl.RelativeTimeFormat(locale(), { numeric: 'auto' });
const dateFormat = new Intl.DateTimeFormat(locale(), { dateStyle: 'medium', timeStyle: 'short' });

export function seconds(value) {
  const number = Number(value);
  return Number.isFinite(number) ? Math.max(0, number) : 0;
}

export function duration(value) {
  const total = seconds(value);
  if (total < 60) return total > 0 ? L('<1 dk', '<1 min') : L('0 dk', '0 min');
  const minutes = Math.floor(total / 60);
  const hours = Math.floor(minutes / 60);
  return hours ? L(`${hours} sa${minutes % 60 ? ` ${minutes % 60} dk` : ''}`, `${hours} h${minutes % 60 ? ` ${minutes % 60} min` : ''}`) : L(`${minutes} dk`, `${minutes} min`);
}

export function date(value) {
  const parsed = new Date(value);
  return value && Number.isFinite(parsed.getTime()) ? dateFormat.format(parsed) : L('Henüz yok', 'Not yet');
}

export function ago(value) {
  const time = value ? new Date(value).getTime() : NaN;
  if (!Number.isFinite(time)) return L('henüz yok', 'not yet');
  const delta = (time - Date.now()) / 1000;
  if (Math.abs(delta) < 60) return L('az önce', 'just now');
  for (const [unit, size] of [['day', 86400], ['hour', 3600], ['minute', 60]]) {
    if (Math.abs(delta) >= size) return relative.format(Math.round(delta / size), unit);
  }
  return L('az önce', 'just now');
}

export function todayRange() {
  const start = new Date();
  start.setHours(0, 0, 0, 0);
  const end = new Date(start);
  end.setDate(end.getDate() + 1);
  return { start: start.toISOString(), end: end.toISOString() };
}

export function pauseText(status) {
  const kapi = status?.kapi || {};
  if (kapi.locked) return L('Kilitli', 'Locked');
  if (!kapi.paused) return L('Toplama açık', 'Collecting');
  return kapi.paused_until ? L(`${date(kapi.paused_until)} tarihine kadar duraklatıldı`, `Paused until ${date(kapi.paused_until)}`) : L('Süresiz duraklatıldı', 'Paused indefinitely');
}

export const sourceLabel = name => ({ activitywatch: 'ActivityWatch', lastfm: 'Last.fm', listenbrainz: 'ListenBrainz', maloja: 'Maloja', koito: 'Koito', trakt: 'Trakt', jellyfin: 'Jellyfin', steam: 'Steam', retroachievements: 'RetroAchievements', heroic: 'Heroic', lutris: 'Lutris', game_scrobble: L('Oyun scrobble', 'Game scrobble'), hardcover: 'Hardcover', superproductivity: 'Super Productivity' })[name] || String(name || L('Kaynak', 'Source'));
export const stateLabel = state => ({ off: L('Kapalı', 'Off'), ok: L('Bağlı', 'Connected'), degraded: L('Kısmen çalışıyor', 'Partly working'), unreachable: L('Ulaşılamıyor', 'Unreachable'), error: L('Hata', 'Error') })[state] || L('Durum bilinmiyor', 'Status unknown');
