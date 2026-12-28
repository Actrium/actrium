/**
 * Paces renderer presentations while a Guest keeps updating.
 *
 * The Android renderer process has no Activity driving vsync, so a Guest frame
 * reaches the screen only when the Host requests a presentation. A pure
 * trailing debounce waits for updates to stop: a Guest that animates (the
 * attachment upload spinner ticks every 67 ms) keeps postponing it forever and
 * every frame stays off screen until the animation ends. This pacer keeps the
 * trailing repaint for a settling Guest, but also presents at most once per
 * interval while updates continue, so continuous animations advance.
 */
export type PresentPacer = {
  /** Ask for a presentation; repeated calls coalesce into the next slot. */
  request(): void;
  /** Drops the pending presentation; later requests start a new pace. */
  dispose(): void;
};

export function createPresentPacer(
  present: () => void,
  intervalMs: number,
  now: () => number = Date.now,
): PresentPacer {
  let lastPresentedAt = Number.NEGATIVE_INFINITY;
  let timer: ReturnType<typeof setTimeout> | null = null;

  const fire = () => {
    timer = null;
    lastPresentedAt = now();
    present();
  };

  return {
    request() {
      const wait = intervalMs - (now() - lastPresentedAt);
      if (wait <= 0) {
        if (timer !== null) {
          clearTimeout(timer);
          timer = null;
        }
        fire();
        return;
      }
      // A newer update owns the trailing slot: present the latest commit.
      if (timer !== null) clearTimeout(timer);
      timer = setTimeout(fire, wait);
    },
    dispose() {
      if (timer !== null) clearTimeout(timer);
      timer = null;
    },
  };
}
