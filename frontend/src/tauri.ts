import type {
  CmdError,
  SchemaMismatch,
  TauriCommandMap,
  TauriEvent,
  TauriEventMap,
  UnlistenFn,
} from "./types";
import { t } from "./i18n/index";

export interface TauriWindowHandle {
  show: () => Promise<void>;
  destroy: () => Promise<void> | void;
  onCloseRequested: (
    handler: (ev: { preventDefault: () => void }) => void | Promise<void>,
  ) => Promise<UnlistenFn> | void;
}

declare global {
  interface Window {
    __TAURI__: {
      core: {
        invoke: (cmd: string, args?: unknown) => Promise<unknown>;
      };
      event: {
        listen: <T>(event: string, cb: (ev: TauriEvent<T>) => void) => Promise<UnlistenFn>;
      };
      window: {
        getCurrentWindow: () => TauriWindowHandle;
      };
    };
  }
}

type NoArgCommands = {
  [K in keyof TauriCommandMap]: TauriCommandMap[K]["args"] extends undefined ? K : never;
}[keyof TauriCommandMap];

type ArgCommands = Exclude<keyof TauriCommandMap, NoArgCommands>;

export function invokeCommand<K extends NoArgCommands>(
  cmd: K,
): Promise<TauriCommandMap[K]["result"]>;
export function invokeCommand<K extends ArgCommands>(
  cmd: K,
  args: TauriCommandMap[K]["args"],
): Promise<TauriCommandMap[K]["result"]>;
export function invokeCommand<K extends keyof TauriCommandMap>(
  cmd: K,
  args?: TauriCommandMap[K]["args"],
): Promise<TauriCommandMap[K]["result"]> {
  return window.__TAURI__.core.invoke(cmd, args) as Promise<TauriCommandMap[K]["result"]>;
}

export function rawInvoke(cmd: string, args?: unknown): Promise<unknown> {
  return window.__TAURI__.core.invoke(cmd, args);
}

export function listenEvent<K extends keyof TauriEventMap>(
  event: K,
  cb: (ev: TauriEvent<TauriEventMap[K]>) => void,
): Promise<UnlistenFn> {
  return window.__TAURI__.event.listen<TauriEventMap[K]>(event, cb);
}

export function getCurrentWindow(): TauriWindowHandle {
  return window.__TAURI__.window.getCurrentWindow();
}

function isSchemaMismatch(v: unknown): v is SchemaMismatch {
  if (v == null || typeof v !== "object") return false;
  const obj = v as Record<string, unknown>;
  return typeof obj.found === "number" && typeof obj.supported === "number";
}

export function asCmdError(e: unknown): CmdError | null {
  if (e == null || typeof e !== "object") return null;
  const obj = e as Record<string, unknown>;
  if (typeof obj.kind !== "string") return null;
  const schema = isSchemaMismatch(obj.schema) ? obj.schema : undefined;
  return {
    kind: obj.kind,
    message: "message" in obj ? String(obj.message) : String(e),
    schema,
  };
}

export function errText(e: unknown): string {
  if (e != null && typeof e === "object") {
    const obj = e as Record<string, unknown>;
    if (obj.kind === "badPath") return t("err.badPath");
    if (obj.kind === "restrictedEnv") return t("err.restrictedEnv");
    if ("message" in obj) return String(obj.message);
  }
  return String(e);
}

export const SOFT_ERR: ReadonlySet<string> = new Set(["network", "auth", "notFound"]);
