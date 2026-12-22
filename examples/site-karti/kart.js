// kapi "şu an / son dinlenenler" kartı: bağımlılıksız örnek tüketici (docs/PUBLIC-JSON.md).
//
// Yalnız tokensız `/public/*` uçlarını okur; hiçbir kimlik bilgisi göndermez. Bütün sunucu
// metinleri `textContent` / `alt` ile basılır; metni HTML olarak ayrıştıran hiçbir API kullanılmaz.
// Çekirdek (`createKart`) DOM bilmez: fetch, zamanlayıcılar ve görünüm dışarıdan verilir, bu
// yüzden sahte fetch ile test edilebilir. `domView` onu sayfaya bağlar.
(function (root) {
  'use strict';

  var DEFAULTS = {
    pollMs: 45000, // normal yoklama aralığı (30-60 sn arası makul)
    closedPollMs: 300000, // public kapalıyken (404) seyrek bak
    maxBackoffMs: 300000, // 429 / hata sonrası en uzun bekleme
    limit: 5, // timeline satır sayısı
    maxCoversPerRound: 6, // bir turda en çok bu kadar kapak isteği
    maxImageBytes: 600 * 1024, // sunucunun 512 KiB sınırının biraz üstü
  };

  var TEXT = {
    nowLabel: 'Şu an dinleniyor',
    recentLabel: 'Son dinlenenler',
    empty: 'Henüz gösterilecek bir şey yok.',
    closed: 'Public görünüm kapalı.',
    limited: 'Çok fazla istek; biraz bekleyip yeniden deneyeceğim.',
    error: 'kapi şu an ulaşılamıyor; yeniden deneyeceğim.',
    justNow: 'az önce',
  };

  // Sunucu metni olarak gelen her şey önce buradan geçer: yalnız kısa metin kabul edilir.
  function text(value, max) {
    return typeof value === 'string' ? value.slice(0, max || 300) : '';
  }

  // Taban URL: boş = bu sayfanın origin'i; aksi halde yalnız http(s), yol/sorgu yok.
  function normalizeBase(raw, pageOrigin) {
    var value = typeof raw === 'string' ? raw.trim() : '';
    if (value === '') {
      // file:// sayfalarının origin'i "null"dur: aynı-origin kurulumu yoktur, taban URL şart
      if (!/^https?:\/\//.test(pageOrigin || '')) throw new Error('Taban URL gerekli.');
      return pageOrigin;
    }
    var url = new URL(value);
    if (url.protocol !== 'https:' && url.protocol !== 'http:') throw new Error('Taban URL http(s) olmalı.');
    if (url.username || url.password || url.search || url.hash || (url.pathname !== '/' && url.pathname !== '')) {
      throw new Error('Taban URL yalnız şema, ad ve port içermeli.');
    }
    return url.origin;
  }

  function retryAfterMs(response) {
    var seconds = Number(response.headers && response.headers.get && response.headers.get('Retry-After'));
    return Number.isFinite(seconds) && seconds >= 1 ? Math.min(seconds, 300) * 1000 : 1000;
  }

  function normalizeItem(raw) {
    if (!raw || typeof raw !== 'object') return null;
    var meta = raw.meta && typeof raw.meta === 'object' ? raw.meta : {};
    var title = text(raw.title, 200);
    if (title === '') return null;
    return {
      id: text(raw.id, 200),
      title: title,
      artist: text(meta.artist, 200) || text(raw.subtitle, 200),
      album: text(meta.album, 200),
      at: text(raw.started_at, 40),
    };
  }

  function normalizeNow(raw) {
    var listening = raw && typeof raw === 'object' ? raw.listening : null;
    if (!listening || typeof listening !== 'object') return null;
    var title = text(listening.title, 200);
    if (title === '') return null;
    return {
      title: title,
      artist: text(listening.artist, 200),
      album: text(listening.album, 200),
      since: text(listening.since, 40),
    };
  }

  function sameTrack(now, item) {
    var fold = function (s) { return s.trim().toLowerCase(); };
    return fold(now.title) === fold(item.title) && fold(now.artist) === fold(item.artist);
  }

  function createKart(options) {
    var o = Object.assign({}, DEFAULTS, options);
    var base = normalizeBase(o.base, o.pageOrigin);
    var doFetch = o.fetch;
    var setTimer = o.setTimeout;
    var clearTimer = o.clearTimeout;
    var random = o.random || Math.random;
    var view = o.view;
    var objectUrl = o.objectUrl; // { create(blob), revoke(url) }
    var isHidden = o.isHidden || function () { return false; };

    var running = false;
    var timer = null;
    var controller = null;
    var failures = 0;
    var model = { status: 'loading', now: null, nowCoverId: '', items: [], retryInS: 0 };
    var covers = new Map(); // olay kimliği -> blob URL | null (kapak yok)
    var round = 0;

    function url(path) {
      return base + path;
    }

    function get(path, signal, accept) {
      return doFetch(url(path), {
        method: 'GET',
        mode: 'cors',
        credentials: 'omit', // çerez / Authorization asla gitmez
        cache: 'no-store',
        redirect: 'error',
        referrerPolicy: 'no-referrer',
        headers: { Accept: accept },
        signal: signal,
      });
    }

    function schedule(delay) {
      if (timer !== null) clearTimer(timer);
      timer = null;
      if (!running || isHidden()) return;
      var jitter = 0.9 + 0.2 * random();
      timer = setTimer(function () { timer = null; return refresh(); }, Math.round(delay * jitter));
    }

    function publish() {
      view.render({
        status: model.status,
        now: model.now,
        nowCoverId: model.nowCoverId,
        items: model.items,
        retryInS: model.retryInS,
        cover: function (id) { return covers.get(id) || null; },
      });
    }

    async function refresh() {
      if (!running) return;
      if (controller) controller.abort();
      var mine = new AbortController();
      controller = mine;
      var current = ++round;
      var wait = o.pollMs;
      try {
        var replies = await Promise.all([
          get('/public/now', mine.signal, 'application/json'),
          get('/public/timeline?type=listen&limit=' + encodeURIComponent(o.limit), mine.signal, 'application/json'),
        ]);
        if (current !== round) return;
        var closed = replies.some(function (r) { return r.status === 404; });
        var limited = replies.filter(function (r) { return r.status === 429; });
        if (closed) {
          // public kapalı (ya da kasa kilitli: ikisi ayırt edilemez, bilerek)
          failures = 0;
          model = { status: 'closed', now: null, nowCoverId: '', items: [], retryInS: 0 };
          dropCovers([]);
          wait = o.closedPollMs;
        } else if (limited.length > 0) {
          failures += 1;
          var asked = Math.max.apply(null, limited.map(retryAfterMs));
          wait = Math.min(o.maxBackoffMs, Math.max(asked, o.pollMs * Math.pow(2, failures - 1)));
          model = Object.assign({}, model, { status: 'limited', retryInS: Math.round(wait / 1000) });
        } else if (replies.some(function (r) { return !r.ok; })) {
          failures += 1;
          wait = Math.min(o.maxBackoffMs, o.pollMs * Math.pow(2, failures - 1));
          model = Object.assign({}, model, { status: 'error', retryInS: Math.round(wait / 1000) });
        } else {
          var now = normalizeNow(await replies[0].json());
          var body = await replies[1].json();
          if (current !== round) return;
          var list = body && Array.isArray(body.items) ? body.items : [];
          var items = list.map(normalizeItem).filter(Boolean).slice(0, o.limit);
          var match = now ? items.find(function (item) { return item.id !== '' && sameTrack(now, item); }) : null;
          failures = 0;
          model = { status: 'ok', now: now, nowCoverId: match ? match.id : '', items: items, retryInS: 0 };
          dropCovers(items.map(function (item) { return item.id; }));
        }
        publish();
        if (model.status === 'ok') await loadCovers(mine.signal, current);
      } catch (error) {
        if (mine.signal.aborted || current !== round) return; // yeni tur başladı ya da durduruldu
        failures += 1;
        wait = Math.min(o.maxBackoffMs, o.pollMs * Math.pow(2, failures - 1));
        model = Object.assign({}, model, { status: 'error', retryInS: Math.round(wait / 1000) });
        publish();
      }
      if (current === round) schedule(wait);
    }

    function dropCovers(keep) {
      covers.forEach(function (value, id) {
        if (keep.indexOf(id) !== -1) return;
        if (value) objectUrl.revoke(value);
        covers.delete(id);
      });
    }

    // Kapak: `/public/media/events/{id}/image`. Sunucu bu yanıtta `Cross-Origin-Resource-Policy:
    // same-origin` gönderir; başka origin'deki bir `<img src>` bu yüzden engellenir. CORS-modlu
    // fetch + blob URL bu kısıtı aşmadan (allowlist'e dayanarak) çalışır.
    async function loadCovers(signal, current) {
      var wanted = [];
      if (model.nowCoverId) wanted.push(model.nowCoverId);
      model.items.forEach(function (item) {
        if (item.id !== '' && wanted.indexOf(item.id) === -1) wanted.push(item.id);
      });
      var budget = o.maxCoversPerRound;
      for (var index = 0; index < wanted.length && budget > 0; index += 1) {
        var id = wanted[index];
        if (covers.has(id)) continue;
        budget -= 1;
        var reply;
        try {
          reply = await get('/public/media/events/' + encodeURIComponent(id) + '/image', signal, 'image/jpeg');
        } catch (error) {
          return; // ağ hatası / iptal: sonraki tur dener
        }
        if (current !== round) return;
        if (reply.status === 429) return; // bütçe doldu: bu turu bırak, kapak istemeyi sonraya bırak
        if (reply.status === 404 || reply.status === 410) {
          covers.set(id, null); // bu olayın kapağı yok; oturum boyunca tekrar sorma
          continue;
        }
        if (!reply.ok) continue; // geçici hata: sonraki tur yeniden dene
        var blob;
        try {
          blob = await reply.blob();
        } catch (error) {
          return;
        }
        if (current !== round) return;
        if (blob.type !== 'image/jpeg' || blob.size === 0 || blob.size > o.maxImageBytes) continue;
        var href = objectUrl.create(blob);
        covers.set(id, href);
        view.setCover(id, href);
      }
    }

    function onVisibility() {
      if (!running) return;
      if (isHidden()) {
        // sekme gizli: bekleyen yoklamayı ve uçuştaki istekleri bırak
        if (timer !== null) clearTimer(timer);
        timer = null;
        round += 1;
        if (controller) controller.abort();
      } else {
        refresh();
      }
    }

    return {
      start: function () {
        if (running) return;
        running = true;
        if (!isHidden()) refresh();
      },
      stop: function () {
        running = false;
        round += 1;
        if (timer !== null) clearTimer(timer);
        timer = null;
        if (controller) controller.abort();
        dropCovers([]);
      },
      onVisibilityChange: onVisibility,
      refresh: refresh,
      state: function () { return model; },
    };
  }

  // ---- DOM: yalnız createElement + textContent -----------------------------------------------

  function relative(iso, nowMs) {
    var at = Date.parse(iso);
    if (!Number.isFinite(at)) return '';
    var seconds = Math.max(0, Math.round((nowMs - at) / 1000));
    if (seconds < 90) return TEXT.justNow;
    var minutes = Math.round(seconds / 60);
    if (minutes < 60) return minutes + ' dk önce';
    var hours = Math.round(minutes / 60);
    if (hours < 36) return hours + ' sa önce';
    return Math.round(hours / 24) + ' gün önce';
  }

  function domView(doc, host) {
    var covers = new Map(); // olay kimliği -> kapak kutuları
    host.textContent = '';

    function el(tag, className, content) {
      var node = doc.createElement(tag);
      if (className) node.className = className;
      if (content) node.textContent = content;
      return node;
    }

    var status = el('p', 'durum');
    status.setAttribute('role', 'status');
    var nowBox = el('div', 'simdi');
    var nowCover = el('div', 'kapak');
    var nowText = el('div', 'metin');
    var nowLabel = el('p', 'etiket', TEXT.nowLabel);
    var nowTitle = el('p', 'baslik');
    var nowSub = el('p', 'alt');
    nowText.append(nowLabel, nowTitle, nowSub);
    nowBox.append(nowCover, nowText);
    var heading = el('h2', 'bolum', TEXT.recentLabel);
    var list = el('ol', 'liste');
    host.append(status, nowBox, heading, list);

    function remember(id, box) {
      if (!id) return;
      if (!covers.has(id)) covers.set(id, []);
      covers.get(id).push(box);
    }

    function put(box, href, label) {
      var image = box.querySelector('img') || doc.createElement('img');
      image.alt = label;
      image.decoding = 'async';
      image.src = href; // yalnız çekirdeğin ürettiği blob: URL'si
      if (!image.parentNode) box.append(image);
    }

    return {
      render: function (model) {
        covers = new Map();
        var messages = { closed: TEXT.closed, limited: TEXT.limited, error: TEXT.error };
        status.textContent = messages[model.status] || '';
        status.hidden = !messages[model.status];
        var nowMs = Date.now();

        nowBox.hidden = !model.now;
        nowCover.textContent = '';
        if (model.now) {
          nowTitle.textContent = model.now.title;
          nowSub.textContent = [model.now.artist, model.now.album].filter(Boolean).join(' · ');
          remember(model.nowCoverId, nowCover);
          var href = model.nowCoverId ? model.cover(model.nowCoverId) : null;
          if (href) put(nowCover, href, model.now.title);
        }

        list.textContent = '';
        heading.hidden = model.items.length === 0;
        if (model.status === 'ok' && model.items.length === 0 && !model.now) {
          status.textContent = TEXT.empty;
          status.hidden = false;
        }
        model.items.forEach(function (item) {
          var row = el('li', 'satir');
          var box = el('div', 'kapak');
          var body = el('div', 'metin');
          body.append(
            el('p', 'baslik', item.title),
            el('p', 'alt', [item.artist, item.album].filter(Boolean).join(' · ')),
            el('p', 'zaman', relative(item.at, nowMs))
          );
          row.append(box, body);
          list.append(row);
          remember(item.id, box);
          var cover = item.id ? model.cover(item.id) : null;
          if (cover) put(box, cover, item.title);
        });
      },
      setCover: function (id, href) {
        (covers.get(id) || []).forEach(function (box) { put(box, href, ''); });
      },
    };
  }

  function boot(doc, win) {
    var host = doc.getElementById('kapi-kart');
    if (!host) return null;
    var kart = createKart({
      base: host.getAttribute('data-base') || '',
      pageOrigin: win.location.origin,
      fetch: win.fetch.bind(win),
      setTimeout: win.setTimeout.bind(win),
      clearTimeout: win.clearTimeout.bind(win),
      isHidden: function () { return doc.hidden; },
      objectUrl: {
        create: function (blob) { return win.URL.createObjectURL(blob); },
        revoke: function (href) { win.URL.revokeObjectURL(href); },
      },
      view: domView(doc, host),
    });
    doc.addEventListener('visibilitychange', kart.onVisibilityChange);
    kart.start();
    return kart;
  }

  var api = { createKart: createKart, normalizeBase: normalizeBase, domView: domView, boot: boot, DEFAULTS: DEFAULTS };
  if (typeof module !== 'undefined' && module.exports) {
    module.exports = api;
  } else {
    root.KapiKart = api;
    if (root.document) boot(root.document, root);
  }
})(typeof window !== 'undefined' ? window : globalThis);
