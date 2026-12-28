export function animationFrames() {
  const { requestAnimationFrame, cancelAnimationFrame } = globalThis;
  const callbacks = new Map<number, FrameRequestCallback>();
  let nextId = 0;
  globalThis.requestAnimationFrame = (callback) => {
    callbacks.set(++nextId, callback);
    return nextId;
  };
  globalThis.cancelAnimationFrame = (id) => { callbacks.delete(id); };
  return {
    flush() {
      const pending = [...callbacks.values()];
      callbacks.clear();
      for (const callback of pending) callback(0);
    },
    restore() {
      Object.assign(globalThis, { requestAnimationFrame, cancelAnimationFrame });
    },
  };
}
