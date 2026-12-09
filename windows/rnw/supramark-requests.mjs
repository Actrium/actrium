const requestTimeoutMs = 20_000;
const streamingIntervalMs = 50;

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
        const reply = await transport(JSON.stringify({
          view: '', method: 'supramark.process', payload: { ...request, timeoutMs },
        }));
        resolve(JSON.parse(reply));
      } catch (error) {
        reject(error);
      } finally {
        clearTimeout(timer);
      }
    });
  });
}

export function createSupramarkRequests(transport) {
  const parse = createRequestLane(transport);
  const render = createRequestLane(transport);
  return {
    parse: (source, options) => parse({ operation: 'parse', source, options }),
    render: (engine, source, options) => render({ operation: 'render', engine, source, options }),
  };
}

export function createMarkdownUpdates(publish) {
  let latest;
  let timer;
  const cancel = () => {
    clearTimeout(timer);
    timer = undefined;
    latest = undefined;
  };

  return {
    update(markdown, sourceState) {
      if (sourceState === 'complete') {
        cancel();
        publish(markdown, sourceState);
        return;
      }
      latest = markdown;
      timer ??= setTimeout(() => {
        const source = latest;
        cancel();
        publish(source, 'streaming');
      }, streamingIntervalMs);
    },
    cancel,
  };
}
