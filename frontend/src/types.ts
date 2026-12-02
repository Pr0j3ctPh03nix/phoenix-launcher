import type {
  AutoexecView,
  AutofindProgressView,
  CandidateView,
  CheckView,
  CmdError,
  FileStateView,
  FileView,
  GameDirStatus,
  GameInstallView,
  GamePlanView,
  GameTargetView,
  GameVerifyView,
  InstallView,
  LaunchFlagView,
  LauncherInfoView,
  LauncherProgress,
  LauncherUpdateView,
  MovePlanView,
  MoveSourceView,
  MoveTargetView,
  MoveView,
  NotesEntryView,
  OpProgressView,
  OptionView,
  SchemaMismatch,
  SelectionValue,
  SettingsView,
  SourceRowView,
  SourcesView,
  UninstallView,
  VariantView,
  WireLabel,
} from "./generated/bindings";

export type {
  AutoexecView,
  AutofindProgressView,
  CandidateView,
  CheckView,
  CmdError,
  FileStateView,
  FileView,
  GameDirStatus,
  GameInstallView,
  GamePlanView,
  GameTargetView,
  GameVerifyView,
  InstallView,
  LaunchFlagView,
  LauncherInfoView,
  LauncherProgress,
  LauncherUpdateView,
  MovePlanView,
  MoveSourceView,
  MoveTargetView,
  MoveView,
  NotesEntryView,
  OpProgressView,
  OptionView,
  SchemaMismatch,
  SelectionValue,
  SettingsView,
  SourceRowView,
  SourcesView,
  UninstallView,
  VariantView,
  WireLabel,
};

export type Lang = "en" | "ru";
export type PrimaryMode =
  | "check"
  | "apply"
  | "manage"
  | "play"
  | "updateLauncher"
  | "downloadGame";
export type ViewName =
  | "main"
  | "setup"
  | "settings"
  | "options"
  | "autoexec"
  | "whatsnew"
  | "gv"
  | "sources";
export type SettingsTab = "general" | "launch" | "files";
export type WnTab = "phoenix" | "launcher";
export type StatusKind = "idle" | "busy" | "ok" | "update" | "error";
export type AutofindTarget = "setup" | "settings";
export type GdMode = "install" | "repair" | "move";
export type GdDestMode = "download" | "move";
export type GdOrigin = "setup" | "settings" | null;
export type GvMode = "verify" | "update" | "yours";
export type GvPageKind = "missing" | "unreadable" | "modified" | "kept" | "extra";
export type UnlistenFn = () => void;

export interface FilesPayload {
  files: Array<FileView>;
  changes: number;
}

export interface FileRowElement extends HTMLLIElement {
  _pending?: number;
  _fill?: HTMLElement;
  _state?: HTMLElement;
}

export interface GvRowSlots {
  twist: HTMLSpanElement;
  box: HTMLSpanElement;
  use: SVGUseElement;
  lead: HTMLSpanElement;
  tail: Text;
  badge: HTMLSpanElement;
  count: HTMLSpanElement;
  meta: HTMLSpanElement;
  st: HTMLSpanElement;
  up: HTMLSpanElement;
  ev: HTMLSpanElement;
  lastHref: string;
}

export interface GvRowElement extends HTMLDivElement {
  _slots: GvRowSlots;
}

export interface SettingsSnapshot {
  repo: string;
  game: string;
  launch: string;
  renderer: string;
  flags: Array<[string, boolean]>;
  token: string;
  clear: boolean;
}

export interface SettingsLoaded {
  repo: string;
  game: string;
}

export interface AppState {
  busy: boolean;
  lastCheck: CheckView | null;
  primaryMode: PrimaryMode;
  launcherUpdate: LauncherUpdateView | null;
  launcherVersion: string;
  justUpdated: boolean;
  pendingNotice: string | null;
  checkEpoch: number;
  hasToken: boolean;
  renderer: string;
  launchFlags: Array<LaunchFlagView>;
  sourcesView: SourcesView | null;
  afTarget: AutofindTarget | null;
  afUnlisten: UnlistenFn | null;
  afBusy: boolean;
  aeDirty: boolean;
  aeReadOnly: boolean;
  aePinned: Array<string>;
  gameRunning: boolean;
  busyOwner: number | null;
  missingGameFiles: Set<string>;
  readonly gameDamaged: number;
  fileEls: Map<string, Array<FileRowElement>>;
  filesOpen: Set<string>;
  filesShown: FilesPayload | null;
  applyWrites: Set<string>;
  settingsSnap: SettingsSnapshot | null;
  settingsLoaded: SettingsLoaded | null;
  settingsTab: SettingsTab;
  wnTab: WnTab;
  tokenClear: boolean;
}

export interface GdSample {
  t: number;
  b: number;
}

export interface GdState {
  mode: GdMode | null;
  origin: GdOrigin;
  dir: string | null;
  bytes: number;
  restore: Array<string>;
  keep: Array<string>;
  thenPhoenix: Array<string> | null;
  perFile: Map<string, number> | null;
  sum: number;
  phase: "plan" | "fetch";
  unlisten: UnlistenFn | null;
  samples: Array<GdSample> | null;
  rateText: string;
  etaText: string;
  paceAt: number;
}

export interface GdDestState {
  origin: GdOrigin;
  base: string | null;
  name: string;
  nest: boolean;
  path: string | null;
  seq: number;
  mode: GdDestMode;
}

export interface GvFileEntry extends FileStateView {
  lc: string;
}

export interface GvAgg {
  vis: number;
  sel: number;
  extras: number;
}

export interface GvNode {
  name: string;
  path: string;
  dir: true;
  kids: Map<string, GvNode>;
  files: Array<GvFileEntry>;
  open: boolean;
  order: Array<GvNode>;
  visFiles: Array<GvFileEntry>;
  agg: GvAgg;
}

export interface GvFlatDir {
  node: GvNode;
  label: string;
  depth: number;
  file?: undefined;
}

export interface GvFlatFile {
  file: GvFileEntry;
  depth: number;
  node?: undefined;
  label?: undefined;
}

export type GvFlatItem = GvFlatDir | GvFlatFile;

export interface GvViewData extends Omit<GameVerifyView, "files"> {
  files: Array<GvFileEntry>;
}

export interface GvState {
  data: GvViewData | null;
  root: GvNode | null;
  sel: Set<string>;
  mode: GvMode;
  origin: ViewName;
  page: GvPageKind | null;
  seen: Set<GvPageKind>;
  filter: string;
  warn: string;
  flat: Array<GvFlatItem>;
  pool: Array<GvRowElement>;
  rowH: number;
  working: boolean;
  cursor: number;
}

export interface GvTally {
  restore: number;
  keep: Array<GvFileEntry>;
  del: Array<string>;
  bytes: number;
}

export interface WnSeed {
  version: string;
  notes: string;
}

export interface WnPaneState {
  body: string;
  msg: string;
  cmd: "release_notes" | "launcher_notes";
  seq: number;
  loaded: boolean;
  loadedHere: string | null;
  atTop: boolean;
  seed: () => WnSeed | null;
  here: () => string | null;
}

export interface ConfirmOptions {
  title: string;
  text: string;
  confirm: string;
  cancel?: string;
  danger?: boolean;
  defaultCancel?: boolean;
}

export type TargetView = GameTargetView | MoveTargetView;

export interface TauriEvent<T> {
  payload: T;
}

export interface TauriEventMap {
  "op-progress": OpProgressView;
  "launcher-progress": LauncherProgress;
  "autofind-progress": AutofindProgressView;
  "sources-changed": SourcesView;
}

export interface TauriCommandMap {
  get_settings: { args: undefined; result: SettingsView };
  save_settings: {
    args: {
      sourceRepo: string;
      gameDir: string;
      token: string;
      clearToken: boolean;
      language: string | null;
      launchExtra: string;
      renderer: string;
      launchFlags: Record<string, boolean>;
    };
    result: void;
  };
  set_game_dir: { args: { path: string }; result: void };
  set_language: { args: { language: string | null }; result: void };
  set_animations: { args: { on: boolean }; result: void };
  set_selection: { args: { id: string; value: SelectionValue }; result: void };
  game_dir_status: { args: undefined; result: GameDirStatus };
  download_sources: { args: undefined; result: SourcesView };
  check: { args: undefined; result: CheckView };
  local_check: { args: undefined; result: CheckView };
  replan: { args: undefined; result: CheckView };
  apply: {
    args: {
      tag: string | null;
      restore: Array<string> | null;
      overwrite?: Array<string> | null;
    };
    result: InstallView;
  };
  uninstall: { args: undefined; result: UninstallView };
  game_target: { args: { base: string; sub: string | null }; result: GameTargetView };
  game_plan: { args: { target: string }; result: GamePlanView };
  game_install: { args: { target: string }; result: GameInstallView };
  game_repair: { args: { restore: Array<string>; keep: Array<string> }; result: GameInstallView };
  game_verify: { args: undefined; result: GameVerifyView };
  your_files: { args: undefined; result: GameVerifyView };
  game_delete_extras: { args: { paths: Array<string> }; result: Array<string> };
  phoenix_keep: { args: { keep: Array<string> }; result: number };
  game_cancel: { args: undefined; result: void };
  move_source: { args: undefined; result: MoveSourceView };
  move_target: { args: { base: string; sub: string | null }; result: MoveTargetView };
  move_plan: { args: { target: string }; result: MovePlanView };
  game_move: { args: { target: string }; result: MoveView };
  release_notes: { args: undefined; result: Array<NotesEntryView> };
  launcher_notes: { args: undefined; result: Array<NotesEntryView> };
  launcher_check: { args: undefined; result: LauncherUpdateView | null };
  launcher_update: { args: { tag: string | null }; result: void };
  launcher_info: { args: undefined; result: LauncherInfoView };
  play: { args: undefined; result: void };
  game_running: { args: undefined; result: boolean };
  read_autoexec: { args: undefined; result: AutoexecView };
  save_autoexec: { args: { content: string }; result: void };
  autofind_start: { args: undefined; result: Array<CandidateView> };
  autofind_cancel: { args: undefined; result: void };
  open_url: { args: { url: string }; result: void };
  browse_folder: { args: { title?: string | null; start?: string | null }; result: string | null };
}
