type RendererActivityBridge = {
  begin(tab: string, reloadKey: number): Promise<string>;
  end(tab: string, reloadKey: number, token: string): Promise<void>;
};

/** Acquire Host ownership before starting work that runs inside a macOS Helper. */
export function runWithRendererActivity(
  bridge: RendererActivityBridge | undefined, tab: string, reloadKey: number, current: () => boolean
) {
  return async <T>(operation: () => Promise<T>): Promise<T> => {
    if (!bridge) {
      if (!current()) throw Error('The Front document has ended.');
      return operation();
    }
    const token = await bridge.begin(tab, reloadKey);
    try {
      if (!current()) throw Error('The Front document has ended.');
      return await operation();
    } finally {
      await bridge.end(tab, reloadKey, token);
    }
  };
}
