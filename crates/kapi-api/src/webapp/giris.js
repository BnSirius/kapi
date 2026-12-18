(() => {
  const form = document.getElementById("form");
  const input = document.getElementById("token");
  const message = document.getElementById("msg");
  const texts = {
    401: "Token geçersiz ya da iptal edilmiş.",
    429: "Çok fazla deneme; biraz bekle.",
    503: "kapi kilitli; önce panelden aç.",
  };
  async function login(token) {
    message.textContent = "";
    let reply;
    try {
      reply = await fetch("/v1/app/login", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ token }),
        credentials: "same-origin",
        cache: "no-store",
      });
    } catch (_) {
      message.textContent = "Sunucuya ulaşılamadı.";
      return;
    }
    if (reply.status === 204) {
      location.replace("/app/");
      return;
    }
    message.textContent = texts[reply.status] || "Giriş yapılamadı.";
  }
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    const token = input.value.trim();
    input.value = "";
    if (token) login(token);
  });
  // A link may carry `#token=...`: the fragment never reaches the server, a log or a
  // Referer; it is removed from the address bar before the exchange.
  const found = /^#token=([^&]+)$/.exec(location.hash);
  if (found) {
    history.replaceState(null, "", location.pathname + location.search);
    login(decodeURIComponent(found[1]));
  }
})();
