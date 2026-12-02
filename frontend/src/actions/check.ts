import type { CheckView, FileView, LauncherProgress, UnlistenFn } from "../types";
import { $, runUnlisten } from "../dom";
import { t } from "../i18n/index";
import { acquireBusy, nextCheckEpoch, releaseBusy, state } from "../state";
import { asCmdError, errText, invokeCommand, listenEvent, SOFT_ERR } from "../tauri";
import { openUpdateMenu } from "../views/gv/view";
import {
  applyCheck,
  launcherStatusParts,
  onError,
  renderFiles,
  renderHeadVer,
  resolvePrimaryMode,
  setIdleStatus,
  setStatus,
} from "../views/main_status";

interface ApplyRowUpdate {
  done: boolean;
  bytesDone: number | null;
  bytesTotal: number | null;
}

export async function checkLauncher(): Promise<boolean> {
  try {
    state.launcherUpdate = await invokeCommand("launcher_check");
    return true;
  } catch {
    return false;
  }
}

export async function fallBackToLocal(cause: unknown): Promise<void> {
  let v: CheckView;
  try {
    v = await invokeCommand("local_check");
  } catch {
    return;
  }
  applyCheck(v);
  $("status-detail").append(" · " + errText(cause));
}

export async function doCheck(): Promise<void> {
  const busy = acquireBusy();
  if (busy == null) return;
  const epoch = nextCheckEpoch();
  setStatus(t("status.working"), "busy", t("detail.reading"));
  try {
    const [, game] = await Promise.allSettled([checkLauncher(), invokeCommand("check")]);
    if (game.status === "rejected") throw game.reason;
    if (epoch === state.checkEpoch) applyCheck(game.value);
  } catch (e) {
    if (epoch !== state.checkEpoch) return;
    onError(e);
    if (state.launcherUpdate) {
      state.primaryMode = "updateLauncher";
      setStatus(...launcherStatusParts());
    } else {
      await fallBackToLocal(e);
    }
  } finally {
    state.pendingNotice = null;
    releaseBusy(busy);
  }
}

export async function doReplan(opts?: { silentError?: boolean }): Promise<void> {
  if (state.busy) return;
  const epoch = nextCheckEpoch();
  try {
    const v = await invokeCommand("replan");
    if (state.busy || epoch !== state.checkEpoch) return;
    applyCheck(v);
  } catch (e) {
    if (state.busy || epoch !== state.checkEpoch) return;
    if (opts?.silentError) throw e;
    onError(e);
  }
}

export interface ApplyOptions {
  restore?: Array<string>;
  overwrite?: Array<string>;
}

export async function doApply(opts?: ApplyOptions): Promise<void> {
  if (!opts && state.lastCheck && state.lastCheck.userChanged > 0) {
    openUpdateMenu(state.lastCheck);
    return;
  }
  const busy = acquireBusy();
  if (busy == null) return;
  const epoch = nextCheckEpoch();
  setStatus(t("status.working"), "busy", t("detail.installing"));

  const extraWrites = opts?.restore ?? opts?.overwrite ?? [];
  state.applyWrites = new Set(extraWrites);
  const willWrite = (f: FileView): boolean =>
    f.status !== "remove" &&
    (opts?.restore
      ? state.applyWrites.has(f.dest)
      : f.status === "update" || f.status === "install" || state.applyWrites.has(f.dest));
  const dlTotal = state.lastCheck ? state.lastCheck.files.filter(willWrite).length : 0;
  if (state.applyWrites.size && state.filesShown) renderFiles(state.filesShown);

  const doneDests = new Set<string>();
  const finishedDests = new Set<string>();
  const pendingItems = new Map<string, ApplyRowUpdate>();
  let lastShownDone = -1;
  let lastTotal = dlTotal;
  let applyRaf = 0;

  const cancelApplyRaf = (): void => {
    if (applyRaf) {
      cancelAnimationFrame(applyRaf);
      applyRaf = 0;
    }
    pendingItems.clear();
  };

  const flushApplyProgress = (): void => {
    applyRaf = 0;
    if (pendingItems.size > 0) {
      for (const [item, u] of pendingItems) {
        const rows = state.fileEls.get(item);
        if (!rows) continue;
        for (const li of rows) {
          if (li.classList.contains("hidden")) continue;
          li.classList.add("dl");
          const fill = li._fill;
          const st = li._state;
          if (!st) continue;
          if (u.done) {
            if (li._pending != null && li._pending > 0) {
              st.className = "fstate dl";
            } else {
              li.classList.add("done");
              if (fill) fill.style.transform = "scaleX(1)";
              st.className = "fstate ok";
              st.textContent = t("fstate.ok");
            }
          } else if (u.bytesTotal && u.bytesDone != null) {
            const ratio = Math.min(1, Math.max(0, u.bytesDone / u.bytesTotal));
            if (fill) fill.style.transform = `scaleX(${ratio.toFixed(4)})`;
            st.className = "fstate dl";
            st.textContent = t("fstate.dlSize", {
              done: (u.bytesDone / 1048576).toFixed(1),
              total: (u.bytesTotal / 1048576).toFixed(1),
            });
          }
        }
      }
      pendingItems.clear();
    }
    if (doneDests.size !== lastShownDone) {
      lastShownDone = doneDests.size;
      setStatus(
        t("status.working"),
        "busy",
        t("detail.dl", { i: doneDests.size, n: dlTotal || lastTotal }),
      );
    }
  };

  let unlisten: UnlistenFn | null = null;
  try {
    unlisten = await listenEvent("op-progress", (ev) => {
      const p = ev.payload;
      if (p.op !== "install" || !p.item) return;
      const rows = state.fileEls.get(p.item);
      if (!rows) return;
      lastTotal = p.total;
      if (p.done) {
        if (!finishedDests.has(p.item)) {
          finishedDests.add(p.item);
          doneDests.add(p.item);
          for (const li of rows) {
            if (li._pending != null && li._pending > 0) li._pending--;
          }
        }
        pendingItems.set(p.item, {
          done: true,
          bytesDone: p.bytesDone,
          bytesTotal: p.bytesTotal,
        });
      } else if (!finishedDests.has(p.item)) {
        pendingItems.set(p.item, {
          done: false,
          bytesDone: p.bytesDone,
          bytesTotal: p.bytesTotal,
        });
      }
      if (!applyRaf) applyRaf = requestAnimationFrame(flushApplyProgress);
    });
    const tag =
      state.lastCheck && !state.lastCheck.local && state.lastCheck.tag
        ? state.lastCheck.tag
        : null;
    await invokeCommand("apply", {
      tag,
      restore: opts?.restore ?? null,
      overwrite: opts?.overwrite ?? null,
    });
    cancelApplyRaf();
    for (const p of extraWrites) state.missingGameFiles.delete(p);
    const v = await invokeCommand("replan");
    if (epoch === state.checkEpoch) applyCheck(v);
  } catch (e) {
    cancelApplyRaf();
    onError(e);
    if (state.lastCheck) renderFiles(state.lastCheck);
  } finally {
    cancelApplyRaf();
    unlisten = runUnlisten(unlisten);
    state.applyWrites = new Set();
    state.pendingNotice = null;
    releaseBusy(busy);
  }
}

export async function doUninstall(): Promise<void> {
  const busy = acquireBusy();
  if (busy == null) return;
  const epoch = nextCheckEpoch();
  setStatus(t("status.working"), "busy", t("detail.reverting"));
  let needsCheck = false;
  try {
    await invokeCommand("uninstall");
    if (state.lastCheck && !state.lastCheck.local) {
      const v = await invokeCommand("replan");
      if (epoch === state.checkEpoch) applyCheck(v);
    } else {
      state.lastCheck = null;
      state.primaryMode = "check";
      renderHeadVer();
      renderFiles({ files: [], changes: 0 });
      $("btn-customize").classList.add("hidden");
      setIdleStatus();
      needsCheck = true;
    }
  } catch (e) {
    onError(e);
  } finally {
    releaseBusy(busy);
  }
  if (needsCheck) void doCheck();
}

export async function doLauncherUpdate(): Promise<void> {
  const busy = acquireBusy();
  if (busy == null) return;
  setStatus(t("status.working"), "busy", t("detail.launcherDl", { pct: 0 }));
  let unlisten: UnlistenFn | null = null;
  let luRaf = 0;
  let latestLu: LauncherProgress | null = null;
  const cancelLuRaf = (): void => {
    if (luRaf) {
      cancelAnimationFrame(luRaf);
      luRaf = 0;
    }
    latestLu = null;
  };
  try {
    unlisten = await listenEvent("launcher-progress", (ev) => {
      latestLu = ev.payload;
      if (luRaf) return;
      luRaf = requestAnimationFrame(() => {
        luRaf = 0;
        const p = latestLu;
        if (!p) return;
        const detail = p.bytesTotal
          ? t("detail.launcherDl", {
              pct: Math.min(100, (p.bytesDone / p.bytesTotal) * 100).toFixed(0),
            })
          : t("detail.launcherDlSize", { mb: (p.bytesDone / 1048576).toFixed(1) });
        setStatus(t("status.working"), "busy", detail);
      });
    });
    await invokeCommand("launcher_update", { tag: state.launcherUpdate?.tag ?? null });
    cancelLuRaf();
    setStatus(t("status.restarting"), "busy", t("detail.restarting"));
  } catch (e) {
    cancelLuRaf();
    const ce = asCmdError(e);
    if (ce && ce.kind === "restartFailed") {
      state.launcherUpdate = null;
      state.primaryMode = state.lastCheck ? resolvePrimaryMode(state.lastCheck) : "check";
      setStatus(
        t("status.restartNeeded"),
        "update",
        t("detail.restartNeeded") + " · " + errText(e),
      );
    } else {
      onError(e);
    }
    releaseBusy(busy);
  } finally {
    cancelLuRaf();
    unlisten = runUnlisten(unlisten);
  }
}

export async function doPlay(): Promise<void> {
  const busy = acquireBusy();
  if (busy == null) return;
  if (state.gameDamaged) {
    setStatus(t("status.gvDamaged"), "error", t("gv.playBlocked", { n: state.gameDamaged }));
    releaseBusy(busy);
    return;
  }
  const epoch = nextCheckEpoch();
  setStatus(t("status.working"), "busy", t("detail.verifying"));
  let unverified: string | null = null;
  try {
    const [lu, game] = await Promise.allSettled([checkLauncher(), invokeCommand("check")]);
    if (game.status === "fulfilled" && epoch === state.checkEpoch) applyCheck(game.value);
    if (lu.status !== "fulfilled" || !lu.value) unverified = t("detail.unverified");

    if (state.launcherUpdate) {
      state.primaryMode = "updateLauncher";
      if (game.status !== "fulfilled") setStatus(...launcherStatusParts());
      return;
    }

    if (game.status === "rejected") {
      const e: unknown = game.reason;
      const ce = asCmdError(e);
      if (!ce || !SOFT_ERR.has(ce.kind)) {
        onError(e);
        return;
      }
      unverified = t("detail.unverified");
    } else if (state.primaryMode !== "play") {
      if (state.primaryMode === "apply") {
        setStatus(t("status.updateRequired"), "update", t("detail.updateRequired"));
      }
      return;
    }

    await invokeCommand("play");
    setStatus(t("status.launched"), "ok", unverified || t("detail.launched"));
  } catch (e) {
    onError(e);
  } finally {
    releaseBusy(busy);
  }
}
