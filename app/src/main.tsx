import '@fontsource-variable/inter/wght.css';
import './styles/index.css';
import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { BrowserRouter } from 'react-router';
import { App } from './App';
import { initAccent } from './lib/accent';
import { initLang, useLang } from './lib/i18n';
import { initTheme } from './lib/theme';

initTheme();
initAccent();
initLang();

/** Dil değişince uygulama yeni dilde baştan kurulur (modül düzeyindeki tablolar da yeniden okunur). */
function Root() {
  const { lang } = useLang();
  return <App key={lang} />;
}

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <BrowserRouter basename="/app">
      <Root />
    </BrowserRouter>
  </StrictMode>,
);
