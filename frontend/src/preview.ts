import { switchLang } from "./actions/app";
import { doCheck } from "./actions/check";
import { $, GB, showView } from "./dom";
import { tDynamic } from "./i18n/index";
import { confirmDialog } from "./modals/confirm";
import { gdDestOpen, gdDestRender, gdNotice, gdStage, onGdProgress } from "./modals/gd";
import { doGameVerify } from "./modals/verify";
import { gd, gdDest, gv, state } from "./state";
import { rawInvoke } from "./tauri";
import { openAutoexec } from "./views/autoexec";
import { gvGoPage, gvRebuild, openFilesView, openUpdateMenu } from "./views/gv/view";
import { applyCheck, renderFiles, suppressIdleStatus } from "./views/main_status";
import { renderOptions } from "./views/options";
import { openSettings, setSettingsTab } from "./views/settings_form";
import { openWhatsNew, setWnTab } from "./views/whatsnew";

export interface PhoenixPreviewBridge {
  state: typeof state;
  gv: typeof gv;
  gd: typeof gd;
  gdDest: typeof gdDest;
  GB: typeof GB;
  t: typeof tDynamic;
  $: typeof $;
  invoke: typeof rawInvoke;
  suppressIdleStatus: typeof suppressIdleStatus;
  switchLang: typeof switchLang;
  doCheck: typeof doCheck;
  openSettings: typeof openSettings;
  setSettingsTab: typeof setSettingsTab;
  openAutoexec: typeof openAutoexec;
  showView: typeof showView;
  renderOptions: typeof renderOptions;
  openWhatsNew: typeof openWhatsNew;
  setWnTab: typeof setWnTab;
  openFilesView: typeof openFilesView;
  gvRebuild: typeof gvRebuild;
  gvGoPage: typeof gvGoPage;
  confirmDialog: typeof confirmDialog;
  doGameVerify: typeof doGameVerify;
  renderFiles: typeof renderFiles;
  applyCheck: typeof applyCheck;
  openUpdateMenu: typeof openUpdateMenu;
  gdStage: typeof gdStage;
  onGdProgress: typeof onGdProgress;
  gdDestOpen: typeof gdDestOpen;
  gdDestRender: typeof gdDestRender;
  gdNotice: typeof gdNotice;
}

declare global {
  interface Window {
    __PHOENIX_PREVIEW__?: PhoenixPreviewBridge;
  }
}

export function initPreviewBridge(): void {
  window.__PHOENIX_PREVIEW__ = {
    state,
    gv,
    gd,
    gdDest,
    GB,
    t: tDynamic,
    $,
    invoke: rawInvoke,
    suppressIdleStatus,
    switchLang,
    doCheck,
    openSettings,
    setSettingsTab,
    openAutoexec,
    showView,
    renderOptions,
    openWhatsNew,
    setWnTab,
    openFilesView,
    gvRebuild,
    gvGoPage,
    confirmDialog,
    doGameVerify,
    renderFiles,
    applyCheck,
    openUpdateMenu,
    gdStage,
    onGdProgress,
    gdDestOpen,
    gdDestRender,
    gdNotice,
  };
}
