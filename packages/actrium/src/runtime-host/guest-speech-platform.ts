export function availableGuestSpeechModule<T extends { start?: unknown }>(
  os: string, module: T | undefined
): T | undefined {
  if (os !== 'ios' && os !== 'macos') return undefined;
  return typeof module?.start === 'function' ? module : undefined;
}

/**
 * Native shells report `isOverviewMode` for the tab's surface: true whenever
 * the tab is not in the foreground (overview, tab switcher, or another tab
 * selected). iOS keeps the Guest root cached, so it pushes this flag through
 * `onPropsUpdate` when the tab leaves and re-enters the foreground. A missing
 * flag means a shell that only mounts one root and never backgrounds it.
 */
export function isGuestSpeechTabActive(isOverviewMode: boolean | undefined): boolean {
  return isOverviewMode !== true;
}
