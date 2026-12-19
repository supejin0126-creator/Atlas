/**
 * Platform & layout policy helpers (spec.md 7.2 & 13.4).
 *
 * Strictly enforces single-panel navigation on Android / mobile viewports and
 * hides/disables Desktop Dual Panel UI so Dual Panel is never forced onto mobile.
 */

export type PlatformKind = "windows" | "linux" | "android";
export type UiLayoutMode = "desktop_explorer" | "desktop_dual_panel" | "mobile_single_panel";
export type ThemeMode = "light" | "dark";

export type ScreenId =
  | "home"
  | "files"
  | "dual_panel"
  | "graph"
  | "search"
  | "collections"
  | "soundboard"
  | "vocabulary"
  | "settings"
  | "indexing";

export interface NavItem {
  id: ScreenId;
  label: string;
  shortcut: string;
  desktopOnly?: boolean;
}

export const ALL_NAV_ITEMS: readonly NavItem[] = [
  { id: "home", label: "Home", shortcut: "Alt+1" },
  { id: "files", label: "Files", shortcut: "Alt+2" },
  { id: "dual_panel", label: "Dual Panel", shortcut: "Alt+3", desktopOnly: true },
  { id: "graph", label: "Knowledge Graph", shortcut: "Alt+4" },
  { id: "search", label: "Search", shortcut: "Alt+5" },
  { id: "collections", label: "Collections", shortcut: "Alt+6" },
  { id: "soundboard", label: "Soundboard", shortcut: "Alt+7" },
  { id: "vocabulary", label: "Vocabulary", shortcut: "Alt+8" },
  { id: "indexing", label: "Indexing", shortcut: "Alt+9" },
  { id: "settings", label: "Settings", shortcut: "Alt+0" },
];

export const MOBILE_BREAKPOINT_PX = 820;

export function isMobilePlatform(platform: PlatformKind, viewportWidth: number): boolean {
  return platform === "android" || viewportWidth <= MOBILE_BREAKPOINT_PX;
}

export function resolveEffectiveLayout(
  platform: PlatformKind,
  requested: UiLayoutMode,
  viewportWidth: number,
): UiLayoutMode {
  if (isMobilePlatform(platform, viewportWidth)) {
    return "mobile_single_panel";
  }
  return requested;
}

export function isDualPanelAllowed(platform: PlatformKind, viewportWidth: number): boolean {
  return !isMobilePlatform(platform, viewportWidth);
}

export function visibleNavItems(platform: PlatformKind, viewportWidth: number): NavItem[] {
  const allowDual = isDualPanelAllowed(platform, viewportWidth);
  return ALL_NAV_ITEMS.filter((item) => !item.desktopOnly || allowDual);
}

export function sanitizeActiveScreen(
  screen: ScreenId,
  platform: PlatformKind,
  viewportWidth: number,
): ScreenId {
  if (screen === "dual_panel" && !isDualPanelAllowed(platform, viewportWidth)) {
    return "files";
  }
  return screen;
}
