import { L } from '../i18n.js';
export const eventTypes = { listen: L('Dinleme', 'Listening'), watch: L('İzleme', 'Watching'), read: L('Okuma', 'Reading'), game: L('Oyun', 'Game'), achievement: L('Başarım', 'Achievement'), rating: L('Puanlama', 'Rating'), work: L('Çalışma', 'Work') };
export const nowSlots = { listening: L('Dinlenen', 'Listening'), watching: L('İzlenen', 'Watching'), app: L('Uygulama', 'App'), game: L('Oyun', 'Game') };
export const usageKinds = { app: L('Uygulama', 'App'), domain: L('Domain', 'Domain') };
export const ruleFields = { artist: L('Sanatçı', 'Artist'), title: L('Başlık', 'Title'), show: L('Dizi / film', 'Show / movie'), app: L('Uygulama', 'App'), domain: L('Site', 'Website'), game: L('Oyun', 'Game') };
export const hidingHint = L('Görünümde gizle, veriyi silmez ve toplamayı durdurmaz; yalnız bu görünümden gizler. Gizlilik sayfasındaki Hiç saklama ise yeni verinin kaydedilmesini engeller.', 'Hiding in a view doesn’t delete data or stop collection; it only hides it from this view. Do not store on the Privacy page prevents new data from being saved.');

// Malformed policies must never imply owner access.
export function viewList(value) {
  const lists = { event_types: eventTypes, now_slots: nowSlots, usage_kinds: usageKinds };
  if (!Array.isArray(value) || value.some(view => !view || typeof view.id !== 'string' || !view.id || typeof view.name !== 'string' || typeof view.enabled !== 'boolean' || typeof view.builtin !== 'boolean' || !Object.entries(lists).every(([key, labels]) => Array.isArray(view[key]) && view[key].every(item => typeof item === 'string' && Object.hasOwn(labels, item))) || !Array.isArray(view.rules) || view.rules.some(rule => !rule || !Object.hasOwn(ruleFields, rule.field) || typeof rule.value !== 'string')) || new Set(value.map(view => view.id)).size !== value.length) {
    throw new Error(L('Görünüm listesi okunamadı. Yeniden dene.', 'The view list couldn’t be read. Try again.'));
  }
  return value;
}
