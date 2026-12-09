const requestTimeoutMs = 20_000;

async function sendRequest(transport, request, timeoutMs) {
  const reply = await transport(JSON.stringify({
    view: '', method: 'supramark.process', payload: { ...request, timeoutMs },
  }));
  return JSON.parse(reply);
}

function createRequestLane(transport) {
  let tail = Promise.resolve();
  return (request) => new Promise((resolve, reject) => {
    const deadline = Date.now() + requestTimeoutMs;
    const expire = () => reject(new Error('The Windows SupraMark runtime timed out.'));
    const timer = setTimeout(expire, requestTimeoutMs);

    // Keep only one request per lane in the native transport. Keep the lane
    // occupied until the native reply arrives even if the caller times out.
    tail = tail.then(async () => {
      try {
        const timeoutMs = deadline - Date.now();
        if (timeoutMs <= 0) {
          expire();
          return;
        }
        resolve(await sendRequest(transport, request, timeoutMs));
      } catch (error) {
        reject(error);
      } finally {
        clearTimeout(timer);
      }
    });
  });
}

export function createSupramarkRequests(transport) {
  const render = createRequestLane(transport);
  return {
    // The document scheduler owns the parse queue. Only dispatched work gets a deadline.
    parse: (source, options) => sendRequest(transport, { operation: 'parse', source, options }, requestTimeoutMs),
    render: (engine, source, options) => render({ operation: 'render', engine, source, options }),
  };
}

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
