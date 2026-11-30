import type { CheckView, FileView, UnlistenFn } from "../types";
import { $, runUnlisten } from "../dom";
import { t } from "../i18n/index";
import { acquireBusy, releaseBusy, state } from "../state";
import { asCmdError, errText, invokeCommand, listenEvent, SOFT_ERR } from "../tauri";
import { openUpdateMenu } from "../views/gv/view";
import {
  applyCheck,
  launcherStatusParts,
  onError,
  renderFiles,
  setStatus,
} from "../views/main_status";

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
  setStatus(t("status.working"), "busy", t("detail.reading"));
  try {
    const [, game] = await Promise.allSettled([checkLauncher(), invokeCommand("check")]);
    if (game.status === "rejected") throw game.reason;
    applyCheck(game.value);
  } catch (e) {
    onError(e);
    if (state.launcherUpdate) {
      state.primaryMode = "updateLauncher";
      setStatus(...launcherStatusParts());
    } else {
      await fallBackToLocal(e);
    }
  } finally {
    releaseBusy(busy);
  }
}

export async function doReplan(): Promise<void> {
  try {
    const v = await invokeCommand("replan");
    applyCheck(v);
  } catch (e) {
    onError(e);
  }
}

export async function doApply(restore?: Array<string>): Promise<void> {
  if (!restore && state.lastCheck && state.lastCheck.userChanged > 0) {
    openUpdateMenu(state.lastCheck);
    return;
  }
  const busy = acquireBusy();
  if (busy == null) return;
  setStatus(t("status.working"), "busy", t("detail.installing"));

  state.applyWrites = new Set(restore || []);
  const willWrite = (f: FileView): boolean =>
    f.status === "update" || f.status === "install" || state.applyWrites.has(f.dest);
  const dlTotal = state.lastCheck ? state.lastCheck.files.filter(willWrite).length : 0;
  if (state.applyWrites.size && state.filesShown) renderFiles(state.filesShown);

  const doneDests = new Set<string>();
  let unlisten: UnlistenFn | null = null;
  try {
    unlisten = await listenEvent("op-progress", (ev) => {
      const p = ev.payload;
      if (p.op !== "install" || !p.item) return;
      const rows = state.fileEls.get(p.item);
      if (!rows) return;
      if (p.done) doneDests.add(p.item);
      for (const li of rows) {
        li.classList.add("dl");
        const fill = li.querySelector<HTMLElement>(".fbar-fill");
        const st = li.querySelector<HTMLElement>(".fstate");
        if (!st) continue;
        if (p.done) {
          if (li._pending != null && --li._pending > 0) {
            st.className = "fstate dl";
          } else {
            li.classList.add("done");
            if (fill) fill.style.width = "100%";
            st.className = "fstate ok";
            st.textContent = t("fstate.ok");
          }
        } else if (p.bytesTotal && p.bytesDone != null) {
          const pct = Math.min(100, (p.bytesDone / p.bytesTotal) * 100);
          if (fill) fill.style.width = pct.toFixed(1) + "%";
          st.className = "fstate dl";
          st.textContent = t("fstate.dlSize", {
            done: (p.bytesDone / 1048576).toFixed(1),
            total: (p.bytesTotal / 1048576).toFixed(1),
          });
        }
      }
      setStatus(
        t("status.working"),
        "busy",
        t("detail.dl", { i: doneDests.size, n: dlTotal || p.total }),
      );
    });
    const tag =
      state.lastCheck && !state.lastCheck.local && state.lastCheck.tag
        ? state.lastCheck.tag
        : null;
    await invokeCommand("apply", { tag, restore: restore ?? null });
    await doReplan();
  } catch (e) {
    onError(e);
    if (state.lastCheck) renderFiles(state.lastCheck);
  } finally {
    unlisten = runUnlisten(unlisten);
    state.applyWrites = new Set();
    releaseBusy(busy);
  }
}

export async function doUninstall(): Promise<void> {
  const busy = acquireBusy();
  if (busy == null) return;
  setStatus(t("status.working"), "busy", t("detail.reverting"));
  try {
    await invokeCommand("uninstall");
    await doReplan();
  } catch (e) {
    onError(e);
  } finally {
    releaseBusy(busy);
  }
}

export async function doLauncherUpdate(): Promise<void> {
  const busy = acquireBusy();
  if (busy == null) return;
  setStatus(t("status.working"), "busy", t("detail.launcherDl", { pct: 0 }));
  let unlisten: UnlistenFn | null = null;
  try {
    unlisten = await listenEvent("launcher-progress", (ev) => {
      const p = ev.payload;
      const detail = p.bytesTotal
        ? t("detail.launcherDl", {
            pct: Math.min(100, (p.bytesDone / p.bytesTotal) * 100).toFixed(0),
          })
        : t("detail.launcherDlSize", { mb: (p.bytesDone / 1048576).toFixed(1) });
      setStatus(t("status.working"), "busy", detail);
    });
    await invokeCommand("launcher_update", { tag: state.launcherUpdate?.tag ?? null });
    setStatus(t("status.restarting"), "busy", t("detail.restarting"));
  } catch (e) {
    const ce = asCmdError(e);
    if (ce && ce.kind === "restartFailed") {
      state.launcherUpdate = null;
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
  setStatus(t("status.working"), "busy", t("detail.verifying"));
  let unverified: string | null = null;
  try {
    const [lu, game] = await Promise.allSettled([checkLauncher(), invokeCommand("check")]);
    if (game.status === "fulfilled") applyCheck(game.value);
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
