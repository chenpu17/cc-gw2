/**
 * Keyboard hints must match the physical modifier the user actually has:
 * macOS renders ⌘K, everything else Ctrl K. `navigator.platform` is
 * deprecated but still the most reliable signal in Chromium/Firefox/WebKit;
 * `userAgentData.platform` is preferred where available.
 */
export function isMacPlatform(): boolean {
  if (typeof navigator === 'undefined') return false
  const uaData = (navigator as Navigator & { userAgentData?: { platform?: string } }).userAgentData
  const platform = uaData?.platform || navigator.platform || ''
  if (platform) return /mac|iphone|ipad|ipod/i.test(platform)
  return /mac os x/i.test(navigator.userAgent)
}

/** Label for the ⌘/Ctrl + K palette shortcut on the current platform. */
export function paletteShortcutLabel(): string {
  return isMacPlatform() ? '⌘K' : 'Ctrl K'
}
