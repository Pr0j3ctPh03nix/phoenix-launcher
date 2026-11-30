import type { AppState, GdDestState, GdState, GvState } from "./types";

export const state: AppState = {
  busy: false,
  lastCheck: null,
  primaryMode: "check",
  launcherUpdate: null,
  launcherVersion: "",
  justUpdated: false,
  hasToken: false,
  renderer: "dx11",
  launchFlags: [],
  sourcesView: null,
  afTarget: null,
  afUnlisten: null,
  afBusy: false,
  aeDirty: false,
  aeReadOnly: false,
  aePinned: [],
  gameRunning: false,
  busyOwner: null,
  gameDamaged: 0,
  fileEls: new Map(),
  filesOpen: new Set(),
  filesShown: null,
  applyWrites: new Set(),
  settingsSnap: null,
  settingsLoaded: null,
  settingsTab: "general",
  wnTab: "phoenix",
  tokenClear: false,
};

export const gd: GdState = {
  mode: null,
  origin: null,
  dir: null,
  bytes: 0,
  restore: [],
  keep: [],
  thenPhoenix: null,
  perFile: null,
  sum: 0,
  phase: "plan",
  unlisten: null,
  samples: null,
  rateText: "",
  etaText: "",
  paceAt: 0,
};

export const gdDest: GdDestState = {
  origin: null,
  base: null,
  name: "",
  nest: true,
  path: null,
  seq: 0,
  mode: "download",
};

export const gv: GvState = {
  data: null,
  root: null,
  sel: new Set(),
  mode: "verify",
  origin: "main",
  page: null,
  seen: new Set(),
  filter: "",
  warn: "",
  flat: [],
  pool: [],
  rowH: 34,
  working: false,
  cursor: 0,
};

let busySeq = 0;
let busyChangeHandler: (() => void) | null = null;

export function onBusyChange(fn: () => void): void {
  busyChangeHandler = fn;
}

export function acquireBusy(): number | null {
  if (state.busy) return null;
  state.busy = true;
  state.busyOwner = ++busySeq;
  busyChangeHandler?.();
  return state.busyOwner;
}

export function releaseBusy(token: number | null): void {
  if (token == null || state.busyOwner !== token) return;
  state.busy = false;
  state.busyOwner = null;
  busyChangeHandler?.();
}
