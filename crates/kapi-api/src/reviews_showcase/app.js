(function () {
  "use strict";

  const TEXT = {
    tr: {
      pageTitle: "İncelemeler — kapi",
      eyebrow: "kapi · herkese açık vitrin",
      heading: "İncelemeler",
      all: "Tümü",
      show: "Diziler",
      movie: "Filmler",
      game: "Oyunlar",
      book: "Kitaplar",
      kindLabel: { show: "Dizi", movie: "Film", game: "Oyun", book: "Kitap" },
      sortLabel: "Sıralama",
      sortUpdated: "En yeni",
      sortRating: "En yüksek puan",
      loading: "Yükleniyor…",
      error: "İncelemeler yüklenemedi.",
      emptyTitle: "Henüz herkese açık inceleme yok.",
      emptySub: "Yayınlanan dizi, film, oyun ve kitap incelemeleri burada görünür.",
      spoilerTag: "Spoiler",
      revealSpoiler: "Spoiler içerir — görmek için tıkla",
      loadMore: "Daha fazla yükle",
      langSwitch: "EN",
    },
    en: {
      pageTitle: "Reviews — kapi",
      eyebrow: "kapi · public showcase",
      heading: "Reviews",
      all: "All",
      show: "Shows",
      movie: "Movies",
      game: "Games",
      book: "Books",
      kindLabel: { show: "Show", movie: "Movie", game: "Game", book: "Book" },
      sortLabel: "Sort",
      sortUpdated: "Newest",
      sortRating: "Highest rated",
      loading: "Loading…",
      error: "Could not load reviews.",
      emptyTitle: "No public reviews yet.",
      emptySub: "Published show, movie, game and book reviews will appear here.",
      spoilerTag: "Spoiler",
      revealSpoiler: "Contains spoiler — click to reveal",
      loadMore: "Load more",
      langSwitch: "TR",
    },
  };

  let lang = (navigator.language || "tr").toLowerCase().startsWith("en") ? "en" : "tr";
  let kind = "";
  let sort = "updated";
  let nextCursor = null;
  let items = [];
  let requestSeq = 0;

  const listEl = document.getElementById("list");
  const statusEl = document.getElementById("status");
  const emptyEl = document.getElementById("empty");
  const moreWrapEl = document.getElementById("more-wrap");
  const moreBtn = document.getElementById("more-btn");
  const sortSelect = document.getElementById("sort-select");
  const tabsEl = document.getElementById("kind-tabs");
  const langBtn = document.getElementById("lang-btn");
  const themeBtn = document.getElementById("theme-btn");

  function t(key) {
    return TEXT[lang][key];
  }

  function applyTranslations() {
    document.documentElement.lang = lang;
    document.title = t("pageTitle");
    langBtn.textContent = t("langSwitch");
    document.querySelectorAll("[data-i18n]").forEach(function (node) {
      const key = node.getAttribute("data-i18n");
      if (key && typeof TEXT[lang][key] === "string") {
        node.textContent = TEXT[lang][key];
      }
    });
    renderList();
  }

  function formatDate(iso) {
    try {
      const date = new Date(iso);
      if (Number.isNaN(date.getTime())) {
        return "";
      }
      return new Intl.DateTimeFormat(lang === "tr" ? "tr-TR" : "en-US", {
        year: "numeric",
        month: "short",
        day: "numeric",
      }).format(date);
    } catch (_) {
      return "";
    }
  }

  function buildCard(item) {
    const article = document.createElement("article");
    article.className = "card";

    const head = document.createElement("div");
    head.className = "card-head";

    const left = document.createElement("div");
    const meta = document.createElement("div");
    meta.className = "card-meta";

    const badge = document.createElement("span");
    badge.className = "badge";
    badge.textContent = t("kindLabel")[item.kind] || item.kind;
    meta.appendChild(badge);

    if (item.spoiler) {
      const sp = document.createElement("span");
      sp.className = "badge badge-spoiler";
      sp.textContent = t("spoilerTag");
      meta.appendChild(sp);
    }

    const formatted = formatDate(item.updated_at);
    if (formatted) {
      const time = document.createElement("time");
      time.dateTime = item.updated_at;
      time.textContent = formatted;
      meta.appendChild(time);
    }

    const heading = document.createElement("h2");
    heading.className = "card-title";
    heading.textContent = item.title;

    left.appendChild(meta);
    left.appendChild(heading);
    head.appendChild(left);

    if (typeof item.rating === "number") {
      const rating = document.createElement("div");
      rating.className = "rating";
      rating.setAttribute("aria-label", item.rating + " / 10");
      rating.appendChild(document.createTextNode(String(item.rating)));
      const max = document.createElement("span");
      max.className = "rating-max";
      max.textContent = "/10";
      rating.appendChild(max);
      head.appendChild(rating);
    }

    article.appendChild(head);

    if (item.body) {
      if (item.spoiler) {
        const box = document.createElement("div");
        box.className = "spoiler-box";

        const btn = document.createElement("button");
        btn.type = "button";
        btn.className = "spoiler-btn";
        btn.setAttribute("aria-expanded", "false");
        btn.textContent = t("revealSpoiler");

        const body = document.createElement("p");
        body.className = "card-body";
        body.hidden = true;
        body.textContent = item.body;

        btn.addEventListener("click", function () {
          btn.hidden = true;
          btn.setAttribute("aria-expanded", "true");
          body.hidden = false;
        });

        box.appendChild(btn);
        box.appendChild(body);
        article.appendChild(box);
      } else {
        const body = document.createElement("p");
        body.className = "card-body";
        body.textContent = item.body;
        article.appendChild(body);
      }
    }

    return article;
  }

  function renderList() {
    listEl.textContent = "";
    if (items.length === 0) {
      listEl.hidden = true;
      emptyEl.hidden = false;
      moreWrapEl.hidden = true;
      return;
    }
    emptyEl.hidden = true;
    listEl.hidden = false;
    const frag = document.createDocumentFragment();
    items.forEach(function (item) {
      frag.appendChild(buildCard(item));
    });
    listEl.appendChild(frag);
    moreWrapEl.hidden = !nextCursor;
  }

  async function fetchReviews(append) {
    const seq = ++requestSeq;
    if (!append) {
      statusEl.textContent = t("loading");
      statusEl.hidden = false;
      listEl.hidden = true;
      emptyEl.hidden = true;
      moreWrapEl.hidden = true;
    } else {
      moreBtn.disabled = true;
    }

    const params = new URLSearchParams();
    params.set("sort", sort);
    params.set("limit", "50");
    if (kind) {
      params.set("kind", kind);
    }
    if (append && nextCursor) {
      params.set("cursor", nextCursor);
    }

    try {
      const response = await fetch("/public/reviews?" + params.toString(), {
        headers: { Accept: "application/json" },
      });
      if (!response.ok) {
        throw new Error("HTTP " + response.status);
      }
      const data = await response.json();
      if (seq !== requestSeq) {
        return;
      }
      const incoming = Array.isArray(data.items) ? data.items : [];
      items = append ? items.concat(incoming) : incoming;
      nextCursor = typeof data.next_cursor === "string" ? data.next_cursor : null;
      statusEl.hidden = true;
      renderList();
    } catch (_) {
      if (seq !== requestSeq) {
        return;
      }
      if (!append) {
        statusEl.textContent = t("error");
        statusEl.hidden = false;
        listEl.hidden = true;
        emptyEl.hidden = true;
      }
    } finally {
      moreBtn.disabled = false;
    }
  }

  tabsEl.addEventListener("click", function (event) {
    const btn = event.target.closest("button[data-kind]");
    if (!btn) {
      return;
    }
    kind = btn.getAttribute("data-kind") || "";
    nextCursor = null;
    tabsEl.querySelectorAll("button[data-kind]").forEach(function (tab) {
      const active = tab === btn;
      tab.classList.toggle("is-active", active);
      tab.setAttribute("aria-selected", active ? "true" : "false");
    });
    fetchReviews(false);
  });

  sortSelect.addEventListener("change", function () {
    sort = sortSelect.value === "rating" ? "rating" : "updated";
    nextCursor = null;
    fetchReviews(false);
  });

  moreBtn.addEventListener("click", function () {
    if (nextCursor) {
      fetchReviews(true);
    }
  });

  langBtn.addEventListener("click", function () {
    lang = lang === "tr" ? "en" : "tr";
    applyTranslations();
  });

  themeBtn.addEventListener("click", function () {
    const root = document.documentElement;
    const current = root.getAttribute("data-theme");
    const prefersDark =
      window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches;
    const next = current
      ? current === "dark"
        ? "light"
        : "dark"
      : prefersDark
        ? "light"
        : "dark";
    root.setAttribute("data-theme", next);
  });

  applyTranslations();
  fetchReviews(false);
})();
