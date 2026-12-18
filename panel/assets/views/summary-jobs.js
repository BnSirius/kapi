// Keep cancellation ahead of replacement reads; both use one server worker.
export function summaryRequests(ctx) {
  let job = null, cancelling = null;
  const wait = signal => new Promise((resolve, reject) => {
    const abort = () => { clearTimeout(timer); reject(new DOMException('Cancelled', 'AbortError')); };
    const timer = setTimeout(() => { signal.removeEventListener('abort', abort); resolve(); }, 50);
    if (signal.aborted) abort(); else signal.addEventListener('abort', abort, { once: true });
  });
  const request = async (path, options = {}) => {
    for (let attempt = 0; ; attempt++) {
      try { return await ctx.api(path, options); }
      catch (error) {
        if (error.status !== 429 || attempt === 3) throw error;
        await wait(options.signal ?? ctx.signal ?? new AbortController().signal);
      }
    }
  };
  const cancel = () => {
    if (job) {
      const previous = job; job = null;
      const pending = (cancelling ?? Promise.resolve())
        .then(() => request(`/v1/summary/jobs/${previous}`, { method: 'DELETE' })).catch(() => {});
      cancelling = pending;
      pending.finally(() => { if (cancelling === pending) cancelling = null; });
    }
    return cancelling;
  };
  const load = async (path, signal, onPending) => {
    if (cancelling) await cancelling;
    if (signal.aborted) throw new DOMException('Cancelled', 'AbortError');
    let response = await request(path, { signal });
    const deadline = Date.now() + 120000;
    while (response?.status === 'pending') {
      if (signal.aborted) throw new DOMException('Cancelled', 'AbortError');
      if (!/^[a-f0-9-]{36}$/i.test(response.job_id) || Date.now() > deadline) throw new Error('summary');
      job = response.job_id; onPending();
      await wait(signal);
      response = await request(`/v1/summary/jobs/${job}`, { signal });
    }
    if (!signal.aborted) job = null;
    return response;
  };
  return { cancel, load };
}
