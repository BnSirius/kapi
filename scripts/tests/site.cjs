// Repo kökünden, yalnızca statik site kaynaklarını geçici izole alana aktar:
// tar -cf - site/index.html site/guide.html site/assets/landing.js site/assets/guide.js site/assets/styles.css | /usr/bin/python3 -I -S scripts/agent-safe-run.py sh -ec 'tar -xf - -C /tmp; node --test scripts/tests/site.cjs'
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { JSDOM } = require('../../app/node_modules/jsdom');
const { NowState } = require('../../spec/openapi/wire-models.json');

const source = path => readFileSync('/tmp/site/' + path, 'utf8');
const tick = () => new Promise(resolve => setTimeout(resolve, 30));

function page(t, name, before = () => {}) {
  // Opaque origin: storage is unavailable. No subresource loading or real clipboard.
  const dom = new JSDOM(source(name + '.html'), {
    runScripts: 'outside-only', pretendToBeVisual: true,
  });
  const { window } = dom;
  const doc = window.document;
  const errors = [];
  window.addEventListener('error', event => errors.push(event.message));
  t.after(() => {
    window.close();
    assert.deepEqual(errors, []);
  });
  window.matchMedia = () => ({ matches: true });
  const one = selector => doc.querySelector(selector);
  const all = selector => [...doc.querySelectorAll(selector)];
  const key = (el, value) => el.dispatchEvent(new window.KeyboardEvent('keydown', {
    key: value, bubbles: true, cancelable: true,
  }));
  before(doc);
  window.eval(source('assets/' + (name === 'index' ? 'landing' : 'guide') + '.js'));
  return { window, doc, one, all, key };
}

for (const name of ['index', 'guide']) {
  test(name + ' — menü odağı ve kapalı depolamayla dil geçişi', t => {
    const { doc, one, all, key } = page(t, name);
    const toggle = one('.mobile-nav-btn');
    toggle.focus();
    toggle.click();
    assert.equal(doc.activeElement, one('.site-nav a'));
    key(doc.activeElement, 'Escape');
    assert.equal(doc.activeElement, toggle);
    assert.equal(toggle.getAttribute('aria-expanded'), 'false');
    for (const lang of ['en', 'tr']) {
      one('[data-lang=' + lang + ']').click();
      assert.equal(doc.documentElement.lang, lang);
      assert.doesNotMatch(doc.body.textContent, /<\/?code>|\bundefined\b/);
      for (const el of all('a[href^="#"]')) {
        if (el.hash) assert.ok(doc.getElementById(el.hash.slice(1)), el.hash);
      }
    }
  });
}

test('NowState — statik örnek, tüm alanlar ve gizli değerler', t => {
  let initial;
  const { one } = page(t, 'index', doc => {
    initial = JSON.parse(doc.getElementById('view-json-preview').textContent);
  });
  const read = () => JSON.parse(one('#view-json-preview').textContent);
  const full = read();
  assert.deepEqual(initial, full);
  assert.deepEqual(Object.keys(full).sort(), Object.keys(NowState.properties).sort());
  assert.ok(Number.isFinite(Date.parse(full.updated_at)));
  for (const [type, schema] of Object.entries(NowState.$defs)) {
    const slot = full[type.toLowerCase()];
    assert.deepEqual(Object.keys(slot).sort(), Object.keys(schema.properties).sort());
    assert.ok(Date.parse(slot.since) <= Date.parse(full.updated_at));
  }
  for (const view of ['site', 'friend', 'full']) {
    one('[data-view=' + view + ']').click();
    const expected = { ...full };
    if (view !== 'full') expected.app = null;
    if (view === 'site') expected.game = expected.watching = null;
    for (const lang of ['tr', 'en']) {
      one('[data-lang=' + lang + ']').click();
      assert.deepEqual(read(), expected);
      assert.equal(one('#view-json-preview').textContent, JSON.stringify(expected, null, 2));
      assert.equal(one('.json-key[data-key="listening"]').textContent, '"listening"');
      assert.equal(one('.json-string').textContent, JSON.stringify(full.listening.title));
      assert.equal(one('#view-json-preview').querySelectorAll('.json-null').length,
        Object.values(expected).filter(value => value === null).length);
    }
  }
});

test('Dönem değişimi, grafikler ve tam boy görsel', t => {
  const { one, all, doc, key } = page(t, 'index');
  for (const [period, count] of Object.entries({ day: 24, week: 7, month: 30, year: 12 })) {
    one('button[data-period=' + period + ']').click();
    assert.equal(one('#screen-heatmap').dataset.period, period);
    assert.equal(all('.heatmap-cell').length, count);
    for (const selector of ['.heatmap-cell', '#music-points circle']) {
      const items = all(selector);
      const stops = items.filter(el => el.tabIndex === 0);
      assert.equal(stops.length, 1, selector);
      stops[0].focus();
      key(stops[0], 'ArrowRight');
      assert.notEqual(doc.activeElement, stops[0]);
      assert.ok(items.includes(doc.activeElement));
    }
  }
  for (const group of all('[role=tablist]')) {
    const active = group.querySelector('[aria-selected=true]');
    active.focus();
    key(active, 'ArrowRight');
    assert.equal(active.getAttribute('aria-selected'), 'false');
    assert.equal(doc.activeElement, group.querySelector('[aria-selected=true]'));
    const panel = doc.getElementById(doc.activeElement.getAttribute('aria-controls'));
    assert.equal(panel.getAttribute('aria-labelledby'), doc.activeElement.id);
  }
  for (const tab of all('button[data-screen]')) {
    tab.click();
    const img = one('#screen-preview-img');
    assert.equal(img.closest('a').getAttribute('href'), img.getAttribute('src'));
    assert.equal(img.getAttribute('width'), '1440');
    assert.equal(img.getAttribute('height'), '900');
  }
});

test('Docker hazırlığı ve kurulum kodu', t => {
  const { one, all } = page(t, 'guide');
  for (const lang of ['en', 'tr']) {
    one('[data-lang=' + lang + ']').click();
    for (const id of ['desktop', 'docker']) assert.ok(one('#' + id + ' a[href="#quick-start"]'));
    const docker = one('#docker').textContent;
    assert.ok(docker.includes('ACME_EMAIL') && docker.indexOf('ACME_EMAIL') < docker.indexOf('up -d'));
    assert.ok(all('#docker pre code').some(el =>
      el.textContent.trim() === 'docker compose exec kapi kapi setup-code --data-dir /data'));
  }
});

test('Pano reddi, başarısız eski yöntem ve art arda kopyalama', async t => {
  const { window, doc, one } = page(t, 'guide');
  const btn = one('.copy-btn');
  const status = one('#copy-status');
  doc.execCommand = () => false;
  btn.click();
  await tick();
  assert.ok(status.textContent.trim());
  assert.ok(!btn.classList.contains('is-copied'));
  assert.ok(btn.classList.contains('is-error'));
  assert.equal(window.getSelection().toString(), one('.code-block pre code').textContent);
  assert.ok(one('.copy-error').textContent.trim());
  const clipboard = { writeText: async () => { throw Error('Denied'); } };
  Object.defineProperty(window.navigator, 'clipboard', { value: clipboard });
  status.textContent = '';
  btn.click();
  await tick();
  assert.ok(status.textContent.trim());
  assert.ok(!btn.classList.contains('is-copied'));
  assert.ok(btn.classList.contains('is-error'));
  const copied = [];
  clipboard.writeText = async text => copied.push(text);
  for (let i = 0; i < 10; i++) btn.click();
  await tick();
  assert.deepEqual(copied, [one('.code-block pre code').textContent]);
  assert.ok(btn.classList.contains('is-copied'));
  assert.ok(!btn.classList.contains('is-error'));
  assert.equal(one('.copy-error'), null);
});

test('Rehber giriş düzeni, mobil ve masaüstü içindekiler, senkron adımları ve ilk veri bağlantıları', t => {
  const { window, doc, one, all } = page(t, 'guide');
  const h1 = one('h1');
  const toc = one('.guide-toc');
  assert.ok(h1.compareDocumentPosition(toc) & window.Node.DOCUMENT_POSITION_FOLLOWING);

  const pathLinks = all('.guide-paths a');
  assert.equal(pathLinks.length, 3);
  for (const link of pathLinks) {
    assert.ok(link.hash && doc.getElementById(link.hash.slice(1)), link.getAttribute('href'));
  }

  const tocDetails = one('.guide-toc-details');
  const tocSummary = one('.toc-summary');
  assert.equal(tocDetails.open, false);
  assert.equal(tocSummary.getAttribute('tabindex'), null);
  tocDetails.open = true;
  one('.guide-toc .toc-link').click();
  assert.equal(tocDetails.open, false);

  for (const lang of ['en', 'tr']) {
    one('[data-lang=' + lang + ']').click();
    const syncText = one('#sync').textContent;
    for (const cmd of [
      'sync enable', 'sync invite', 'sync join', 'sync approve',
      'sync join-confirm', 'sync finalize', 'sync join-finish',
      'sync push-target', '--server-device',
    ]) {
      assert.ok(syncText.includes(cmd), lang + ': missing ' + cmd);
    }
    assert.doesNotMatch(syncText, /<\/?code>|\bundefined\b/);

    for (const id of ['desktop', 'docker']) {
      assert.ok(one('#' + id + ' a[href="#sources"]'), lang + ': ' + id + ' missing #sources link');
      assert.ok(one('#' + id).textContent.includes('/app'), lang + ': ' + id + ' missing /app');
    }
    assert.ok(one('#docker').textContent.includes('unlock'), lang + ': #docker missing unlock');
  }
});

test('Masaüstü içindekiler kapanmaz ve görünüm geçişlerinde senkron kalır', t => {
  let listener = null;
  const mq = {
    matches: false,
    addEventListener(type, fn) {
      if (type === 'change') listener = fn;
    },
  };
  const { one } = page(t, 'guide', doc => {
    doc.defaultView.matchMedia = () => mq;
  });
  const tocDetails = one('.guide-toc-details');
  const tocSummary = one('.toc-summary');
  assert.equal(tocDetails.open, true);
  assert.equal(tocSummary.getAttribute('tabindex'), '-1');
  tocSummary.click();
  assert.equal(tocDetails.open, true);

  mq.matches = true;
  listener();
  assert.equal(tocDetails.open, false);
  assert.equal(tocSummary.getAttribute('tabindex'), null);

  mq.matches = false;
  listener();
  assert.equal(tocDetails.open, true);
  assert.equal(tocSummary.getAttribute('tabindex'), '-1');
});

test('Tanıtım sayfası eleştiri düzeltmeleri ve grafik tutarlılığı', t => {
  const { window, doc, one, all } = page(t, 'index');

  const demo = one('.view-lock-demo');
  const flow = one('.flow-grid');
  assert.ok(demo.compareDocumentPosition(flow) & window.Node.DOCUMENT_POSITION_FOLLOWING);

  assert.equal(all('.mini-spark').length, 0);
  assert.ok(one('.chart-axis'));
  assert.ok(one('.heatmap-legend'));

  const parseMinutesTr = label => {
    const match = label.match(/:\s*(?:([\d.]+)\s*sa)?\s*(?:(\d+)\s*dk)?\s*\(/);
    assert.ok(match, 'Unparsed TR duration: ' + label);
    const hours = match[1] ? Number(match[1].replaceAll('.', '')) : 0;
    const mins = match[2] ? Number(match[2]) : 0;
    assert.ok(hours > 0 || mins > 0, 'Zero duration: ' + label);
    return hours * 60 + mins;
  };

  for (const period of ['day', 'week', 'month', 'year']) {
    one('button[data-period=' + period + ']').click();
    const dots = all('#music-dots circle');
    const hits = all('#music-points circle');
    assert.ok(dots.length > 0, period + ': no dots');
    assert.equal(dots.length, hits.length, period + ': dots/hits mismatch');
    const series = hits.map((hit, idx) => {
      assert.equal(dots[idx].getAttribute('r'), '5.5', period + ': dot radius');
      assert.equal(hit.getAttribute('r'), '18', period + ': hit radius');
      return {
        y: Number(hit.getAttribute('cy')),
        minutes: parseMinutesTr(hit.getAttribute('aria-label')),
      };
    });
    for (let i = 0; i < series.length; i++) {
      for (let j = 0; j < series.length; j++) {
        if (series[i].minutes > series[j].minutes) {
          assert.ok(series[i].y < series[j].y, period + ': expected lower y for higher minutes');
        } else if (series[i].minutes < series[j].minutes) {
          assert.ok(series[i].y > series[j].y, period + ': expected higher y for lower minutes');
        } else {
          assert.equal(series[i].y, series[j].y, period + ': expected equal y for equal minutes');
        }
      }
    }
  }

  const live = one('#view-live-status');
  assert.equal(live.textContent.trim(), '');

  for (const [view, hiddenSources, visibleSources, expectedCount] of [
    ['site', ['watching', 'app', 'game'], ['listening'], '1'],
    ['friend', ['app'], ['listening', 'watching', 'game'], '3'],
    ['full', [], ['listening', 'watching', 'app', 'game'], '4'],
  ]) {
    one('[data-view=' + view + ']').click();
    assert.ok(live.textContent.includes(expectedCount), view + ': live status missing count');
    for (const src of hiddenSources) {
      const val = one('.source-row[data-source=' + src + '] .source-val');
      assert.equal(val.getAttribute('aria-hidden'), 'true', view + ': ' + src + ' should be aria-hidden');
    }
    for (const src of visibleSources) {
      const val = one('.source-row[data-source=' + src + '] .source-val');
      assert.equal(val.getAttribute('aria-hidden'), null, view + ': ' + src + ' should be readable');
    }
  }
  assert.ok(doc.getElementById('view-live-status'));
});

test('Rehber eleştiri düzeltmeleri, satır içi kopyalama ve dil karşılıkları', async t => {
  const { window, doc, one, all } = page(t, 'guide');

  assert.ok(one('.source-table caption'));
  assert.ok(one('.source-table caption').textContent.trim().length > 0);

  const backLinks = all('.back-to-toc');
  assert.ok(backLinks.length > 0);
  for (const link of backLinks) {
    assert.equal(link.getAttribute('href'), '#guide-toc');
    assert.ok(doc.getElementById(link.hash.slice(1)));
  }

  const hsSteps = all('.sync-handshake > li');
  assert.equal(hsSteps.length, 6);
  for (const step of hsSteps) {
    assert.ok(step.textContent.includes('target/release/kapi'), 'missing target/release/kapi in handshake step');
  }

  const copied = [];
  Object.defineProperty(window.navigator, 'clipboard', {
    value: { writeText: async text => copied.push(text) },
  });
  const inlineRow = one('.sync-cmd-row');
  const inlineBtn = inlineRow.querySelector('.copy-btn-inline');
  const inlineCode = inlineRow.querySelector('code').textContent;
  const status = one('#copy-status');
  status.textContent = '';
  inlineBtn.click();
  await tick();
  assert.deepEqual(copied, [inlineCode]);
  assert.ok(inlineBtn.classList.contains('is-copied'));
  assert.ok(status.textContent.trim().length > 0);

  for (const lang of ['tr', 'en']) {
    one('[data-lang=' + lang + ']').click();

    const apiText = one('#api-views').textContent;
    assert.ok(apiText.includes('owner'), lang + ': #api-views missing owner');
    assert.ok(apiText.includes('/public/*'), lang + ': #api-views missing /public/*');
    assert.ok(
      lang === 'tr' ? apiText.includes('Kısıtlı görünüm') : apiText.includes('Scoped view'),
      lang + ': #api-views missing scoped view note'
    );
    assert.ok(
      lang === 'tr' ? apiText.includes('tokensız olarak herkese açık') : apiText.includes('publicly readable without a token'),
      lang + ': #api-views missing public readability note'
    );

    assert.ok(one('#sync').textContent.includes('sync reject'), lang + ': #sync missing sync reject');

    const secText = one('#security').textContent;
    assert.ok(secText.includes('kapi password'), lang + ': #security missing kapi password');
    assert.ok(secText.includes('kapi recovery-key rotate'), lang + ': #security missing kapi recovery-key rotate');

    if (lang === 'en') {
      const bodyText = doc.body.textContent;
      assert.ok(bodyText.includes('(Kaynaklar)'), 'EN guide missing (Kaynaklar)');
      assert.ok(bodyText.includes('(Senkron)'), 'EN guide missing (Senkron)');
    }
  }
});
