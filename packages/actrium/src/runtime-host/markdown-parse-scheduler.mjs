function createSerialQueue() {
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

  return (message, run, signal) => new Promise((resolve, reject) => {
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
}

function createMessageScheduler(sharedQueue) {
  const message = Symbol();
  let previous = '';
  let stream;
  return async (run, signal, markdown) => {
    // A replacement breaks continuity even if it is coalesced before parsing.
    if (!stream || !markdown.startsWith(previous)) {
      stream = { enqueue: sharedQueue ?? createSerialQueue() };
    }
    previous = markdown;
    const current = stream;
    const document = await current.enqueue(message, run, signal);
    return current === stream ? document : undefined;
  };
}

// Windows shares one serial queue because each native parse starts a worker thread.
export function createMarkdownParseScheduler() {
  const queue = createSerialQueue();
  return () => createMessageScheduler(queue);
}

// Apple and Android can parse unrelated messages and replacements independently.
export function createIndependentMessageScheduler() {
  return createMessageScheduler();
}
