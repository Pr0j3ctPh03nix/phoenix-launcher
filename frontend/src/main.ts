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
import { renderSources } from "./views/sources";
import { wire } from "./wire";

declare const __PHOENIX_PREVIEW_ENABLED__: boolean;

onBusyChange(renderPrimary);
wire();
if (__PHOENIX_PREVIEW_ENABLED__) {
  initPreviewBridge();
}

async function boot(): Promise<boolean> {
  const [settingsRes, infoRes, gsRes, sourcesRes] = await Promise.allSettled([
    invokeCommand("get_settings"),
    invokeCommand("launcher_info"),
    invokeCommand("game_dir_status"),
    invokeCommand("download_sources"),
    listenEvent("sources-changed", (ev) => {
      state.sourcesView = ev.payload;
      renderSources(state.sourcesView);
    }),
  ]);

  const settings: SettingsView | null =
    settingsRes.status === "fulfilled" ? settingsRes.value : null;
  setLang(settings?.language || detectLang());
  applyAnimations(settings?.animations !== false);
  state.hasToken = settings?.hasToken || false;

  if (infoRes.status === "fulfilled") {
    state.launcherVersion = infoRes.value.version;
    renderHeadVer();
    state.justUpdated = infoRes.value.justUpdated;
  }

  applyStatic();
  setIdleStatus();
  renderPrimary();

  if (sourcesRes.status === "fulfilled" && !state.sourcesView) {
    state.sourcesView = sourcesRes.value;
  }
  if (state.sourcesView) renderSources(state.sourcesView);

  let firstRun = false;
  if (gsRes.status === "fulfilled") {
    const gs = gsRes.value;
    const badPath = !gs.missing && !gs.usable && (gs.configured || Boolean(gs.clientVersion));
    firstRun = (!gs.configured && !gs.clientVersion) || gs.missing || badPath;
    if (gs.missing) setSetupMsg(t("setup.missing", { dir: gs.dir }));
    else if (badPath) setSetupMsg(t("err.badPath"));
  } else {
    firstRun = true;
  }
  return firstRun;
}

void (async () => {
  const firstRun = await boot();
  if (firstRun) {
    showView("setup");
  } else {
    void doCheck();
  }
  try {
    await getCurrentWindow().show();
  } catch {
  }
  requestAnimationFrame(() => {
    const loader = $("loader");
    let loaderDone = false;
    const finishLoader = (): void => {
      if (loaderDone) return;
      loaderDone = true;
      loader.style.setProperty("display", "none", "important");
    };
    loader.addEventListener(
      "transitionend",
      (ev) => {
        if (ev.target === loader) finishLoader();
      },
      { once: true },
    );
    setTimeout(finishLoader, 400);
    loader.classList.add("hidden");
    $("view-main").classList.add("revealed");
  });
  void pollGame();
  setInterval(() => {
    void pollGame();
  }, 3000);
})();
