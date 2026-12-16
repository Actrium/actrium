// The macOS host updates its workspace layer when the system appearance changes.
export function guestLoadingColors(platform: string) {
  return platform === 'macos'
    ? { waiting: 'transparent', guest: 'transparent' }
    : { waiting: '#1f1f1f', guest: '#101827' };
}
