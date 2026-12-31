import { invoke } from "@tauri-apps/api/core";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { confirm, open, save } from "@tauri-apps/plugin-dialog";
import type { DesktopCommandMap, DesktopCommandName, DesktopTransport } from "./transport.ts";

export const tauriTransport: DesktopTransport = {
  invoke<K extends DesktopCommandName>(
    command: K,
    ...args: DesktopCommandMap[K]["args"] extends undefined ? [] : [args: DesktopCommandMap[K]["args"]]
  ): Promise<DesktopCommandMap[K]["result"]> {
    return invoke<DesktopCommandMap[K]["result"]>(command, args[0] as Record<string, unknown> | undefined);
  },
  storage: {
    getItem: (key) => window.localStorage.getItem(key),
    setItem: (key, value) => window.localStorage.setItem(key, value),
    removeItem: (key) => window.localStorage.removeItem(key),
  },
  sleep: (ms) => new Promise((resolve) => window.setTimeout(resolve, ms)),
  dialogs: {
    open: (options) => open(options),
    save: (options) => save(options),
    confirm: (message, options) => confirm(message, options),
  },
  clipboard: { writeText: (text) => navigator.clipboard.writeText(text) },
  onFilesDropped: (handler) => {
    if (!("__TAURI_INTERNALS__" in window)) return () => {};
    let stopped = false;
    let unlisten: (() => void) | undefined;
    getCurrentWebview()
      .onDragDropEvent((event) => {
        // Linux/WebKit can report hover events without files; only a drop counts.
        if (!stopped && event.payload.type === "drop" && event.payload.paths.length) handler(event.payload.paths);
      })
      .then((dispose) => { if (stopped) dispose(); else unlisten = dispose; })
      .catch(() => { /* The file picker remains available. */ });
    return () => { stopped = true; unlisten?.(); };
  },
};
