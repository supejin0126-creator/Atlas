import React, { useEffect, useState } from "react";
import { atlasClient, isTauriRuntime, type AtlasClient } from "./api/atlasClient";
import type { AppInfoDto } from "./api/types";
import { CollectionsScreen } from "./screens/CollectionsScreen";
import { DualPanelScreen } from "./screens/DualPanelScreen";
import { FilesScreen } from "./screens/FilesScreen";
import { HomeScreen } from "./screens/HomeScreen";
import { IndexingScreen } from "./screens/IndexingScreen";
import { KnowledgeGraphScreen } from "./screens/KnowledgeGraphScreen";
import { SearchScreen } from "./screens/SearchScreen";
import { SettingsScreen } from "./screens/SettingsScreen";
import { SoundboardScreen } from "./screens/SoundboardScreen";
import { VocabularyScreen } from "./screens/VocabularyScreen";
import {
  isDualPanelAllowed,
  resolveEffectiveLayout,
  sanitizeActiveScreen,
  visibleNavItems,
  type PlatformKind,
  type ScreenId,
  type ThemeMode,
  type UiLayoutMode,
} from "./utils/platform";

export interface AppProps {
  client?: AtlasClient;
}

export const App: React.FC<AppProps> = ({ client = atlasClient }) => {
  const [appInfo, setAppInfo] = useState<AppInfoDto | null>(null);
  const [platform, setPlatform] = useState<PlatformKind>("windows");
  const [theme, setTheme] = useState<ThemeMode>("light");
  const [layoutMode, setLayoutMode] = useState<UiLayoutMode>("desktop_dual_panel");
  const [viewportWidth, setViewportWidth] = useState<number>(() =>
    typeof window !== "undefined" ? window.innerWidth : 1280,
  );
  const [activeScreen, setActiveScreen] = useState<ScreenId>("home");

  useEffect(() => {
    let active = true;
    client
      .getAppInfo()
      .then((info) => {
        if (!active) return;
        setAppInfo(info);
        setPlatform(info.platform);
        setTheme(info.theme);
        setLayoutMode(info.layout_mode);
      })
      .catch(() => {
        // Fallback defaults remain active
      });
    return () => {
      active = false;
    };
  }, [client]);

  useEffect(() => {
    document.documentElement.setAttribute("data-theme", theme);
  }, [theme]);

  useEffect(() => {
    const onResize = () => setViewportWidth(window.innerWidth);
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);

  const safeScreen = sanitizeActiveScreen(activeScreen, platform, viewportWidth);
  const navItems = visibleNavItems(platform, viewportWidth);
  const effectiveLayout = resolveEffectiveLayout(platform, layoutMode, viewportWidth);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (!e.altKey || e.ctrlKey || e.metaKey) return;
      const key = e.key;
      const shortcut = `Alt+${key}`;
      const match = navItems.find((item) => item.shortcut === shortcut);
      if (match) {
        e.preventDefault();
        setActiveScreen(match.id);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [navItems]);

  const navigate = (screen: ScreenId) => {
    setActiveScreen(sanitizeActiveScreen(screen, platform, viewportWidth));
  };

  const renderScreen = () => {
    switch (safeScreen) {
      case "home":
        return <HomeScreen client={client} onNavigate={navigate} />;
      case "files":
        return <FilesScreen client={client} initialPath={appInfo?.root_dir ?? ""} />;
      case "dual_panel":
        return isDualPanelAllowed(platform, viewportWidth) ? (
          <DualPanelScreen client={client} />
        ) : (
          <FilesScreen client={client} initialPath={appInfo?.root_dir ?? ""} />
        );
      case "graph":
        return <KnowledgeGraphScreen client={client} />;
      case "search":
        return <SearchScreen client={client} />;
      case "collections":
        return <CollectionsScreen client={client} />;
      case "soundboard":
        return (
          <SoundboardScreen
            client={client}
            dataDir={appInfo?.data_dir ?? ""}
            platform={platform}
          />
        );
      case "vocabulary":
        return (
          <VocabularyScreen
            client={client}
            dataDir={appInfo?.data_dir ?? ""}
            platform={platform}
          />
        );
      case "indexing":
        return <IndexingScreen client={client} />;
      case "settings":
        return (
          <SettingsScreen
            client={client}
            dataDir={appInfo?.data_dir ?? ""}
            platform={platform}
            onThemeChange={setTheme}
            onLayoutChange={setLayoutMode}
          />
        );
    }
  };

  return (
    <div className="atlas-shell">
      <aside className="atlas-sidebar" aria-label="Primary navigation">
        <div className="atlas-brand">
          <span className="atlas-brand-title">Atlas</span>
          <span className="atlas-badge">v{appInfo?.version ?? "0.1.0"}</span>
        </div>

        <nav className="atlas-nav-list">
          {navItems.map((item) => (
            <button
              key={item.id}
              type="button"
              className="atlas-nav-item"
              aria-current={safeScreen === item.id ? "page" : undefined}
              onClick={() => navigate(item.id)}
            >
              <span>{item.label}</span>
              <span className="atlas-muted" style={{ fontSize: 11 }}>
                {item.shortcut}
              </span>
            </button>
          ))}
        </nav>
      </aside>

      <div className="atlas-main">
        <header className="atlas-topbar">
          <div className="atlas-row">
            <span className="atlas-badge atlas-badge-accent">{platform}</span>
            <span className="atlas-badge">{effectiveLayout}</span>
            <span className="atlas-badge">
              {isTauriRuntime() ? "Tauri Native IPC" : "Local Preview Adapter"}
            </span>
          </div>
          <div className="atlas-row">
            <button
              type="button"
              className="atlas-btn"
              aria-label="Toggle light or dark theme"
              onClick={async () => {
                const next: ThemeMode = theme === "light" ? "dark" : "light";
                setTheme(next);
                try {
                  await client.settingsUpdate({ theme: next });
                } catch {
                  // Keep local theme update
                }
              }}
            >
              {theme === "light" ? "Dark Mode" : "Light Mode"}
            </button>
          </div>
        </header>

        <main className="atlas-content">{renderScreen()}</main>
      </div>
    </div>
  );
};

export default App;
