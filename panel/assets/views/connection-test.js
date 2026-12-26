import { L } from '../i18n.js';
import { el, button, submit } from './ui.js';

export function connectionTest(ctx, name, candidate, describe, { request, pendingText } = {}) {
  const result = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const call = request ?? ((path, options) => ctx.api(path, options));
  const test = button(L('Bağlantıyı dene', 'Test connection'), () => submit(test, result, async () => {
    result.hidden = false;
    result.textContent = pendingText ?? L('Bağlantı deneniyor…', 'Testing connection…');
    const response = await call(`/v1/sources/${name}/test`, { method: 'POST', body: candidate() });
    result.textContent = describe(response);
  }));
  return { button: test, result };
}
