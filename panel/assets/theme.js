(() => {
  const key = 'kapi-panel-theme';
  let choice = 'system';
  try {
    const saved = localStorage.getItem(key);
    if (saved === 'light' || saved === 'dark') choice = saved;
  } catch { /* Storage is optional; system appearance remains available. */ }

  function applyTheme(value) {
    choice = value;
    if (value === 'system') document.documentElement.removeAttribute('data-theme');
    else document.documentElement.dataset.theme = value;
  }

  // This classic head script runs before the stylesheet and first paint.
  applyTheme(choice);

  // Accent colour, shared with the app (same origin, key `kapi.accent`). Turquoise is kapi's colour and the
  // default: it writes no variables, so panel.css values apply. Keep this table equal to app/src/lib/accent.ts
  // (panel/tests/accent.mjs checks it). Order is the recommended order.
  const accentKey = 'kapi.accent';
  const accents = [
    { id: 'turkuaz', name: ['Turkuaz', 'Turquoise'], dark: '#2dd4bf', darkInk: '#04201c', light: '#0e7f73', lightInk: '#ffffff' },
    { id: 'fusya', name: ['Fuşya', 'Fuchsia'], dark: '#fe5dfd', darkInk: '#240a23', light: '#a602c5', lightInk: '#ffffff' },
    { id: 'gumus', name: ['Gümüş', 'Silver'], dark: '#adb8ca', darkInk: '#12161d', light: '#6a6c6f', lightInk: '#ffffff' },
    { id: 'kum', name: ['Kum', 'Sand'], dark: '#c6ad9a', darkInk: '#1d140d', light: '#745516', lightInk: '#ffffff' },
    { id: 'pembe', name: ['Pembe', 'Pink'], dark: '#fe5ec3', darkInk: '#28081c', light: '#bb0588', lightInk: '#ffffff' },
    { id: 'mavi', name: ['Mavi', 'Blue'], dark: '#87b1fd', darkInk: '#061431', light: '#0559f3', lightInk: '#ffffff' },
    { id: 'civit', name: ['Çivit', 'Indigo'], dark: '#9badff', darkInk: '#0e1231', light: '#372fe8', lightInk: '#ffffff' },
    { id: 'limon', name: ['Limon', 'Lime'], dark: '#aec50a', darkInk: '#07080b', light: '#6b7d01', lightInk: '#ffffff' },
    { id: 'kirmizi', name: ['Kırmızı', 'Red'], dark: '#fd7e67', darkInk: '#2c0804', light: '#ea0607', lightInk: '#ffffff' },
  ];
  let accent = 'turkuaz';
  try {
    const saved = localStorage.getItem(accentKey);
    if (accents.some(item => item.id === saved)) accent = saved;
  } catch { /* Storage is optional; turquoise remains. */ }
  function applyAccent(id) {
    const item = accents.find(entry => entry.id === id);
    if (!item) return false;
    accent = id;
    const style = document.documentElement.style;
    const vars = { '--accent-dark': item.dark, '--accent-dark-ink': item.darkInk, '--accent-light': item.light, '--accent-light-ink': item.lightInk };
    for (const [name, value] of Object.entries(vars)) {
      if (id === 'turkuaz') style.removeProperty(name);
      else style.setProperty(name, value);
    }
    return true;
  }
  applyAccent(accent);
  const listeners = new Set();
  globalThis.kapiAccent = {
    list: accents,
    get: () => accent,
    set(id) {
      if (!applyAccent(id)) return;
      try { id === 'turkuaz' ? localStorage.removeItem(accentKey) : localStorage.setItem(accentKey, id); }
      catch { /* Keep the selection for this page when storage is unavailable. */ }
      listeners.forEach(listener => listener(id));
    },
    subscribe(listener) { listeners.add(listener); return () => listeners.delete(listener); },
  };

  document.addEventListener('DOMContentLoaded', () => {
    const buttons = document.querySelectorAll('#theme [data-theme-choice]');
    function updateButtons() {
      for (const button of buttons) {
        button.setAttribute('aria-pressed', String(button.dataset.themeChoice === choice));
      }
    }
    updateButtons();
    for (const button of buttons) {
      button.addEventListener('click', () => {
        applyTheme(button.dataset.themeChoice);
        updateButtons();
        try { localStorage.setItem(key, choice); }
        catch { /* Keep the selection for this page when storage is unavailable. */ }
      });
    }
  }, { once: true });
})();
