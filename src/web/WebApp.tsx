/**
 * Soundrobe browser application.
 *
 * This is the entry point for the self-hosted web runtime. It is deliberately
 * independent of the standalone desktop composition in `src/App.tsx`: the two
 * share the Rust backend, the `DesktopAPI` contract and the token/state
 * helpers, but not the window chrome, layout or navigation.
 */

import React from "react";
import { MonitoringView } from "./MonitoringView";
import { SettingsView, type SettingsGroup } from "./SettingsView";
import { StagingView } from "./StagingView";
import { WebShell, type WebView } from "./WebShell";
import { WorkspaceView } from "./WorkspaceView";
import "./tokens.css";
import "./web.css";

export interface WebAppProps {
  /** Injected for tests; defaults to the installed `window.api` facade. */
  api?: Window["api"];
}

export function WebApp({ api = window.api }: WebAppProps) {
  const [view, setView] = React.useState<WebView>("workspace");
  /** Set when Monitoring sends the reader to the album it flagged. */
  const [pendingAlbum, setPendingAlbum] = React.useState<string | null>(null);
  /** The Settings group a link from another view asked for. */
  const [settingsGroup, setSettingsGroup] = React.useState<SettingsGroup | undefined>();

  React.useLayoutEffect(() => {
    const main = document.querySelector<HTMLElement>(".sr-main");
    if (main) main.scrollTop = 0;
  }, [view]);

  return (
    <WebShell
      activeView={view}
      onViewChange={(next) => {
        // A link's group applies to that visit; the navigation opens Settings at its start.
        setSettingsGroup(undefined);
        setView(next);
      }}
    >
      <div
        className="sr-workspace-host"
        data-testid="workspace-host"
        hidden={view !== "workspace"}
        inert={view !== "workspace"}
      >
        <WorkspaceView
          api={api}
          active={view === "workspace"}
          openAlbumPath={pendingAlbum}
          onAlbumOpened={() => setPendingAlbum(null)}
        />
      </div>
      {view === "monitoring" && (
        <MonitoringView
          api={api}
          cancelTask={(taskId) => api.cancelTask(taskId)}
          onOpenAlbum={(path) => {
            setPendingAlbum(path);
            setView("workspace");
          }}
          onEditSchedule={() => {
            setSettingsGroup("automation");
            setView("settings");
          }}
        />
      )}
      {view === "staging" && <StagingView />}
      {view === "settings" && <SettingsView api={api} initialGroup={settingsGroup} />}
    </WebShell>
  );
}
