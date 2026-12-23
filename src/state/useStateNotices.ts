import { useCallback, useEffect, useState } from "react";
import type { StateNotice } from "../shared/desktop-api";

/** Slow on purpose: a notice changes only when a file does, or on a restart. */
const REFRESH_MS = 60_000;

const defaultLoad = () => window.api.getStateNotices();

/**
 * The state files the user must know about. Read again when the window gets
 * focus, so repairing a file in another program and coming back is enough to
 * see its notice go.
 */
export function useStateNotices(load: () => Promise<StateNotice[]> = defaultLoad): StateNotice[] {
  const [notices, setNotices] = useState<StateNotice[]>([]);
  const refresh = useCallback(async () => {
    try {
      setNotices(await load());
    } catch (reason) {
      // Keep what is shown: a failed read does not mean the file is fine.
      console.error("[soundrobe] state notices could not be read:", reason);
    }
  }, [load]);

  useEffect(() => {
    void refresh();
    const onFocus = () => void refresh();
    window.addEventListener("focus", onFocus);
    const timer = window.setInterval(onFocus, REFRESH_MS);
    return () => {
      window.removeEventListener("focus", onFocus);
      window.clearInterval(timer);
    };
  }, [refresh]);

  return notices;
}

function fileName(path: string): string {
  return path.split(/[\\/]/).pop() || path;
}

/** What happened, what Soundrobe does instead, where the file is, and what to do. */
export function describeStateNotice(notice: StateNotice): { title: string; body: string } {
  const { path } = notice;
  if (notice.problem === "set-aside") {
    const { movedTo } = notice;
    if (notice.file === "staging") {
      return {
        title: "The list of staged releases was reset.",
        body:
          `Soundrobe could not read ${path}, so it moved it to ${movedTo} and listed what it found in ` +
          "the staging folder again. The history and earlier choices are not in the new list; nothing " +
          "was imported, moved or deleted. Use Check again on each release to see what it needs.",
      };
    }
    return {
      title: "Background tagging was reset and turned off.",
      body:
        `Soundrobe could not read its settings in ${path}, so it moved them to ${movedTo} and started ` +
        "over with default settings and no run history. Choose new settings under Settings > Automation " +
        "and turn it back on. To use the old ones, stop the server, repair that file, rename it to " +
        `${fileName(path)} and start the server.`,
    };
  }
  const unusable = `Soundrobe could not use ${path} (${notice.reason}) and left the file as it is.`;
  switch (notice.file) {
    case "staging":
      return {
        title: "Staging is paused.",
        body:
          `${unusable} What waits in the staging folder is listed, but nothing is prepared, imported ` +
          "or moved. Fix the file or its permissions, then restart the server.",
      };
    case "background-tagging":
      return {
        title: "Background tagging is off.",
        body:
          `${unusable} Its settings cannot be changed until then. Fix the file or its permissions, ` +
          "then restart the server.",
      };
    case "artist-aliases":
      return {
        title: "Learned artist names are not being saved.",
        body:
          `${unusable} Tagging works, but the names it learns are not kept. Repair the file, or move ` +
          "it away to start a new list; this message then goes away.",
      };
    case "config":
      return {
        title: "Your settings could not be read.",
        body:
          `${unusable} Soundrobe may be running on defaults, with online lookups on, and cannot save ` +
          "changes to settings. Fix the file or its permissions, then restart Soundrobe.",
      };
  }
}
