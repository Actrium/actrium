import React from 'react';
import { scrollReserve } from './list-window';

export type Motion = {
  reserve: number;
  departing?: boolean;
  latency: number;
  lastTime?: number;
  lastY?: number;
  idle?: ReturnType<typeof setTimeout>;
  requestedAt?: number;
  requested?: string[];
};

export function useMotion() {
  const motion = React.useRef<Motion>({ reserve: 0, latency: 160 }).current;
  React.useEffect(() => () => clearTimeout(motion.idle), [motion]);
  return motion;
}

export function recordLayout(motion: Motion, id: string) {
  if (motion.requestedAt === undefined || !motion.requested?.includes(id)) return;
  const elapsed = Math.min(400, Math.max(32, Date.now() - motion.requestedAt));
  motion.latency = 0.75 * motion.latency + 0.25 * elapsed;
  motion.requestedAt = undefined;
  motion.requested = undefined;
}

export function trackMotion(
  motion: Motion,
  size: { viewport: number; offset: number; content: number },
  y: number,
  refresh: (y: number, content?: number) => void
) {
  const now = Date.now();
  const delta = y - (motion.lastY ?? size.offset);
  const elapsed = now - (motion.lastTime ?? now);
  motion.lastTime = now;
  motion.lastY = y;
  if (!delta) return;
  // A reader can pause and reverse before the directional reserve expires.
  if (motion.idle === undefined || elapsed >= 80) motion.departing = true;
  const reserve = scrollReserve(delta, elapsed, size.viewport, motion.latency);
  if (
    Math.sign(delta) !== Math.sign(motion.reserve) ||
    Math.abs(reserve) > Math.abs(motion.reserve)
  ) {
    motion.reserve = reserve;
  }
  clearTimeout(motion.idle);
  motion.idle = setTimeout(() => {
    motion.idle = undefined;
    motion.lastTime = undefined;
    motion.lastY = undefined;
    if (!motion.reserve) return;
    motion.reserve = 0;
    refresh(size.offset, size.content);
  }, 240);
}
