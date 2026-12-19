import type { PlatformKind } from "./platform";

/**
 * Joins a filename onto `dataDir` using the active platform's path separator
 * without hardcoding OS-specific paths (spec.md 17.1 & Phase 8/9 confinement).
 */
export function joinDataPath(
  dataDir: string | null | undefined,
  filename: string,
  platform?: PlatformKind,
): string {
  const cleanFile = filename.replace(/^[/\\]+/, "");
  const rawDir = (dataDir ?? "").trim();
  if (!rawDir) {
    return cleanFile;
  }
  const useBackslash = platform === "windows" || rawDir.includes("\\");
  const sep = useBackslash ? "\\" : "/";
  const trimmedDir = rawDir.replace(/[/\\]+$/, "");
  return `${trimmedDir}${sep}${cleanFile}`;
}
