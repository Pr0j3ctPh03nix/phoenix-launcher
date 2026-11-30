import type { SettingsView } from "./types";
import { pollGame } from "./actions/app";
import { doCheck } from "./actions/check";
import { $, showView } from "./dom";
import { applyStatic, detectLang, setLang, t } from "./i18n/index";
import { setSetupMsg } from "./modals/autofind";
import { initPreviewBridge } from "./preview";
import { onBusyChange, state } from "./state";
import { getCurrentWindow, invokeCommand, listenEvent } from "./tauri";
import { renderHeadVer, renderPrimary, setIdleStatus } from "./views/main_status";
import { applyAnimations } from "./views/settings_form";
import { refreshSources, renderSources } from "./views/sources";
import { wire } from "./wire";

onBusyChange(renderPrimary);
wire();
initPreviewBridge();

async function boot(): Promise<boolean> {
  let settings: SettingsView | null = null;
  try {
    settings = await invokeCommand("get_settings");
  } catch {
  }
  setLang(settings?.language || detectLang());
  applyAnimations(settings?.animations !== false);
  state.hasToken = settings?.hasToken || false;
  try {
    const info = await invokeCommand("launcher_info");
    state.launcherVersion = info.version;
    renderHeadVer();
    state.justUpdated = info.justUpdated;
  } catch {
  }
  applyStatic();
  setIdleStatus();
  renderPrimary();

  await listenEvent("sources-changed", (ev) => {
    state.sourcesView = ev.payload;
    renderSources(state.sourcesView);
  }).catch(() => {});
  void refreshSources();

  let firstRun = false;
  try {
    const gs = await invokeCommand("game_dir_status");
    const badPath = !gs.missing && !gs.usable && (gs.configured || Boolean(gs.clientVersion));
    firstRun = (!gs.configured && !gs.clientVersion) || gs.missing || badPath;
    if (gs.missing) setSetupMsg(t("setup.missing", { dir: gs.dir }));
    else if (badPath) setSetupMsg(t("err.badPath"));
  } catch {
    firstRun = true;
  }
  return firstRun;
}

requestAnimationFrame(() =>
  requestAnimationFrame(() => {
    void (async () => {
      const firstRun = await boot();
      try {
        await getCurrentWindow().show();
      } catch {
      }
      setTimeout(() => {
        $("loader").classList.add("hidden");
        $("view-main").classList.add("revealed");
        if (firstRun) {
          showView("setup");
        } else {
          void doCheck();
        }
        void pollGame();
        setInterval(() => {
          void pollGame();
        }, 3000);
      }, 500);
    })();
  }),
);
