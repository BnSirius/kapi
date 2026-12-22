import { L, lang, setLang } from './i18n.js';
import { api, onAuthChange, onSetupRequired, scopedApi } from './api.js';
import { connectStream } from './sse.js';
import { loginView } from './views/login.js';
import { setupView } from './views/setup.js';
import { serverSetupView } from './views/setup-wizard.js';
import { onboardingView, onboardingPending } from './views/onboarding.js';
import { generalView } from './views/general.js';
import { sourcesView } from './views/sources.js';
import { privacyView } from './views/privacy.js';
import { tokensView } from './views/tokens.js';
import { appearancesView } from './views/appearances.js';
import { todayView } from './views/today.js';
import { summariesView } from './views/summaries.js';
import { syncView } from './views/sync.js';
import { accountView } from './views/account.js';
import { dataView } from './views/data.js';
import { updateView } from './views/update.js';
import { el, heading, button, errorBox, showError } from './views/ui.js';
import { setupPalette } from './palette.js';
import { isGrantSession, grantBannerText } from './views/panel-grants.js';

const content = document.getElementById('content');
const navigation = document.getElementById('navigation');
const connection = document.getElementById('connection');
const notice = document.getElementById('notice');
const logout = document.getElementById('logout');
const pageTitle = document.getElementById('page-title');
const paletteOpen = document.getElementById('palette-open');
const routes = { genel: generalView, kaynaklar: sourcesView, gizlilik: privacyView, tokenlar: tokensView, bugun: todayView, gorunumler: appearancesView, ozetler: summariesView, senkron: syncView, hesap: accountView, veri: dataView, guncelleme: updateView };
const titles = { genel: L('Genel bakış', 'Overview'), kaynaklar: L('Kaynaklar', 'Sources'), gizlilik: L('Gizlilik', 'Privacy'), tokenlar: L('Token’lar', 'Tokens'), bugun: L('Bugün', 'Today'), gorunumler: L('Görünümler', 'Views'), ozetler: L('Özetler', 'Recaps'), senkron: L('Senkron', 'Sync'), hesap: L('Hesap', 'Account'), veri: L('Veri', 'Data'), guncelleme: L('Güncelleme', 'Updates') };
// index.html'deki sabit kabuk metinleri Türkçedir; İngilizcede burada çevrilir.
function localizeShell() {
  navigation?.querySelectorAll('a[href^="#/"]').forEach(link => {
    const label = link.querySelector('span');
    const title = titles[link.getAttribute('href').slice(2)];
    if (label && title) label.textContent = title;
  });
  if (lang !== 'en') return;
  const set = (selector, value, attr) => {
    const node = document.querySelector(selector);
    if (node) attr ? node.setAttribute(attr, value) : node.textContent = value;
  };
  set('.skip', 'Skip to content');
  set('.rail', 'Panel tools', 'aria-label');
  set('.brand', 'kapi overview', 'aria-label');
  set('#navigation', 'Main navigation', 'aria-label');
  set('#palette-open span', 'Search or go…');
  set('#connection', 'Connecting');
  set('#theme-label', 'Appearance');
  for (const [choice, label] of [['system', 'System theme'], ['light', 'Light theme (day)'], ['dark', 'Dark theme (night)']]) {
    set(`[data-theme-choice="${choice}"]`, label, 'aria-label');
    set(`[data-theme-choice="${choice}"]`, label, 'title');
  }
  set('#open-app span', 'App');
  set('#open-app', 'Go to the kapi app', 'title');
  set('#logout span', 'Sign out');
  set('#logout', 'Sign out', 'title');
  set('#content .loading', 'Loading kapi status…');
  set('.footer span', 'kapi / private space');
  set('#version', 'Session-protected access');
  set('#credit .heart-love', 'love');
  // "BnSirius tarafından ♥ ile yapıldı" → "Made by BnSirius with ♥" (bağlantı ve kalp düğümleri korunur).
  const credit = document.getElementById('credit');
  const author = credit?.querySelector('.credit-link');
  const heart = credit?.querySelector('.heart');
  if (credit && author && heart) credit.replaceChildren('Made by ', author, ' with ', heart);
  set('#page-title', 'Control panel');
  set('meta[name="description"]', 'kapi personal data and privacy settings.', 'content');
  document.title = 'kapi · Personal control panel';
}

function changeLanguage(value) {
  if (value === lang) return;
  if (setLang(value)) location.reload();
  else notify(L('Dil tercihi kaydedilemedi.', 'Couldn’t save the language preference.'), true);
}

/** Üst çubukta TR / EN seçici (tema grubunun yanında). Seçim uygulamayla ortak; sayfa yeni dilde yeniden yüklenir. */
function setupLanguage() {
  const tools = document.querySelector('.topbar-tools');
  const theme = tools?.querySelector('.theme-control');
  if (!tools || tools.querySelector('.lang-switch')) return;
  const group = el('div', { class: 'theme-switch lang-switch', role: 'group', 'aria-label': L('Dil', 'Language') },
    ...[['tr', 'Türkçe'], ['en', 'English']].map(([value, name]) => el('button', {
      type: 'button', lang: value, 'aria-pressed': String(value === lang), 'aria-label': name, title: name, onClick: () => changeLanguage(value),
    }, value.toUpperCase())));
  tools.insertBefore(group, theme ?? tools.firstChild);
}

/**
 * Arama çubuğunu üst çubuğun tam ortasında tutar (dilden bağımsız): iki yan sütuna başlık ve araçların
 * genişini en az genişlik olarak verir. Bu simetriye yer yetmezse ayar kaldırılır; çubuk aradaki boşluğa sığar.
 */
function centerPalette() {
  const bar = document.querySelector('.topbar');
  const title = bar?.querySelector('.topbar-title');
  const tools = bar?.querySelector('.topbar-tools');
  if (!bar || !title || !tools || typeof ResizeObserver !== 'function') return;
  // Sütun genişliğinden bağımsız ölçü: görünür çocukların kapladığı yatay aralık.
  const span = node => {
    const rects = [...node.children].map(child => child.getBoundingClientRect()).filter(rect => rect.width > 0);
    return rects.length ? Math.max(...rects.map(rect => rect.right)) - Math.min(...rects.map(rect => rect.left)) : 0;
  };
  const room = () => {
    const style = getComputedStyle(bar);
    const inner = bar.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
    const side = Math.ceil(Math.max(span(title), span(tools)));
    return { side, fits: inner - 2 * side - 2 * (parseFloat(style.columnGap) || 0) >= 170 };
  };
  const fit = () => {
    // Masaüstü düzeni değilse (başlık gizli) hiçbir ayar uygulanmaz.
    if (!title.offsetParent) { bar.classList.remove('is-compact'); bar.style.removeProperty('--side'); return; }
    bar.classList.remove('is-compact');
    let { side, fits } = room();
    if (!fits) { bar.classList.add('is-compact'); ({ side, fits } = room()); }
    const value = fits ? `${side}px` : '';
    if (bar.style.getPropertyValue('--side') !== value) value ? bar.style.setProperty('--side', value) : bar.style.removeProperty('--side');
  };
  const observer = new ResizeObserver(fit);
  for (const node of [bar, ...title.children, ...tools.children]) observer.observe(node);
  // Gizli → görünür (ör. giriş sonrası "Oturumu kapat") ve metin değişimleri ResizeObserver'a her zaman yansımaz.
  // Geri çağrı zaten mikro görevde toplu gelir; rAF arka plan sekmesinde durduğu için kullanılmaz.
  new MutationObserver(fit).observe(tools, { subtree: true, childList: true, characterData: true, attributes: true, attributeFilter: ['hidden'] });
  document.fonts?.ready?.then(fit);
  fit();
}

localizeShell();
/** Aksan rengi seçici (üst çubuk, dil seçicinin yanında). Palet ve kayıt theme.js'tedir; uygulamayla ortaktır. */
function setupAccent() {
  const accent = globalThis.kapiAccent;
  const tools = document.querySelector('.topbar-tools');
  const theme = tools?.querySelector('.theme-control');
  if (!accent || !tools || tools.querySelector('.accent-control')) return;
  const label = L('Aksan rengi', 'Accent colour');
  const nameOf = item => L(item.name[0], item.name[1]);
  const current = () => accent.list.find(item => item.id === accent.get()) ?? accent.list[0];
  const toggle = el('button', { type: 'button', class: 'accent-btn', title: label, 'aria-expanded': 'false', 'aria-controls': 'accent-menu' }, el('span', { class: 'accent-dot', 'aria-hidden': 'true' }));
  const name = el('p', { class: 'accent-name', 'aria-live': 'polite' });
  const swatches = accent.list.map((item, index) => {
    const swatch = el('button', { type: 'button', role: 'radio', class: 'accent-sw', title: nameOf(item), 'aria-label': nameOf(item), onClick: () => accent.set(item.id) });
    swatch.addEventListener('keydown', event => {
      const last = swatches.length - 1;
      const next = {
        ArrowRight: index === last ? 0 : index + 1,
        ArrowDown: index === last ? 0 : index + 1,
        ArrowLeft: index === 0 ? last : index - 1,
        ArrowUp: index === 0 ? last : index - 1,
        Home: 0,
        End: last,
      };
      if (!Object.hasOwn(next, event.key)) return;
      event.preventDefault();
      const [choice, target] = swatches[next[event.key]];
      accent.set(choice.id);
      target.focus();
    });
    for (const [key, value] of [['--sw-d', item.dark], ['--sw-l', item.light], ['--sw-di', item.darkInk], ['--sw-li', item.lightInk]]) swatch.style.setProperty(key, value);
    return [item, swatch];
  });
  const menu = el('div', { id: 'accent-menu', class: 'accent-menu', hidden: true }, el('p', { class: 'accent-title' }, label), el('div', { class: 'accent-grid', role: 'radiogroup', 'aria-label': label }, swatches.map(([, swatch]) => swatch)), name);
  const control = el('div', { class: 'accent-control' }, toggle, menu);
  const sync = () => {
    const checked = current();
    toggle.setAttribute('aria-label', `${label}: ${nameOf(checked)}`);
    name.textContent = nameOf(checked);
    for (const [item, swatch] of swatches) {
      swatch.setAttribute('aria-checked', String(item === checked));
      swatch.tabIndex = item === checked ? 0 : -1;
    }
  };
  const setOpen = open => {
    menu.hidden = !open;
    toggle.setAttribute('aria-expanded', String(open));
    if (open) swatches.find(([item]) => item === current())?.[1].focus();
  };
  toggle.addEventListener('click', () => setOpen(menu.hidden));
  document.addEventListener('pointerdown', event => { if (!menu.hidden && !control.contains(event.target)) setOpen(false); });
  control.addEventListener('focusout', event => { if (!menu.hidden && !control.contains(event.relatedTarget)) setOpen(false); });
  document.addEventListener('keydown', event => {
    if (event.key !== 'Escape' || menu.hidden) return;
    event.preventDefault();
    const inside = control.contains(document.activeElement);
    setOpen(false);
    if (inside) toggle.focus();
  });
  accent.subscribe(sync);
  sync();
  tools.insertBefore(control, theme ?? null);
}

setupLanguage();
setupAccent();
centerPalette();

const state = { status: null, now: null, today: null };
let authenticated = false;
// `GET /v1/panel/session` → instance_role (giriş öncesi de gelir): 'server' | 'desktop'; bilinmiyorsa null (eski davranış).
let role = null;
let wizardOn = false;
let wizardDismissed = false;
let justSetUp = false;
let bootController = null;
let routeController = null;
let current = null;
let generation = 0;
let sessionGeneration = 0;
let stopStream = () => {};
let refreshTimer;
let overviewPromise = null;
let overviewController = null;

// K36: a one-click session says so, once, above the page; its button goes to the password sign-in
// (the same browser then gets a normal session).
const grantBanner = el('div', { id: 'grant-banner', class: 'notice grant-banner', role: 'status', hidden: true },
  el('span', {}, grantBannerText()),
  button(L('Parolayla giriş yap', 'Sign in with password'), () => showLogin(false)));
notice.before(grantBanner);

async function refreshGrantBanner(signal) {
  try {
    const session = await api('/v1/panel/session', { signal });
    role = roleOf(session) ?? role;
    grantBanner.hidden = !isGrantSession(session);
  } catch (error) {
    if (error.name !== 'AbortError') grantBanner.hidden = true;
  }
}

/** Oturum yanıtındaki rol; bilinmeyen/eksik değer null (panel masaüstü gibi davranır). */
const roleOf = session => (session?.instance_role === 'server' || session?.instance_role === 'desktop' ? session.instance_role : null);
/** Kurulum kipinde rol bilinmez (`GET /v1/setup` vermez): panelin kurulum ekranı yalnız sunucu rolünde vardır, masaüstü sihirbazı `mode: "app"` bildirir. */
const isServerSetup = info => info?.instance_role === 'server' || (info?.instance_role !== 'desktop' && info?.mode !== 'app');

function notify(message, failed = false) {
  notice.textContent = message;
  notice.classList.toggle('is-error', failed);
  notice.hidden = !message;
}

function connectionState(value) {
  connection.textContent = ({ live: L('Canlı bağlantı', 'Live connection'), connecting: L('Bağlanıyor', 'Connecting'), offline: L('Bağlantı kesildi · yeniden deneniyor', 'Disconnected · retrying'), locked: L('Kasa kilitli', 'Vault locked'), login: L('Giriş gerekli', 'Sign-in required'), setup: L('Kurulum gerekli', 'Setup required') })[value] || value;
  connection.title = connection.textContent;
  connection.dataset.state = value;
}

function disposeRoute() {
  generation++;
  routeController?.abort();
  current?.dispose?.();
  current = null;
  content.replaceChildren();
}

function showLogin(locked = false) {
  sessionGeneration++;
  authenticated = false;
  wizardOn = false;
  wizardDismissed = false;
  bootController?.abort();
  stopStream();
  clearTimeout(refreshTimer);
  overviewController?.abort();
  overviewPromise = null;
  disposeRoute();
  Object.assign(state, { status: null, now: null, today: null });
  navigation.hidden = true;
  logout.hidden = true;
  grantBanner.hidden = true;
  if (paletteOpen) paletteOpen.hidden = true;
  if (pageTitle) pageTitle.textContent = locked ? L('Kilitli', 'Locked') : L('Giriş', 'Sign in');
  notify('');
  connectionState(locked ? 'locked' : 'login');
  document.title = L(`kapi · ${locked ? 'Kilitli' : 'Giriş'}`, `kapi · ${locked ? 'Locked' : 'Sign in'}`);
  routeController = new AbortController();
  current = loginView({ locked, afterSetup: justSetUp, signal: routeController.signal, onSuccess: enter });
  content.append(current.node);
  content.setAttribute('aria-busy', 'false');
  content.querySelector('h1')?.focus({ preventScroll: true });
}
onAuthChange(showLogin);

/** İlk kurulum (sunucu `--setup` kipinde, kasa yok): giriş ekranı yerine kurulum ekranı. */
function showSetup(info) {
  sessionGeneration++;
  authenticated = false;
  wizardOn = false;
  bootController?.abort();
  stopStream();
  clearTimeout(refreshTimer);
  overviewController?.abort();
  overviewPromise = null;
  disposeRoute();
  Object.assign(state, { status: null, now: null, today: null });
  navigation.hidden = true;
  logout.hidden = true;
  if (paletteOpen) paletteOpen.hidden = true;
  if (pageTitle) pageTitle.textContent = L('İlk kurulum', 'First-time setup');
  notify('');
  connectionState('setup');
  document.title = L('kapi · İlk kurulum', 'kapi · First-time setup');
  routeController = new AbortController();
  // Sunucu rolü: 8 adımlı sihirbaz (1-4 burada, kasa kilitli kalır; giriş sonrası 5-8 `showOnboarding`). Masaüstü: eski tek form.
  if (isServerSetup(info)) current = serverSetupView({ info, signal: routeController.signal, onDone: () => { justSetUp = true; boot(); } });
  else current = setupView({ info, signal: routeController.signal, onDone: boot });
  content.append(current.node);
  content.setAttribute('aria-busy', 'false');
  content.querySelector('h1')?.focus({ preventScroll: true });
}
onSetupRequired(() => showSetup({ setup_required: true, code_active: true }));

function broadcast() {
  current?.update?.(state);
  const version = state.status?.kapi?.version;
  if (typeof version === 'string') document.getElementById('version').textContent = `kapi ${version}`;
}

async function refreshOverview() {
  if (!authenticated) return;
  if (overviewPromise) return overviewPromise;
  const epoch = sessionGeneration;
  overviewController = new AbortController();
  const signal = overviewController.signal;
  const request = (async () => {
    try {
      const snapshot = await api('/v1/panel/overview', { signal });
      if (!authenticated || epoch !== sessionGeneration) return;
      if (snapshot && typeof snapshot === 'object') {
        state.status = snapshot.status ?? state.status;
        state.now = snapshot.now ?? null;
        state.today = snapshot.today ?? null;
        if (state.status?.kapi?.locked) { showLogin(true); return; }
        broadcast();
      }
    } catch (error) {
      if (authenticated && epoch === sessionGeneration && error.name !== 'AbortError') notify(error.message, true);
    }
  })();
  overviewPromise = request;
  try { await request; }
  finally { if (overviewPromise === request) overviewPromise = null; }
}

function scheduleRefresh(name) {
  clearTimeout(refreshTimer);
  refreshTimer = setTimeout(() => {
    if (!authenticated) return;
    refreshOverview();
    current?.onLive?.(name);
  }, 650);
}

function beginStream() {
  stopStream();
  stopStream = connectStream({
    onConnection: connectionState,
    onLocked: () => showLogin(true),
    onReconnect: () => { refreshOverview(); current?.onLive?.('reconnect'); },
    onEvent: (name, payload) => {
      if (!authenticated) return;
      if (name === 'hello') {
        if (payload?.status) state.status = payload.status;
        if (payload?.now) state.now = payload.now;
      } else if (name === 'status' && payload && typeof payload === 'object') state.status = payload;
      else if (name === 'now') state.now = payload;
      if (state.status?.kapi?.locked) { showLogin(true); return; }
      if (['usage', 'event', 'productivity'].includes(name)) scheduleRefresh(name);
      else broadcast();
    },
  });
}

/** Görünümlere verilen bağlam; `role` sunucu rolünde yerel kaynakları ve gönderim hedefini gizletir. */
function viewContext(signal) {
  return { state, signal, notify, refreshOverview, locked: () => showLogin(true), api: scopedApi(signal), role };
}

/** Giriş sonrası 5-8. adımlar (sunucu rolü, `panel/onboarding` bitmemişse). Gezinme ve canlı akış sihirbaz bitene dek kapalıdır. */
function showOnboarding(doc) {
  wizardOn = true;
  stopStream();
  clearTimeout(refreshTimer);
  disposeRoute();
  navigation.hidden = true;
  logout.hidden = false;
  if (paletteOpen) paletteOpen.hidden = true;
  if (pageTitle) pageTitle.textContent = L('İlk kurulum', 'First-time setup');
  document.title = L('kapi · İlk kurulum', 'kapi · First-time setup');
  notify('');
  connectionState('setup');
  routeController = new AbortController();
  current = onboardingView({ ctx: viewContext(routeController.signal), doc, onFinish: () => { wizardOn = false; wizardDismissed = true; enter(); } });
  content.append(current.node);
  content.setAttribute('aria-busy', 'false');
}

async function renderRoute() {
  if (!authenticated || wizardOn) return;
  if (location.hash === '#content' && current) return;
  let route = location.hash.replace(/^#\/?/, '');
  if (!Object.hasOwn(routes, route)) {
    route = 'genel';
    history.replaceState(null, '', '#/genel');
  }
  disposeRoute();
  const id = generation;
  routeController = new AbortController();
  const signal = routeController.signal;
  for (const link of navigation.querySelectorAll('a')) {
    if (link.hash === `#/${route}`) link.setAttribute('aria-current', 'page');
    else link.removeAttribute('aria-current');
  }
  document.title = `kapi · ${titles[route]}`;
  if (pageTitle) pageTitle.textContent = titles[route];
  content.setAttribute('aria-busy', 'true');
  content.append(el('p', { class: 'loading', role: 'status' }, L('Veriler alınıyor…', 'Loading data…')));
  const ctx = viewContext(signal);
  try {
    const view = await routes[route](ctx);
    if (signal.aborted || generation !== id) { view.dispose?.(); return; }
    current = view;
    content.replaceChildren(view.node);
    content.setAttribute('aria-busy', 'false');
    content.querySelector('h1')?.focus({ preventScroll: true });
  } catch (error) {
    if (signal.aborted || generation !== id || error.name === 'AbortError') return;
    const detail = errorBox();
    showError(detail, error);
    content.replaceChildren(heading(titles[route], L('Veriler şu anda yüklenemedi.', 'Data couldn’t be loaded right now.'), '—'), detail, button(L('Yeniden dene', 'Try again'), renderRoute));
    content.setAttribute('aria-busy', 'false');
  }
}

async function enter() {
  overviewController?.abort();
  overviewPromise = null;
  sessionGeneration++;
  authenticated = true;
  navigation.hidden = false;
  logout.hidden = false;
  if (paletteOpen) paletteOpen.hidden = false;
  notify('');
  disposeRoute();
  content.setAttribute('aria-busy', 'true');
  content.append(el('p', { class: 'loading', role: 'status' }, L('Genel durum alınıyor…', 'Loading status…')));
  const epoch = sessionGeneration;
  refreshGrantBanner();
  await refreshOverview();
  if (!authenticated || epoch !== sessionGeneration) return;
  justSetUp = false;
  if (role === 'server' && !wizardDismissed) {
    const doc = await api('/v1/panel/onboarding').catch(() => null);
    if (!authenticated || epoch !== sessionGeneration) return;
    if (onboardingPending(doc)) { showOnboarding(doc); return; }
  }
  await renderRoute();
  if (authenticated && epoch === sessionGeneration) beginStream();
}

async function boot() {
  bootController?.abort();
  overviewController?.abort();
  bootController = new AbortController();
  const signal = bootController.signal;
  // Kurulum kipinde yalnız bu uç ve statik dosyalar çalışır; kasa varken 404 döner (kurulum yolu yok).
  const setup = await api('/v1/setup', { signal }).catch(() => null);
  if (signal.aborted) return;
  if (setup?.setup_required === true) { showSetup(setup); return; }
  const results = await Promise.allSettled([
    api('/health', { signal }), api('/v1/panel/session', { signal }),
  ]);
  if (signal.aborted) return;
  const health = results[0].status === 'fulfilled' ? results[0].value : null;
  const session = results[1].status === 'fulfilled' ? results[1].value : null;
  role = roleOf(session) ?? role;
  if (typeof health?.version === 'string') document.getElementById('version').textContent = `kapi ${health.version}`;
  if (session?.locked || health?.locked) showLogin(true);
  else if (session?.authenticated === true) await enter();
  else if (session?.authenticated === false) showLogin(false);
  else {
    connectionState(L('kapi’ye ulaşılamıyor', 'Can’t reach kapi'));
    content.setAttribute('aria-busy', 'false');
    content.replaceChildren(heading(L('Bağlantı kurulamadı', 'Couldn’t connect'), L('Oturum bilgisi alınamadı. kapi’nin çalıştığını kontrol et.', 'Couldn’t read the session. Check that kapi is running.'), '—'), button(L('Yeniden dene', 'Try again'), boot));
  }
}

const go = route => { location.hash = `#/${route}`; };
const palette = setupPalette({
  isActive: () => authenticated,
  commands: () => [
    ...Array.from(navigation.querySelectorAll('a')).map(link => ({ group: L('Git', 'Go'), label: link.textContent.trim(), hint: link.dataset.key ? `g ${link.dataset.key}` : '', go: link.dataset.key, run: () => go(link.hash.slice(2)) })),
    { group: L('Git', 'Go'), label: L('Uygulamaya geç', 'Go to the app'), keywords: 'app uygulama site', run: () => { location.href = '/app/'; } },
    { group: L('Görünüm', 'Appearance'), label: L('Sistem temasını kullan', 'Use the system theme'), keywords: 'tema', run: () => document.querySelector('[data-theme-choice="system"]')?.click() },
    { group: L('Görünüm', 'Appearance'), label: L('Açık tema', 'Light theme'), keywords: 'tema light', run: () => document.querySelector('[data-theme-choice="light"]')?.click() },
    { group: L('Görünüm', 'Appearance'), label: L('Koyu tema', 'Dark theme'), keywords: 'tema dark', run: () => document.querySelector('[data-theme-choice="dark"]')?.click() },
    ...(globalThis.kapiAccent?.list ?? []).map(item => ({ group: L('Aksan rengi', 'Accent colour'), label: L(item.name[0], item.name[1]), keywords: `aksan renk accent colour color ${item.id}`, run: () => globalThis.kapiAccent.set(item.id) })),
    { group: L('Dil', 'Language'), label: 'Türkçe', keywords: 'dil language turkish tr', run: () => changeLanguage('tr') },
    { group: L('Dil', 'Language'), label: 'English', keywords: 'dil language ingilizce en', run: () => changeLanguage('en') },
    { group: L('Eylem', 'Action'), label: L('kapi’yi kilitle', 'Lock kapi'), keywords: 'lock kasa', run: async () => { try { await api('/v1/lock', { method: 'POST' }); showLogin(true); } catch (error) { notify(error.message, true); } } },
    { group: L('Eylem', 'Action'), label: L('Oturumu kapat', 'Sign out'), keywords: L('çıkış logout', 'çıkış logout sign out'), run: () => logout.click() },
  ],
});
paletteOpen?.addEventListener('click', () => palette.open());

logout.addEventListener('click', async () => {
  logout.disabled = true;
  try { await api('/v1/panel/logout', { method: 'POST' }); showLogin(false); }
  catch (error) { if (authenticated) notify(error.message, true); }
  finally { logout.disabled = false; }
});
window.addEventListener('hashchange', renderRoute);
window.addEventListener('pagehide', () => {
  stopStream();
  clearTimeout(refreshTimer);
  bootController?.abort();
  overviewController?.abort();
  disposeRoute();
  Object.assign(state, { status: null, now: null, today: null });
});
window.addEventListener('pageshow', event => { if (event.persisted) boot(); });
document.addEventListener('visibilitychange', () => {
  if (!document.hidden && authenticated) { refreshOverview(); current?.onLive?.('reconnect'); }
});
boot();
