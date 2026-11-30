import { doApply, doCheck, doLauncherUpdate, doPlay, doReplan } from "./check";
import { $, currentView, segValue, setSeg, showView } from "../dom";
import { applyStatic, getLang, setLang, t } from "../i18n/index";
import { startGameResume } from "../modals/gd";
import { doYourFiles } from "../modals/verify";
import { gv, nextCheckEpoch, state } from "../state";
import { errText, invokeCommand } from "../tauri";
import { gvRebuild, renderGvChrome, renderGvTabs, renderGvWarn } from "../views/gv/view";
import {
  applyCheck,
  renderFiles,
  renderHeadVer,
  renderPrimary,
  setIdleStatus,
  setStatus,
} from "../views/main_status";
import { renderOptions } from "../views/options";
import {
  renderLaunchFlags,
  setSettingsMsg,
  updateTokenPlaceholder,
} from "../views/settings_form";
import { renderSources } from "../views/sources";
import { invalidateWhatsNew } from "../views/whatsnew";

export function onPrimary(): void {
  if (state.busy) return;
  switch (state.primaryMode) {
    case "apply":
      void doApply();
      return;
    case "manage":
      void doYourFiles("main");
      return;
    case "play":
      void doPlay();
      return;
    case "updateLauncher":
      void doLauncherUpdate();
      return;
    case "downloadGame":
      startGameResume();
      return;
    default:
      void doCheck();
  }
}

let polling = false;

export async function pollGame(): Promise<void> {
  if (document.hidden || state.busy || polling || currentView() === "setup") return;
  polling = true;
  let running: boolean;
  try {
    running = await invokeCommand("game_running");
  } catch {
    return;
  } finally {
    polling = false;
  }
  if (running === state.gameRunning) return;
  state.gameRunning = running;
  renderPrimary();
  if (running) {
    if (!state.busy) setStatus(t("status.ingame"), "ok", t("detail.ingame"));
  } else if (!state.busy) {
    if (state.lastCheck && !state.lastCheck.local) void doReplan();
    else void doCheck();
  }
}

export async function saveSettings(): Promise<void> {
  const inRepo = $<HTMLInputElement>("in-repo");
  const inGame = $<HTMLInputElement>("in-game");
  const inToken = $<HTMLInputElement>("in-token");
  const inLaunch = $<HTMLInputElement>("in-launch");
  try {
    await invokeCommand("save_settings", {
      sourceRepo: inRepo.value,
      gameDir: inGame.value,
      token: inToken.value,
      clearToken: state.tokenClear,
      language: getLang(),
      launchExtra: inLaunch.value,
      renderer: segValue($("seg-renderer")) || "dx11",
      launchFlags: Object.fromEntries(
        state.launchFlags.map((f): [string, boolean] => [f.id, f.enabled]),
      ),
    });
    const loadedGame = state.settingsLoaded?.game.trim() ?? "";
    const loadedRepo = state.settingsLoaded?.repo.trim() ?? "";
    const dirChanged = inGame.value.trim() !== loadedGame;
    const invalidates =
      dirChanged ||
      inRepo.value.trim() !== loadedRepo ||
      inToken.value !== "" ||
      state.tokenClear;
    if (dirChanged) state.missingGameFiles.clear();
    if (inToken.value) state.hasToken = true;
    if (state.tokenClear) state.hasToken = false;
    state.tokenClear = false;
    state.settingsSnap = null;
    showView("main");
    if (invalidates) {
      nextCheckEpoch();
      invalidateWhatsNew();
      state.lastCheck = null;
      state.primaryMode = "check";
      renderFiles({ files: [], changes: 0 });
      $("game-path").textContent = "";
      $("btn-customize").classList.add("hidden");
      $("btn-whatsnew").classList.add("hidden");
      void doCheck();
    } else {
      setStatus(t("status.saved"), "ok", "");
    }
  } catch (e) {
    setSettingsMsg(errText(e));
  }
}

export function rerenderDynamic(): void {
  applyStatic();
  renderHeadVer();
  if (gv.data) {
    renderGvChrome();
    renderGvWarn();
    renderGvTabs();
    gvRebuild();
  }
  if (!state.busy) {
    if (state.lastCheck) applyCheck(state.lastCheck);
    else {
      setIdleStatus();
      renderPrimary();
    }
  }
  if (state.sourcesView) renderSources(state.sourcesView);
  updateTokenPlaceholder();
  renderLaunchFlags();
  renderOptions();
  invalidateWhatsNew();
}

export async function switchLang(l: string): Promise<void> {
  if (state.busy) {
    setSeg($("seg-lang"), getLang());
    return;
  }
  setLang(l);
  const lang = getLang();
  setSeg($("seg-lang"), lang);
  rerenderDynamic();
  try {
    await invokeCommand("set_language", { language: lang });
  } catch {
  }
}
