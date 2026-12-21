import { L } from '../i18n.js';
import { el, text, button, actions, errorBox, showError, rich } from './ui.js';
import { SERVER_STEPS, wizardShell, stepFrame, notice } from './wizard-ui.js';
import { connectComputer } from './connect-computer.js';
import { sourcesView } from './sources.js';
import { run } from './sync-text.js';

/** `GET|PUT /v1/panel/onboarding` adımı → 8 adımlı şeritteki sıra (0 tabanlı). 1-4. adımlar kurulum ekranındadır. */
export const ONBOARDING_INDEX = { connect: 4, sources: 5, activitywatch: 6, done: 7 };
const NEXT = { connect: 'sources', sources: 'activitywatch', activitywatch: 'done' };

/** Kaydedilmiş adım sihirbazı hâlâ gerektiriyor mu (`done` ya da bilinmeyen: hayır). */
export const onboardingPending = doc => Boolean(doc && typeof doc.step === 'string' && doc.step !== 'done' && Object.hasOwn(ONBOARDING_INDEX, doc.step));

/**
 * VDS panel sihirbazı, 5-8. adımlar (giriş yapıldıktan sonra): bilgisayarı bağla, bulut kaynakları, ActivityWatch izni,
 * bitti. Her adım geçişi `PUT /v1/panel/onboarding` ile kaydedilir; sayfa yenilenince kalınan adımdan sürülür.
 * `ctx`: panelin görünüm bağlamı (api, signal, notify, refreshOverview, state, role). `onFinish`: panele geç.
 */
export function onboardingView({ ctx, doc, onFinish }) {
  let skipped = Array.isArray(doc?.skipped) ? [...doc.skipped] : [];
  let step = Object.hasOwn(ONBOARDING_INDEX, doc?.step) ? doc.step : 'connect';
  let child = null, disposed = false, busy = false;
  const alive = () => !disposed && !ctx.signal?.aborted;
  const shell = wizardShell({ steps: SERVER_STEPS, onClose: () => close() });
  const dropChild = () => { child?.dispose?.(); child = null; };

  const saveStep = async (next, skip) => {
    if (skip && !skipped.includes(skip)) skipped = [...skipped, skip];
    const result = await ctx.api('/v1/panel/onboarding', { method: 'PUT', body: { step: next, skipped } });
    if (Array.isArray(result?.skipped)) skipped = result.skipped;
    return result;
  };

  /** Adımı kaydedip bir sonrakine geçer; hata olursa adımda kalır ve metni gösterir. */
  const advance = async (errorNode, skip, trigger) => {
    if (busy || !alive()) return;
    busy = true;
    if (trigger) trigger.disabled = true;
    try {
      await saveStep(NEXT[step], skip);
      if (!alive()) return;
      show(NEXT[step]);
    } catch (failure) {
      if (failure.name !== 'AbortError' && errorNode?.isConnected !== false) showError(errorNode, failure);
    } finally {
      busy = false;
      if (trigger && trigger.isConnected !== false) trigger.disabled = false;
    }
  };

  async function close() {
    if (busy || !alive()) return;
    busy = true;
    try { await saveStep('done', null); } catch { /* kapatma yine de sürer */ }
    finally { busy = false; }
    if (alive()) onFinish();
  }

  // ---- 5. bilgisayarı bağla ---------------------------------------------------------------------------
  function connectStep() {
    const error = errorBox();
    const next = el('button', { type: 'button', class: 'primary', disabled: true, onClick: () => advance(error, null, next) }, L('Devam', 'Continue'));
    const skip = button(L('Şimdilik atla', 'Skip for now'), () => advance(error, 'connect', skip), 'quiet');
    child = connectComputer({ api: ctx.api, signal: ctx.signal, onConnected: () => { next.disabled = false; } });
    child.ready.then(() => { if (alive() && child && (child.phase === 'connected' || child.devices.length > 0)) next.disabled = false; });
    return stepFrame({ icon: 'monitor', title: L('Bilgisayarını bağla', 'Connect your computer'), lead: L('Verin bilgisayarında toplanır ve bu sunucuya gönderilir. Bağlamak için tek bir kod yeter; parmak izlerini karşılaştırıp onaylarsın.', 'Your data is collected on your computer and sent to this server. A single code is enough to connect; you compare fingerprints and approve.') },
      child.node, error,
      el('div', { class: 'wz-actions' }, skip, next));
  }

  // ---- 6. bulut kaynakları ------------------------------------------------------------------------------
  function sourcesStep() {
    const error = errorBox();
    const embed = el('div', { class: 'wz-embed' }, el('p', { class: 'loading', role: 'status' }, L('Kaynaklar alınıyor…', 'Loading sources…')));
    Promise.resolve().then(() => sourcesView(ctx)).then(view => {
      if (!alive() || step !== 'sources') { view.dispose?.(); return; }
      child = view;
      embed.replaceChildren(view.node);
    }).catch(failure => { if (failure.name !== 'AbortError' && alive()) { embed.replaceChildren(); showError(error, failure); error.hidden = false; embed.append(error); } });
    const next = el('button', { type: 'button', class: 'primary', onClick: () => advance(error, null, next) }, L('Devam', 'Continue'));
    const skip = button(L('Şimdilik atla', 'Skip for now'), () => advance(error, 'sources', skip), 'quiet');
    return stepFrame({ icon: 'cloud', title: L('Bulut kaynaklarını aç', 'Turn on cloud sources'), lead: L('Sunucu bu kaynakları kendisi çeker; bilgisayarının açık olması gerekmez. İstediğini şimdi aç, gerisini sonra Kaynaklar sayfasından ayarlarsın.', 'The server fetches these sources by itself; your computer doesn’t need to be on. Turn on what you want now and set up the rest later on the Sources page.') },
      embed, error, el('div', { class: 'wz-actions' }, skip, next));
  }

  // ---- 7. ActivityWatch izni ----------------------------------------------------------------------------
  function activityStep() {
    const error = errorBox();
    const info = el('div', { class: 'stack' }, el('p', { class: 'loading', role: 'status' }, L('Durum alınıyor…', 'Reading status…')));
    let missing = 0;
    const grant = el('button', { type: 'button', class: 'primary', hidden: true }, L('ActivityWatch iznini ver', 'Grant ActivityWatch permission'));
    grant.addEventListener('click', () => run(grant, error, async () => {
      const result = await ctx.api('/v1/sync/grant-activitywatch', { method: 'POST', body: {} });
      if (!alive()) return;
      await refresh(Number.isFinite(result?.granted) ? result.granted : null);
    }));
    async function refresh(granted = null) {
      const status = await ctx.api('/v1/sync/status');
      if (!alive()) return;
      missing = Number(status?.activitywatch_missing) || 0;
      const others = Array.isArray(status?.devices) ? status.devices.filter(item => item && item.is_self !== true && item.status === 'active').length : 0;
      grant.hidden = missing === 0;
      info.replaceChildren(...[
        el('p', {}, L('ActivityWatch bilgisayarında çalışır; VDS onun verisini grupla ancak izin verirsen paylaşır. Bu sunucuda ActivityWatch çalışmaz.', 'ActivityWatch runs on your computer; your server (VPS/VDS) shares its data with the group only if you grant permission. ActivityWatch doesn’t run on this server.')),
        granted !== null ? notice('ok', L('İzin verildi', 'Permission granted'), L(`${granted} cihaza ActivityWatch kaynağı verildi.`, `ActivityWatch source granted to ${granted} devices.`)) : null,
        missing > 0 ? notice('warn', L(`${missing} bilgisayarda ActivityWatch izni eksik`, `ActivityWatch permission missing on ${missing} computers`), L('Bu bilgisayarlar ActivityWatch ile veri topluyorsa izni ver.', 'If these computers collect data with ActivityWatch, grant the permission.'))
          : others > 0 ? notice('ok', L('Bağlı bilgisayarlarda izin tamam', 'Permission is in place on connected computers'), L('Yapılacak bir şey yok.', 'Nothing to do.'))
            : notice('warn', L('Henüz bağlı bilgisayar yok', 'No connected computer yet'), L('Bilgisayarını bağladıktan sonra bu izni Senkron sayfasından verebilirsin.', 'After you connect a computer you can grant this on the Sync page.')),
      ].filter(Boolean));
    }
    refresh().catch(failure => { if (failure.name !== 'AbortError' && alive()) { info.replaceChildren(); showError(error, failure); } });
    const next = el('button', { type: 'button', class: 'primary', onClick: () => advance(error, null, next) }, L('Devam', 'Continue'));
    const skip = button(L('Şimdilik atla', 'Skip for now'), () => advance(error, 'activitywatch', skip), 'quiet');
    return stepFrame({ icon: 'pulse', title: L('ActivityWatch iznini ver', 'Grant ActivityWatch permission'), lead: L('Bilgisayarlarının ActivityWatch verisinin sunucuya ve diğer cihazlara akması için tek seferlik bir izin.', 'A one-time permission so your computers’ ActivityWatch data can flow to the server and to your other devices.') },
      info, error, el('div', { class: 'wz-actions' }, grant, skip, next));
  }

  // ---- 8. bitti -----------------------------------------------------------------------------------------
  function doneStep() {
    const lock = el('span', { class: 'badge' }, L('denetleniyor…', 'checking…'));
    ctx.api('/v1/panel/session').then(session => {
      if (!alive()) return;
      lock.textContent = session?.locked ? L('kilitli', 'locked') : L('açık', 'unlocked');
      lock.className = `badge ${session?.locked ? 'warn' : 'good'}`;
    }).catch(() => { if (alive()) lock.textContent = L('okunamadı', 'unreadable'); });
    const finish = el('button', { type: 'button', class: 'primary', onClick: () => onFinish() }, L('Panele geç', 'Go to the panel'));
    return stepFrame({ icon: 'check', tone: 'ok', title: L('Hazırsın', 'You’re all set'), lead: L('Sunucun kuruldu. Bundan sonra bilgisayarın veriyi buraya gönderir, bulut kaynakları kendiliğinden çekilir.', 'Your server is set up. From now on your computer sends data here and cloud sources are fetched automatically.') },
      el('div', { class: 'wz-card' }, el('h2', {}, L('Kilit durumu', 'Lock status')), el('p', {}, L('Kasa şu an: ', 'The vault is now: '), lock),
        el('p', { class: 'hint' }, rich(L('Sunucu yeniden başlarsa kilitli açılır ve sen parolanı yazana kadar veri toplanmaz. Kilitliyken `/health` yanıtı `locked: true` döner; bir izleme aracıyla (ör. Uptime Kuma) bu alanı izleyip kilitli kalırsa haber alabilirsin.', 'If the server restarts it opens locked and no data is collected until you type your password. While locked, `/health` answers `locked: true`; watch that field with a monitoring tool (e.g. Uptime Kuma) to be told when it stays locked.')))),
      el('div', { class: 'wz-card' }, el('h2', {}, L('Güncelleme', 'Updates')), el('p', { class: 'hint' }, L('Güncellemeden sonra sunucu yeniden başlar ve kilitli açılır; kilidi panelden parolanla aç. Yeni sürümleri Güncelleme sayfasından görürsün.', 'After an update the server restarts and opens locked; unlock it from the panel with your password. New versions appear on the Updates page.'))),
      el('div', { class: 'wz-actions' }, finish));
  }

  function show(name) {
    dropChild();
    step = name;
    const render = { connect: connectStep, sources: sourcesStep, activitywatch: activityStep, done: doneStep }[name];
    shell.setStep(ONBOARDING_INDEX[name], render());
  }

  show(step);
  return { node: shell.node, get step() { return step; }, get skipped() { return [...skipped]; }, dispose() { disposed = true; dropChild(); } };
}
