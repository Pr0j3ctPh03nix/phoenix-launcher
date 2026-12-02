import type { GameVerifyView, GvPageKind, OpProgressView, UnlistenFn, ViewName } from "../types";
import { doReplan } from "../actions/check";
import { $, currentView, fmtBytes, rtlPath, runUnlisten, setStage } from "../dom";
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
  if (state.lastCheck && !state.lastCheck.local && state.lastCheck.files.some((f) => f.yours)) {
    void doReplan({ silentError: true });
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
  let vfRaf = 0;
  let latestVf: OpProgressView | null = null;
  const cancelVfRaf = (): void => {
    if (vfRaf) {
      cancelAnimationFrame(vfRaf);
      vfRaf = 0;
    }
    latestVf = null;
  };
  stopBtn.onclick = () => {
    stopping = true;
    cancelVfRaf();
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
      latestVf = p;
      if (vfRaf) return;
      vfRaf = requestAnimationFrame(() => {
        vfRaf = 0;
        const cur = latestVf;
        if (stopping || !cur) return;
        $("vf-line1").textContent = t("gv.progress", { i: cur.current, n: cur.total });
        $("vf-line2").textContent = rtlPath(
          cur.bytesTotal
            ? t("gv.progressBytes", {
                item: cur.item || "",
                done: fmtBytes(cur.bytesDone),
                total: fmtBytes(cur.bytesTotal),
              })
            : cur.item || "",
        );
      });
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
      state.missingGameFiles.clear();
      setStatus(t("status.gvOk"), "ok", t("gv.ok", { n: r.ok, version: r.version }));
      done = t("gv.ok", { n: r.ok, version: r.version });
    } else if (r.foreignBuild) {
      state.missingGameFiles.clear();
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
    cancelVfRaf();
    unlisten = runUnlisten(unlisten);
    stopBtn.onclick = null;
    releaseBusy(busy);
  }

  if (damagedResult && !damagedResult.foreignBuild) {
    state.missingGameFiles = new Set(
      damagedResult.files.filter((f) => f.state === "missing").map((f) => f.path),
    );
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
