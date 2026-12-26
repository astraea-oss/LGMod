import { invoke } from "@tauri-apps/api/core";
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
};
