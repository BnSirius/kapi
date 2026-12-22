import { L } from '../i18n.js';
import { el } from './ui.js';
import { copyText } from './sync-text.js';

/**
 * VDS (sunucu rolü) panel sihirbazının ortak görünümü: solda adım şeridi + ilerleme çubuğu, sağda adım çerçevesi,
 * başlıkta simge rozeti. Görsel dil uygulamanın kurulum sihirbazıyla aynıdır (app/src/pages/setup/setup.css);
 * stiller panel.css'te `wz-` önekiyle durur (CSP `style-src 'self'`: satır içi stil yok).
 */
export const SERVER_STEPS = [
  { id: 'welcome', icon: 'star', label: L('Hoş geldin', 'Welcome') },
  { id: 'code', icon: 'terminal', label: L('Kurulum kodu', 'Setup code') },
  { id: 'password', icon: 'lock', label: L('Parola', 'Password') },
  { id: 'recovery', icon: 'key', label: L('Kurtarma anahtarı', 'Recovery key') },
  { id: 'connect', icon: 'monitor', label: L('Bilgisayarını bağla', 'Connect your computer') },
  { id: 'sources', icon: 'cloud', label: L('Bulut kaynakları', 'Cloud sources') },
  { id: 'activitywatch', icon: 'pulse', label: L('ActivityWatch izni', 'ActivityWatch permission') },
  { id: 'done', icon: 'check', label: L('Bitti', 'Done') },
];

const PATHS = {
  star: ['M12 3l2.6 5.6 6 .8-4.4 4.2 1.1 6-5.3-2.9-5.3 2.9 1.1-6L3.4 9.4l6-.8z'],
  terminal: ['M4 5h16v14H4z', 'M8 10l3 2-3 2M13 14h3'],
  lock: ['M5 11h14v10H5z', 'M8 11V8a4 4 0 0 1 8 0v3'],
  key: ['M15 7a4 4 0 1 1-3.4 6L4 20.6V17h3v-2h2l2.2-2.2', 'M16.5 8.5h.01'],
  monitor: ['M3 5h18v11H3z', 'M8 21h8M12 16v5'],
  cloud: ['M7 18a4 4 0 0 1-.6-8A6 6 0 0 1 18 9.5 4.3 4.3 0 0 1 17.5 18z'],
  pulse: ['M3 12h4l2-7 4 14 2-7h6'],
  check: ['M5 12.5l4.5 4.5L19 7.5'],
  copy: ['M9 9h11v11H9z', 'M5 15V4h11'],
  warn: ['M12 4l9 16H3z', 'M12 10v4M12 17.5h.01'],
};
const GLYPHS = { star: '★', terminal: '>_', lock: '○', key: '⚿', monitor: '▭', cloud: '☁', pulse: '∿', check: '✓', copy: '⧉', warn: '!' };

/** Satır içi SVG simgesi (createElementNS yoksa, ör. testlerin sahte DOM'unda, metin simgesi). */
export function icon(name) {
  const paths = PATHS[name];
  if (!paths || typeof document.createElementNS !== 'function') return el('span', { class: 'wz-glyph', 'aria-hidden': 'true' }, GLYPHS[name] ?? '');
  const ns = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(ns, 'svg');
  for (const [name, value] of [['viewBox', '0 0 24 24'], ['width', '24'], ['height', '24'], ['fill', 'none'], ['stroke', 'currentColor'], ['stroke-width', '1.8'], ['stroke-linecap', 'round'], ['stroke-linejoin', 'round'], ['aria-hidden', 'true']]) svg.setAttribute(name, value);
  for (const d of paths) {
    const path = document.createElementNS(ns, 'path');
    path.setAttribute('d', d);
    svg.append(path);
  }
  return svg;
}

/** Bir adımın çerçevesi: rozet + başlık (odak alır) + giriş cümlesi + içerik. */
export function stepFrame({ icon: iconName, title, lead, tone }, ...children) {
  return el('section', { class: 'wz-step', 'aria-labelledby': 'wz-title' },
    el('span', { class: 'wz-badge', 'data-tone': tone, 'aria-hidden': 'true' }, icon(iconName)),
    el('h1', { class: 'wz-title', id: 'wz-title', tabindex: '-1' }, title),
    lead ? el('p', { class: 'wz-lead' }, lead) : null,
    ...children);
}

/** Bildirim kutusu (`tone`: warn | ok | error); metin textContent ile basılır. */
export function notice(tone, title, ...body) {
  return el('div', { class: 'wz-notice', 'data-tone': tone, role: tone === 'error' ? 'alert' : 'note' },
    el('span', { class: 'wz-notice__icon', 'aria-hidden': 'true' }, icon(tone === 'ok' ? 'check' : 'warn')),
    el('div', {}, el('p', { class: 'wz-notice__title' }, title), ...body.map(item => typeof item === 'string' ? el('p', { class: 'wz-notice__text' }, item) : item)));
}

/** Adım şeridi ve ilerleme çubuğu olan çerçeve. `setStep(index, content)` içeriği değiştirir ve başlığa odaklanır. */
export function wizardShell({ steps = SERVER_STEPS, onClose } = {}) {
  const count = el('span', {});
  const now = el('span', { class: 'wz-progress__now' });
  const bar = el('progress', { class: 'wz-bar', max: steps.length, value: 1, 'aria-label': L('Kurulum ilerlemesi', 'Setup progress') });
  const items = steps.map((step, position) => el('li', { 'data-step': step.id, 'data-state': 'todo' },
    el('span', { class: 'wz-dot', 'aria-hidden': 'true' }, String(position + 1)),
    el('span', { class: 'wz-steplabel' }, step.label)));
  const list = el('ol', { class: 'wz-steps', 'aria-label': L('Kurulum adımları', 'Setup steps') }, ...items);
  const close = onClose ? el('button', { type: 'button', class: 'wz-link', onClick: onClose }, L('Sihirbazı kapat', 'Close the wizard')) : null;
  const rail = el('aside', { class: 'wz-rail' },
    el('div', { class: 'wz-progress' }, el('p', { class: 'wz-progress__count' }, count, now), bar),
    list,
    el('p', { class: 'wz-rail__note' }, L('İstediğin an bırakabilirsin; kaldığın adımdan sürer. Bu sayfa yalnız HTTPS ile açılan kendi sunucunla konuşur.', 'You can stop at any time and resume where you left off. This page talks only to your own server over HTTPS.')),
    close);
  const main = el('div', { class: 'wz-main', 'aria-live': 'polite' });
  const node = el('section', { class: 'wz', 'aria-label': L('Sunucu kurulumu', 'Server setup') }, rail, main);
  let current = -1;
  return {
    node, main,
    get step() { return current; },
    setStep(index, content) {
      current = index;
      steps.forEach((step, position) => {
        const item = items[position];
        item.setAttribute('data-state', position < index ? 'done' : position === index ? 'current' : 'todo');
        if (position === index) item.setAttribute('aria-current', 'step'); else item.removeAttribute('aria-current');
        item.children[0].textContent = position < index ? '✓' : String(position + 1);
      });
      count.textContent = L(`Adım ${index + 1} / ${steps.length}`, `Step ${index + 1} of ${steps.length}`);
      now.textContent = steps[index]?.label ?? '';
      bar.value = index + 1;
      bar.setAttribute('value', String(index + 1));
      main.replaceChildren(content);
      content.querySelector?.('h1')?.focus({ preventScroll: true });
    },
  };
}

/** Kopyalanabilir komut/metin kutusu: salt okunur, tek satır; kopyala düğmesi durum bildirir. */
export function copyBox(value, label) {
  const status = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const code = el('code', { class: 'wz-command', tabindex: '0', 'aria-label': label }, value);
  const copy = el('button', { type: 'button', class: 'secondary', onClick: async () => {
    const copied = await copyText(value, () => {
      code.focus();
      const range = document.createRange();
      range.selectNodeContents(code);
      const selection = document.getSelection();
      selection.removeAllRanges();
      selection.addRange(range);
    }, () => code.isConnected);
    if (!code.isConnected) return;
    status.textContent = copied ? L('Panoya kopyalandı.', 'Copied to the clipboard.')
      : L('Otomatik kopyalama kullanılamıyor. Seçili komutu elle kopyala.', 'Automatic copy isn’t available. Copy the selected command by hand.');
  } }, L('Kopyala', 'Copy'));
  return { node: el('div', { class: 'wz-copybox' }, el('div', { class: 'wz-copybox__row' }, code, copy), status), code, copy, status };
}
