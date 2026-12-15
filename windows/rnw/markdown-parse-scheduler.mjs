export function createMarkdownParseScheduler() {
  const pending = new Map();
  let running = false;

  async function runNext() {
    if (running || pending.size === 0) return;
    const [message, job] = pending.entries().next().value;
    pending.delete(message);
    job.stopListening();
    running = true;
    try {
      job.resolve(await job.run());
    } catch (error) {
      job.reject(error);
    } finally {
      running = false;
      void runNext();
    }
  }

  return function createMessageScheduler() {
    const message = Symbol();
    return (run, signal) => new Promise((resolve, reject) => {
      if (signal.aborted) {
        resolve(undefined);
        return;
      }

      const job = { run, resolve, reject, cancel, stopListening };
      function stopListening() { signal.removeEventListener('abort', cancel); }
      function cancel() {
        stopListening();
        if (pending.get(message) === job) pending.delete(message);
        resolve(undefined);
      }

      const previous = pending.get(message);
      pending.set(message, job);
      previous?.cancel();
      signal.addEventListener('abort', cancel, { once: true });
      void runNext();
    });
  };
}
