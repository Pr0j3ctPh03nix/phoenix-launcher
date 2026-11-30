import type { GameVerifyView, GvPageKind, UnlistenFn, ViewName } from "../types";
import { $, currentView, fmtBytes, runUnlisten, setStage } from "../dom";
import { t } from "../i18n/index";
import { acquireBusy, releaseBusy, state } from "../state";
import { asCmdError, errText, invokeCommand, listenEvent } from "../tauri";
import { gvKind } from "../views/gv/tree";
import { openFilesView } from "../views/gv/view";
import { onError, renderPrimary, setStatus } from "../views/main_status";

const VF_STAGES = ["vf-run", "vf-done"] as const;

export function vfStage(stage: "vf-run" | "vf-done"): void {
  setStage(VF_STAGES, stage);
}

export async function doYourFiles(origin?: ViewName): Promise<void> {
  const busy = acquireBusy();
  if (busy == null) return;
  const retOrigin: ViewName = origin || currentView() || "main";
  const stopBtn = $<HTMLButtonElement>("btn-vf-stop");
  $("vf-title").textContent = t("yf.title");
  $("vf-line1").textContent = t("yf.reading");
  $("vf-line2").textContent = "";
  stopBtn.disabled = false;
  vfStage("vf-run");
  $("vf-modal").classList.remove("hidden");

  stopBtn.onclick = () => {
    stopBtn.disabled = true;
    $("vf-line1").textContent = t("gv.stopping");
    invokeCommand("game_cancel").catch(() => {});
  };

  let result: GameVerifyView | null = null;
  let done: string | null = null;
  try {
    const r = await invokeCommand("your_files");
    if (r.files.length) result = r;
    else done = t("gv.yoursNone");
  } catch (e) {
    const ce = asCmdError(e);
    if (ce && ce.kind === "cancelled") done = t("gv.stopped");
    else {
      onError(e);
      done = errText(e);
    }
  } finally {
    stopBtn.onclick = null;
    releaseBusy(busy);
  }

  if (result) {
    $("vf-modal").classList.add("hidden");
    openFilesView(result, retOrigin, "yours");
  } else {
    $("vf-result").textContent = done || "";
    vfStage("vf-done");
  }
}

export async function doGameVerify(origin?: ViewName): Promise<void> {
  const busy = acquireBusy();
  if (busy == null) return;
  const retOrigin: ViewName = origin || currentView() || "main";
  const stopBtn = $<HTMLButtonElement>("btn-vf-stop");
  setStatus(t("status.working"), "busy", t("gv.start"));
  $("vf-title").textContent = t("vf.title");
  $("vf-line1").textContent = t("gv.start");
  $("vf-line2").textContent = "";
  stopBtn.disabled = false;
  vfStage("vf-run");
  $("vf-modal").classList.remove("hidden");

  let unlisten: UnlistenFn | null = null;
  let stopping = false;
  stopBtn.onclick = () => {
    stopping = true;
    stopBtn.disabled = true;
    $("vf-line1").textContent = t("gv.stopping");
    $("vf-line2").textContent = "";
    invokeCommand("game_cancel").catch(() => {});
  };

  let damagedResult: GameVerifyView | null = null;
  let viewResult: GameVerifyView | null = null;
  let done: string | null = null;
  try {
    unlisten = await listenEvent("op-progress", (ev) => {
      const p = ev.payload;
      if (p.op !== "verify" || stopping) return;
      $("vf-line1").textContent = t("gv.progress", { i: p.current, n: p.total });
      $("vf-line2").textContent = p.bytesTotal
        ? t("gv.progressBytes", {
            item: p.item || "",
            done: fmtBytes(p.bytesDone),
            total: fmtBytes(p.bytesTotal),
          })
        : p.item || "";
    });
    const r = await invokeCommand("game_verify");
    const counts: Record<GvPageKind, number> = {
      missing: 0,
      modified: 0,
      unreadable: 0,
      kept: 0,
      extra: 0,
    };
    for (const f of r.files) counts[gvKind(f)]++;
    const actionable = counts.missing + counts.modified + counts.unreadable;
    if (actionable === 0) {
      state.gameDamaged = 0;
      setStatus(t("status.gvOk"), "ok", t("gv.ok", { n: r.ok, version: r.version }));
      done = t("gv.ok", { n: r.ok, version: r.version });
    } else if (r.foreignBuild) {
      state.gameDamaged = 0;
      setStatus(t("status.gvForeign"), "error", t("gv.foreign", { version: r.version }));
      damagedResult = r;
    } else if (counts.unreadable > 0) {
      setStatus(
        t("status.gvUnreadable"),
        "error",
        t("gv.unreadable", { n: counts.unreadable, d: counts.missing + counts.modified }),
      );
      damagedResult = r;
    } else if (counts.missing > 0) {
      setStatus(
        t("status.gvDamaged"),
        "update",
        t("gv.damaged", { n: counts.missing, d: counts.modified }),
      );
      damagedResult = r;
    } else {
      setStatus(t("status.gvDiffer"), "update", t("gv.differ", { n: counts.modified }));
      damagedResult = r;
    }
    if (r.files.length) viewResult = r;
    else done = done || t("gv.ok", { n: r.ok, version: r.version });
  } catch (e) {
    const ce = asCmdError(e);
    if (ce && ce.kind === "cancelled") {
      setStatus(t("status.gvStopped"), "idle", t("gv.stopped"));
      done = t("gv.stopped");
    } else {
      onError(e);
      done = errText(e);
    }
  } finally {
    unlisten = runUnlisten(unlisten);
    stopBtn.onclick = null;
    releaseBusy(busy);
  }

  if (damagedResult && !damagedResult.foreignBuild) {
    state.gameDamaged = damagedResult.files.filter((f) => f.state === "missing").length;
    renderPrimary();
  }

  if (viewResult) {
    $("vf-modal").classList.add("hidden");
    openFilesView(viewResult, retOrigin);
  } else {
    $("vf-result").textContent = done || "";
    vfStage("vf-done");
  }
}
