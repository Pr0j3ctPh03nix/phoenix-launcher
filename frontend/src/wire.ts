import type { GvPageKind, SettingsTab, WnTab } from "./types";
import { onPrimary, pollGame, saveSettings, switchLang } from "./actions/app";
import { doCheck, doUninstall } from "./actions/check";
import { $, currentView, openModal, showView, syncModalLayer, wireSeg } from "./dom";
import { t } from "./i18n/index";
import {
  cancelAutofind,
  closeAutofind,
  openAutofind,
  runAutofind,
  setupBrowse,
} from "./modals/autofind";
import { confirmDialog, settleConfirm } from "./modals/confirm";
import {
  gdCancel,
  gdClose,
  gdDestRefresh,
  gdOpen,
  gdRun,
  mvPlan,
  startGameDownload,
  startGameMove,
} from "./modals/gd";
import { doGameVerify, doYourFiles } from "./modals/verify";
import { gdDest, gv, state } from "./state";
import { getCurrentWindow, invokeCommand } from "./tauri";
import {
  maybeCloseAutoexec,
  openAutoexec,
  saveAutoexec,
  scheduleAeHl,
  setAeDirty,
} from "./views/autoexec";
import { gvApply, gvBack, gvDelete, gvUpdateApply } from "./views/gv/actions";
import { gvEachLeaf } from "./views/gv/tree";
import {
  gvFocus,
  gvGoPage,
  gvMeasureRow,
  gvRebuild,
  gvRebuildExpand,
  gvRebuildSelection,
  gvToggleItem,
  renderGv,
} from "./views/gv/view";
import { toggleFileCat } from "./views/main_status";
import { renderOptions } from "./views/options";
import {
  applyAnimations,
  browseInto,
  maybeCloseSettings,
  openSettings,
  setSettingsTab,
  updateTokenPlaceholder,
} from "./views/settings_form";
import { renderSources } from "./views/sources";
import { openWhatsNew, setWnTab } from "./views/whatsnew";

function isSettingsTab(v: string | undefined): v is SettingsTab {
  return v === "general" || v === "launch" || v === "files";
}

function isWnTab(v: string | undefined): v is WnTab {
  return v === "phoenix" || v === "launcher";
}

function isGvPageKind(v: string | undefined): v is GvPageKind {
  return (
    v === "missing" ||
    v === "unreadable" ||
    v === "modified" ||
    v === "kept" ||
    v === "extra"
  );
}

export function wire(): void {
  let gvScrollRaf = 0;
  $("gv-area").addEventListener(
    "scroll",
    () => {
      if (gvScrollRaf) return;
      gvScrollRaf = requestAnimationFrame(() => {
        gvScrollRaf = 0;
        renderGv();
      });
    },
    { passive: true },
  );
  window.addEventListener("resize", () => {
    if (currentView() !== "gv") return;
    gvMeasureRow();
    renderGv(true);
  });

  $("gv-list").addEventListener("click", (e) => {
    if (gv.working || !(e.target instanceof Element)) return;
    const row = e.target.closest<HTMLElement>(".gv-row");
    if (!row) return;
    const item = gv.flat[Number(row.dataset.i)];
    if (!item) return;
    if (e.target.closest(".gv-box")) {
      gvToggleItem(item);
      return;
    }
    if (item.node) {
      item.node.open = !item.node.open;
      gvRebuildExpand();
    }
  });

  $("gv-list").addEventListener("keydown", (e) => {
    if (gv.working || !gv.flat.length) return;
    if (e.key === "ArrowDown") {
      e.preventDefault();
      gvFocus(gv.cursor + 1);
      return;
    }
    if (e.key === "ArrowUp") {
      e.preventDefault();
      gvFocus(gv.cursor - 1);
      return;
    }
    if (e.key === "Home" || e.key === "End") {
      e.preventDefault();
      gvFocus(e.key === "Home" ? 0 : gv.flat.length - 1);
      return;
    }
    const item = gv.flat[gv.cursor];
    if (!item) return;
    if (e.key === " ") {
      e.preventDefault();
      gvToggleItem(item);
      gvFocus(gv.cursor);
      return;
    }
    if (item.node && (e.key === "Enter" || e.key === "ArrowRight" || e.key === "ArrowLeft")) {
      e.preventDefault();
      if (e.key === "ArrowLeft") item.node.open = false;
      else if (e.key === "ArrowRight") item.node.open = true;
      else item.node.open = !item.node.open;
      gvRebuildExpand();
      gvFocus(gv.cursor);
    }
  });

  $("gv-list").addEventListener("mousedown", (e) => {
    if (!(e.target instanceof Element)) return;
    const row = e.target.closest<HTMLElement>(".gv-row");
    if (row) gv.cursor = Number(row.dataset.i);
  });

  let gvFilterTimer: ReturnType<typeof setTimeout> | null = null;
  const gvFilterInput = $<HTMLInputElement>("gv-filter");
  gvFilterInput.addEventListener("input", () => {
    if (gv.working) return;
    const value = gvFilterInput.value.trim().toLowerCase();
    if (gvFilterTimer !== null) clearTimeout(gvFilterTimer);
    gvFilterTimer = setTimeout(() => {
      gvFilterTimer = null;
      if (gv.working || gvFilterInput.value.trim().toLowerCase() !== value) return;
      gv.filter = value;
      $("gv-area").scrollTop = 0;
      gvRebuild();
    }, 100);
  });

  $("gv-tabs").addEventListener("click", (e) => {
    if (!(e.target instanceof Element)) return;
    const b = e.target.closest<HTMLElement>(".tab");
    if (b && isGvPageKind(b.dataset.kind)) gvGoPage(b.dataset.kind);
  });

  $("gv-all").addEventListener("click", () => {
    if (gv.working || !gv.root) return;
    gvEachLeaf(gv.root, (f) => gv.sel.add(f.path));
    gvRebuildSelection();
  });

  $("gv-none").addEventListener("click", () => {
    if (gv.working || !gv.root) return;
    gvEachLeaf(gv.root, (f) => gv.sel.delete(f.path));
    gvRebuildSelection();
  });

  $("btn-gv-restore").addEventListener("click", () => {
    if (gv.mode === "update") void gvUpdateApply();
    else void gvApply();
  });
  $("btn-gv-delete").addEventListener("click", () => {
    void gvDelete();
  });
  $("btn-gv-back").addEventListener("click", () => {
    void gvBack();
  });

  $("files").addEventListener("click", (e) => {
    if (!(e.target instanceof Element)) return;
    const li = e.target.closest<HTMLElement>("li.fcat");
    if (li?.dataset.cat) toggleFileCat(li.dataset.cat);
  });

  $("files").addEventListener("keydown", (e) => {
    if (e.key !== "Enter" && e.key !== " ") return;
    if (!(e.target instanceof Element)) return;
    const li = e.target.closest<HTMLElement>("li.fcat");
    if (!li?.dataset.cat) return;
    e.preventDefault();
    toggleFileCat(li.dataset.cat);
  });

  $("btn-primary").addEventListener("click", onPrimary);
  $("btn-check").addEventListener("click", () => {
    if (!state.busy) void doCheck();
  });

  $("btn-uninstall").addEventListener("click", () => {
    void (async () => {
      if (state.busy) return;
      const ok = await confirmDialog({
        title: t("cf.uninstallTitle"),
        text: t("cf.uninstallText"),
        confirm: t("cf.uninstallConfirm"),
        danger: true,
      });
      if (!ok) return;
      if (currentView() === "settings") {
        const closed = await maybeCloseSettings();
        if (!closed) return;
      }
      void doUninstall();
    })();
  });

  $("settings-tabs").addEventListener("click", (e) => {
    if (!(e.target instanceof Element)) return;
    const b = e.target.closest<HTMLElement>(".tab");
    if (b && isSettingsTab(b.dataset.tab)) setSettingsTab(b.dataset.tab);
  });

  $("wn-tabs").addEventListener("click", (e) => {
    if (!(e.target instanceof Element)) return;
    const b = e.target.closest<HTMLElement>(".tab");
    if (b && !state.busy && isWnTab(b.dataset.wn) && b.dataset.wn !== state.wnTab) {
      setWnTab(b.dataset.wn);
    }
  });

  $("btn-settings").addEventListener("click", () => {
    if (!state.busy) void openSettings();
  });
  $("btn-whatsnew").addEventListener("click", () => {
    if (!state.busy) openWhatsNew();
  });
  $("btn-customize").addEventListener("click", () => {
    if (!state.busy) {
      renderOptions();
      showView("options");
    }
  });
  $("btn-options-back").addEventListener("click", () => showView("main"));
  $("btn-whatsnew-back").addEventListener("click", () => showView("main"));
  $("src-line").addEventListener("click", () => {
    if (state.busy) return;
    if (state.sourcesView) renderSources(state.sourcesView);
    showView("sources");
  });
  $("btn-sources-back").addEventListener("click", () => showView("main"));
  $("btn-save").addEventListener("click", () => {
    void saveSettings();
  });
  $("btn-back").addEventListener("click", () => {
    void maybeCloseSettings();
  });
  $("btn-browse").addEventListener("click", () => {
    void browseInto($<HTMLInputElement>("in-game"));
  });

  $("btn-token-clear").addEventListener("click", () => {
    state.tokenClear = true;
    state.hasToken = false;
    $<HTMLInputElement>("in-token").value = "";
    updateTokenPlaceholder();
    $("btn-token-clear").classList.add("hidden");
  });

  $("btn-yours").addEventListener("click", () => {
    if (!state.busy && !state.gameRunning) void doYourFiles("settings");
  });
  $("btn-autofind").addEventListener("click", () => openAutofind("settings"));
  $("btn-setup-browse").addEventListener("click", () => {
    void setupBrowse();
  });
  $("btn-setup-autofind").addEventListener("click", () => openAutofind("setup"));
  $("btn-setup-download").addEventListener("click", () => {
    void startGameDownload("setup");
  });

  $("btn-fresh").addEventListener("click", () => {
    void (async () => {
      if (currentView() === "settings") {
        const closed = await maybeCloseSettings();
        if (!closed) return;
      }
      void startGameDownload("settings");
    })();
  });
  $("btn-move").addEventListener("click", () => {
    void startGameMove("settings");
  });
  $("btn-verify").addEventListener("click", () => {
    void doGameVerify(currentView());
  });

  $("gd-nest").addEventListener("click", () => {
    gdDest.nest = !gdDest.nest;
    void gdDestRefresh();
  });
  $<HTMLInputElement>("gd-path-name").addEventListener("input", (e) => {
    const input = e.currentTarget as HTMLInputElement;
    gdDest.name = input.value;
    void gdDestRefresh();
  });
  $("gd-path-name").addEventListener("keydown", (e) => {
    const goBtn = $<HTMLButtonElement>("btn-gd-dest-go");
    if (e.key !== "Enter" || goBtn.disabled) return;
    e.preventDefault();
    goBtn.click();
  });
  $("btn-gd-dest-go").addEventListener("click", () => {
    if (!gdDest.path) return;
    if (gdDest.mode === "move") void mvPlan(gdDest.origin, gdDest.path);
    else void gdOpen(gdDest.origin, gdDest.path);
  });
  $("btn-gd-dest-cancel").addEventListener("click", () => gdClose());
  $("btn-gd-go").addEventListener("click", () => {
    void gdRun();
  });
  $("btn-gd-close").addEventListener("click", () => gdClose());
  $("btn-gd-err-close").addEventListener("click", () => gdClose());
  $("btn-gd-retry").addEventListener("click", () => {
    void gdRun();
  });
  $("btn-gd-cancel").addEventListener("click", () => {
    gdCancel();
  });

  $("btn-af-go").addEventListener("click", () => {
    void runAutofind();
  });
  $("btn-af-close").addEventListener("click", closeAutofind);
  $("btn-af-cancel").addEventListener("click", cancelAutofind);
  $("btn-af-done").addEventListener("click", closeAutofind);

  $("btn-autoexec").addEventListener("click", () => {
    void openAutoexec();
  });
  $("btn-ae-save").addEventListener("click", () => {
    void saveAutoexec();
  });
  $("btn-ae-close").addEventListener("click", () => {
    void maybeCloseAutoexec();
  });

  $("btn-vf-close").addEventListener("click", () => $("vf-modal").classList.add("hidden"));
  $("btn-cf-ok").addEventListener("click", () => settleConfirm(true));
  $("btn-cf-cancel").addEventListener("click", () => settleConfirm(false));

  wireSeg($("seg-lang"), (l) => {
    void switchLang(l);
  });
  wireSeg($("seg-renderer"));
  wireSeg($("seg-anim"), (v) => {
    applyAnimations(v === "on");
    invokeCommand("set_animations", { on: v === "on" }).catch(() => {});
  });

  const modalObserver = new MutationObserver(syncModalLayer);
  for (const m of document.querySelectorAll(".modal")) {
    modalObserver.observe(m, { attributes: true, attributeFilter: ["class"] });
  }

  document.addEventListener("contextmenu", (e) => {
    if (e.target instanceof HTMLElement) {
      const tag = e.target.tagName;
      if (tag === "INPUT" || tag === "TEXTAREA" || e.target.isContentEditable) return;
    }
    e.preventDefault();
  });

  document.addEventListener("keydown", (e) => {
    const modal = openModal();
    if (modal === $("cf-modal")) {
      if (e.key === "Escape") {
        e.preventDefault();
        settleConfirm(false);
      } else if (e.key === "Enter") {
        e.preventDefault();
        settleConfirm(e.target !== $("btn-cf-cancel"));
      }
      return;
    }
    if (modal && e.key !== "Escape") return;
    if (e.key === "Escape") {
      if (modal === $("gd-modal")) {
        if (!$("gd-run").classList.contains("hidden")) {
          gdCancel();
        } else {
          gdClose();
        }
        return;
      }
      if (modal === $("af-modal")) {
        if (!$("af-run").classList.contains("hidden")) cancelAutofind();
        closeAutofind();
        return;
      }
      if (modal === $("vf-modal")) {
        if (!$("vf-run").classList.contains("hidden")) $("btn-vf-stop").click();
        else $("vf-modal").classList.add("hidden");
        return;
      }
      const v = currentView();
      if (v === "autoexec") {
        e.preventDefault();
        void maybeCloseAutoexec();
      } else if (v === "settings") {
        e.preventDefault();
        void maybeCloseSettings();
      } else if (v === "whatsnew" || v === "options" || v === "sources") {
        e.preventDefault();
        showView("main");
      }
    } else if (e.key === "Enter" && currentView() === "settings" && !state.busy) {
      const tag = e.target instanceof Element ? e.target.tagName : "";
      if (tag !== "TEXTAREA" && tag !== "BUTTON") {
        e.preventDefault();
        void saveSettings();
      }
    }
  });

  document.addEventListener("visibilitychange", () => {
    if (!document.hidden) void pollGame();
  });

  try {
    const appWindow = getCurrentWindow();
    void appWindow.onCloseRequested(async (ev) => {
      if (!state.busy) return;
      ev.preventDefault();
      const ok = await confirmDialog({
        title: t("cf.quitTitle"),
        text: t("cf.quitText"),
        confirm: t("cf.quitConfirm"),
      });
      if (ok) void appWindow.destroy();
    });
  } catch {
  }

  const aeText = $<HTMLTextAreaElement>("ae-text");
  const aeHl = $("ae-hl");
  aeText.addEventListener("input", () => {
    if (!state.aeDirty) setAeDirty(true);
    scheduleAeHl();
  });
  aeText.addEventListener(
    "scroll",
    () => {
      aeHl.scrollTop = aeText.scrollTop;
      aeHl.scrollLeft = aeText.scrollLeft;
    },
    { passive: true },
  );

  for (const id of ["notes-body", "wn-launcher-body", "lu-notes"] as const) {
    $(id).addEventListener("click", (e) => {
      if (!(e.target instanceof Element)) return;
      const a = e.target.closest<HTMLAnchorElement>("a[data-url]");
      if (!a?.dataset.url) return;
      e.preventDefault();
      invokeCommand("open_url", { url: a.dataset.url }).catch(() => {});
    });
  }
}
