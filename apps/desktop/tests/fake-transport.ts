import type {
  DesktopCommandMap,
  DesktopCommandName,
  DesktopTransport,
  DialogConfirmOptions,
  DialogOpenOptions,
  DialogSaveOptions,
} from "../src/transport.ts";

export type RecordedCall = { command: DesktopCommandName; args: unknown };

export type FakeTransportOptions = {
  handlers?: Partial<{
    [K in DesktopCommandName]: (
      args: DesktopCommandMap[K]["args"],
    ) => DesktopCommandMap[K]["result"] | Promise<DesktopCommandMap[K]["result"]>;
  }>;
  storage?: Record<string, string>;
  dialogs?: {
    open?: (options: DialogOpenOptions) => Promise<string | string[] | null>;
    save?: (options: DialogSaveOptions) => Promise<string | null>;
    confirm?: (message: string, options?: DialogConfirmOptions) => Promise<boolean>;
  };
};

export function createFakeTransport(options: FakeTransportOptions = {}) {
  const calls: RecordedCall[] = [];
  const sleeps: number[] = [];
  const store = new Map<string, string>(Object.entries(options.storage ?? {}));
  const copied: string[] = [];
  const handlers = { ...(options.handlers ?? {}) };

  const transport: DesktopTransport = {
    async invoke<K extends DesktopCommandName>(
      command: K,
      ...args: DesktopCommandMap[K]["args"] extends undefined ? [] : [args: DesktopCommandMap[K]["args"]]
    ): Promise<DesktopCommandMap[K]["result"]> {
      const payload = args[0];
      calls.push({ command, args: payload });
      const handler = handlers[command] as
        | ((value: DesktopCommandMap[K]["args"]) => DesktopCommandMap[K]["result"] | Promise<DesktopCommandMap[K]["result"]>)
        | undefined;
      if (!handler) throw new Error(`Unhandled command in fake transport: ${command}`);
      return await handler(payload as DesktopCommandMap[K]["args"]);
    },
    storage: {
      getItem: (key) => (store.has(key) ? store.get(key)! : null),
      setItem: (key, value) => {
        store.set(key, String(value));
      },
      removeItem: (key) => {
        store.delete(key);
      },
    },
    async sleep(ms) {
      sleeps.push(ms);
    },
    dialogs: {
      open: options.dialogs?.open ?? (async () => null),
      save: options.dialogs?.save ?? (async () => null),
      confirm: options.dialogs?.confirm ?? (async () => false),
    },
    clipboard: {
      async writeText(text) {
        copied.push(text);
      },
    },
    onFilesDropped: () => () => {},
  };

  return { transport, calls, sleeps, store, copied };
}
