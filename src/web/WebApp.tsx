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
import { SettingsView } from "./SettingsView";
import { StagingView } from "./StagingView";
import { TagSourcesView } from "./TagSourcesView";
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

  React.useLayoutEffect(() => {
    const main = document.querySelector<HTMLElement>(".sr-main");
    if (main) main.scrollTop = 0;
  }, [view]);

  return (
    <WebShell activeView={view} onViewChange={setView}>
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
      {view === "sources" && <TagSourcesView api={api} />}
      {view === "monitoring" && (
        <MonitoringView
          api={api}
          loadTasks={() => import("../shared/web-adapter").then((m) => m.listWebTasks())}
          cancelTask={(taskId) => api.cancelTask(taskId)}
          onOpenAlbum={(path) => {
            setPendingAlbum(path);
            setView("workspace");
          }}
          onOpenSettings={() => setView("settings")}
        />
      )}
      {view === "staging" && <StagingView />}
      {view === "settings" && <SettingsView />}
    </WebShell>
  );
}
