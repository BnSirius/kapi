// EventSource retries are closed explicitly so there is only one reconnect timer.
export function connectStream({ onEvent, onConnection, onReconnect, onLocked }) {
  let source = null;
  let timer = null;
  let stopped = false;
  let failures = 0;
  let opened = false;
  const open = () => {
    if (stopped) return;
    onConnection('connecting');
    try { source = new EventSource('/v1/stream', { withCredentials: true }); }
    catch { retry(); return; }
    source.onopen = () => {
      if (stopped) return;
      failures = 0;
      onConnection('live');
      if (opened) onReconnect();
      opened = true;
    };
    for (const name of ['hello', 'now', 'usage', 'event', 'status', 'productivity']) {
      source.addEventListener(name, event => {
        if (stopped) return;
        try { onEvent(name, JSON.parse(event.data)); }
        catch { /* An incomplete event never becomes executable markup. */ }
      });
    }
    source.addEventListener('locked', () => { stop(); onLocked(); });
    source.onerror = retry;
  };
  const retry = () => {
    source?.close();
    if (stopped || timer !== null) return;
    onConnection('offline');
    const delay = Math.min(30000, 1000 * (2 ** Math.min(failures++, 5)));
    timer = setTimeout(() => {
      timer = null;
      // Also checks session expiry if EventSource could not complete a handshake.
      onReconnect();
      open();
    }, delay + Math.floor(Math.random() * 400));
  };
  function stop() {
    stopped = true;
    source?.close();
    clearTimeout(timer);
    timer = null;
  }
  open();
  return stop;
}
