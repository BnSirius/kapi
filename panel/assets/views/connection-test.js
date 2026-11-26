import { L } from '../i18n.js';
import { el, button, submit } from './ui.js';

export function connectionTest(ctx, name, candidate, describe) {
  const result = el('p', { class: 'hint', role: 'status', 'aria-live': 'polite' });
  const test = button(L('Bağlantıyı dene', 'Test connection'), () => submit(test, result, async () => {
    result.hidden = false;
    result.textContent = L('Bağlantı deneniyor…', 'Testing connection…');
    const response = await ctx.api(`/v1/sources/${name}/test`, { method: 'POST', body: candidate() });
    result.textContent = describe(response);
  }));
  return { button: test, result };
}
