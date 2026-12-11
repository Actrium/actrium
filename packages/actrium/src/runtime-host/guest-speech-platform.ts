export function availableGuestSpeechModule<T extends { start?: unknown }>(
  os: string, module: T | undefined
): T | undefined {
  if (os !== 'ios' && os !== 'macos') return undefined;
  return typeof module?.start === 'function' ? module : undefined;
}

export function isGuestSpeechTabActive(isOverviewMode: boolean | undefined): boolean {
  return isOverviewMode !== true;
}
