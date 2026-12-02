import type {
  FileStateView,
  GameInstallView,
  GamePlanView,
  GameVerifyView,
  GdDestMode,
  GdOrigin,
  MovePlanView,
  MoveSourceView,
  MoveTargetView,
  MoveView,
  OpProgressView,
  TargetView,
  TauriEvent,
  UnlistenFn,
} from "../types";
import { doApply, doCheck } from "../actions/check";
import {
  $,
  currentView,
  fmtDuration,
  fmtSpeed,
  GB,
  rtlPath,
  runUnlisten,
  setStage,
  showView,
} from "../dom";
import { inlineCode, t, tDynamic } from "../i18n/index";
import { acquireBusy, gd, gdDest, releaseBusy, state } from "../state";
import { asCmdError, errText, invokeCommand, listenEvent } from "../tauri";
import { renderPrimary, setStatus } from "../views/main_status";
import { gdAdoptDir } from "../views/settings_form";

const GD_STAGES = ["gd-dest", "gd-plan", "gd-confirm", "gd-run", "gd-err"] as const;
const SPACE_MARGIN = 512 * 1024 * 1024;
let gdPlanSeq = 0;
let gdStopping = false;
let gdRaf = 0;
let gdPendingOp: "game-plan" | "game-fetch" | "move" | "install" | null = null;
let gdPendingCurrent = 0;
let gdPendingTotal = 0;
let gdPendingItem = "";
let gdPendingLine2 = false;

type GdStageName = "dest" | "plan" | "confirm" | "run" | "err";

function cancelGdProgressRaf(): void {
  if (gdRaf) {
    cancelAnimationFrame(gdRaf);
    gdRaf = 0;
  }
  gdPendingOp = null;
  gdPendingLine2 = false;
}

function resetGdCancelBtn(): void {
  gdStopping = false;
  const btn = $<HTMLButtonElement>("btn-gd-cancel");
  btn.disabled = false;
  btn.textContent = t("btn.stop");
}

function flushGdProgress(): void {
  gdRaf = 0;
  if (gdStopping || !gdPendingOp) return;
  if (gdPendingOp === "game-plan") {
    $("gd-line1").textContent = t("gd.checking", { i: gdPendingCurrent, n: gdPendingTotal });
    $("gd-line2").textContent = rtlPath(gdPendingItem);
  } else if (gdPendingOp === "game-fetch") {
    const sum = Math.min(gd.sum, gd.bytes);
    const ratio = gd.bytes ? sum / gd.bytes : 1;
    $("gd-fill").style.transform = `scaleX(${ratio.toFixed(4)})`;
    $("gd-line1").textContent = [
      t("gd.dl", { done: (sum / GB).toFixed(2), total: (gd.bytes / GB).toFixed(2) }),
      gd.rateText,
      gd.etaText,
    ]
      .filter(Boolean)
      .join(" · ");
    if (gdPendingLine2) {
      $("gd-line2").textContent = rtlPath(gdPendingItem);
      gdPendingLine2 = false;
    }
  } else if (gdPendingOp === "move") {
    const ratio = gd.bytes ? Math.min(gd.sum, gd.bytes) / gd.bytes : 1;
    $("gd-fill").style.transform = `scaleX(${ratio.toFixed(4)})`;
    $("gd-line1").textContent = [
      t("mv.copying", { done: (gd.sum / GB).toFixed(2), total: (gd.bytes / GB).toFixed(2) }),
      gd.rateText,
      gd.etaText,
    ]
      .filter(Boolean)
      .join(" · ");
    $("gd-line2").textContent = rtlPath(gdPendingItem);
  } else if (gdPendingOp === "install") {
    $("gd-fill").style.transform = "scaleX(1)";
    $("gd-line1").textContent = t("gd.shim");
    $("gd-line2").textContent = rtlPath(gdPendingItem);
  }
}

export function gdCancel(): void {
  if (gdStopping) return;
  gdStopping = true;
  cancelGdProgressRaf();
  const btn = $<HTMLButtonElement>("btn-gd-cancel");
  btn.disabled = true;
  btn.textContent = t("gv.stopping");
  $("gd-line1").textContent = t("gv.stopping");
  $("gd-line2").textContent = "";
  invokeCommand("game_cancel").catch(() => {});
}

function isMoveTarget(v: TargetView): v is MoveTargetView {
  return "sameVolume" in v;
}

function applySpaceCheck(
  freeBytes: number | null,
  checkNeedBytes: number,
  displayNeedBytes: number,
  skip: boolean,
): void {
  const short = !skip && freeBytes != null && freeBytes < checkNeedBytes;
  $("gd-space").hidden = !short;
  if (short && freeBytes != null) {
    $("gd-space").textContent = t("gd.noSpace", {
      need: (displayNeedBytes / GB).toFixed(1),
      free: (freeBytes / GB).toFixed(1),
    });
  }
  $<HTMLButtonElement>("btn-gd-go").disabled = short;
}

export function gdPace(now: number): void {
  const s = gd.samples;
  if (!s) return;
  const done = Math.min(gd.sum, gd.bytes);
  if (s.length === 0 || now - s[s.length - 1].t >= 250) {
    s.push({ t: now, b: done });
  } else {
    s[s.length - 1].b = done;
  }
  let head = 0;
  while (s.length - head > 2 && now - s[head].t > 30000) head++;
  if (head > 0) s.splice(0, head);
  const span = now - s[0].t;
  if (span < 3000 || (gd.paceAt && now - gd.paceAt < 1000)) return;
  gd.paceAt = now;
  const rate = (done - s[0].b) / (span / 1000);
  gd.rateText = fmtSpeed(Math.max(0, rate));
  gd.etaText = rate > 0 ? t("gd.eta", { t: fmtDuration((gd.bytes - done) / rate) }) : "";
}

export function gdStage(stage: GdStageName): void {
  setStage(GD_STAGES, "gd-" + stage);
  $("gd-err-msg").className = "msg";
}

export function gdNotice(title: string, text: string): void {
  $("gd-title").textContent = title;
  $("btn-gd-retry").classList.add("hidden");
  $("gd-modal").classList.remove("hidden");
  gdStage("err");
  $("gd-err-msg").className = "notice";
  $("gd-err-msg").textContent = text;
}

export function gdClose(): void {
  gdPlanSeq++;
  cancelGdProgressRaf();
  resetGdCancelBtn();
  if (!$("gd-plan").classList.contains("hidden")) {
    invokeCommand("game_cancel").catch(() => {});
  }
  $("gd-modal").classList.add("hidden");
  gd.unlisten = runUnlisten(gd.unlisten);
}

export function gdTargetCmd(): "move_target" | "game_target" {
  return gdDest.mode === "move" ? "move_target" : "game_target";
}

export async function startGameDownload(origin: GdOrigin): Promise<void> {
  if (state.busy) return;
  let dir: string | null = null;
  try {
    dir = await invokeCommand("browse_folder", { title: t("dlg.pickTarget") });
  } catch {
  }
  if (!dir) return;
  void gdDestOpen(origin, dir, "download");
}

export async function startGameMove(origin: GdOrigin): Promise<void> {
  if (state.busy) return;
  let src: MoveSourceView;
  try {
    src = await invokeCommand("move_source");
  } catch (e) {
    gdNotice(t("mv.title"), errText(e));
    $("gd-err-msg").className = "msg";
    return;
  }
  if (src.exeInside || !src.present) {
    gdNotice(t("mv.title"), t(src.exeInside ? "mv.exeInside" : "mv.noGame"));
    return;
  }
  let dir: string | null = null;
  try {
    dir = await invokeCommand("browse_folder", { title: t("dlg.pickMove") });
  } catch {
  }
  if (!dir) return;
  void gdDestOpen(origin, dir, "move");
}

export function gdDestRender(v: TargetView): void {
  gdDest.path = v.path;
  const sep = /[\\/]$/.test(v.prefix) ? v.prefix.slice(-1) : "";
  $("gd-path-base").textContent = rtlPath(sep ? v.prefix.slice(0, -1) : v.prefix);
  $("gd-path-sep").textContent = sep;
  $("gd-path").title = v.path || "";

  const hasIssue = isMoveTarget(v) && Boolean(v.issue);
  $("gd-path").classList.toggle("bad", Boolean(v.nameError) || Boolean(v.badBase) || hasIssue);
  $("gd-path-name").classList.toggle("hidden", !gdDest.nest);
  const nestBtn = $("gd-nest");
  nestBtn.classList.toggle("on", gdDest.nest);
  nestBtn.setAttribute("aria-checked", String(gdDest.nest));
  nestBtn.querySelector(".switch")?.classList.toggle("on", gdDest.nest);

  const lines: Array<string> = [];
  let bad = false;
  if (v.badBase) {
    lines.push(t("err.badPath"));
    bad = true;
  } else if (v.nameError) {
    lines.push(tDynamic("gd.name." + v.nameError, { name: gdDest.name }));
    bad = true;
  } else if (isMoveTarget(v)) {
    if (v.issue) {
      lines.push(tDynamic("mv.issue." + v.issue));
      bad = true;
    } else if (!v.sameVolume) {
      lines.push(t("mv.otherDrive"));
    }
  } else if (v.occupied) {
    if (gdDest.nest && v.baseOccupied) lines.push(t("gd.destNestInGame"));
    lines.push(t("gd.destBusy"));
  } else {
    if (gdDest.nest && v.baseOccupied) lines.push(t("gd.destNestInGame"));
    if (!gdDest.nest) lines.push(t("gd.destFlat"));
    if (!gdDest.nest || v.foreignEntries > 0) {
      lines.push(
        v.foreignEntries > 0
          ? t("gd.destForeignN", { n: v.foreignEntries })
          : t("gd.destForeign"),
      );
    }
  }

  const note = $("gd-dest-note");
  note.classList.toggle("notice", lines.length > 0);
  note.classList.toggle("err", bad);
  let text: string;
  if (lines.length) text = lines.join("\n");
  else if (gdDest.mode === "move") text = t("mv.sameDrive");
  else text = t("gd.destNestHint");
  const frag = inlineCode(text);
  if (frag) note.replaceChildren(frag);
  else note.textContent = text;
  $<HTMLButtonElement>("btn-gd-dest-go").disabled = !v.path;
}

export async function gdDestOpen(
  origin: GdOrigin,
  base: string,
  mode: GdDestMode,
): Promise<void> {
  gdDest.origin = origin;
  gdDest.base = base;
  gdDest.path = null;
  gdDest.mode = mode;
  gdDest.seq++;
  gd.mode = mode === "move" ? "move" : "install";
  $("gd-title").textContent = t(mode === "move" ? "mv.title" : "gd.title");

  let v: TargetView;
  try {
    const cmd = gdTargetCmd();
    const probe = await invokeCommand(cmd, { base, sub: null });
    gdDest.name = probe.defaultName;
    gdDest.nest = isMoveTarget(probe) ? !probe.baseEmpty : !probe.baseOccupied;
    $<HTMLInputElement>("gd-path-name").value = gdDest.name;
    v = gdDest.nest ? await invokeCommand(cmd, { base, sub: gdDest.name }) : probe;
  } catch (e) {
    $("gd-err-msg").textContent = errText(e);
    $("btn-gd-retry").classList.add("hidden");
    $("gd-modal").classList.remove("hidden");
    gdStage("err");
    return;
  }
  gdDestRender(v);
  $("gd-modal").classList.remove("hidden");
  gdStage("dest");
  $("btn-gd-dest-go").focus();
}

export async function gdDestRefresh(): Promise<void> {
  if (!gdDest.base) return;
  const seq = ++gdDest.seq;
  let v: TargetView;
  try {
    v = await invokeCommand(gdTargetCmd(), {
      base: gdDest.base,
      sub: gdDest.nest ? gdDest.name : null,
    });
  } catch {
    return;
  }
  const onDest =
    !$("gd-modal").classList.contains("hidden") && !$("gd-dest").classList.contains("hidden");
  if (seq !== gdDest.seq || !onDest) return;
  gdDestRender(v);
}

export function startGameResume(): void {
  if (state.busy) return;
  const dir = state.lastCheck?.gameDir;
  if (dir) void gdOpen(null, dir);
}

export async function gdOpen(origin: GdOrigin, dir: string): Promise<void> {
  const busy = acquireBusy();
  if (busy == null) return;
  const seq = ++gdPlanSeq;
  gd.mode = "install";
  gd.origin = origin;
  gd.dir = dir;
  $("gd-title").textContent = t("gd.title");
  $("gd-modal").classList.remove("hidden");
  gdStage("plan");
  $("gd-plan-line").textContent = t("gd.planning");
  $("gd-plan-sub").textContent = "";

  let plan: GamePlanView;
  let planUnlisten: UnlistenFn | null = null;
  let planRaf = 0;
  let planCur = 0;
  let planTot = 0;
  let planItem = "";
  const cancelPlanRaf = (): void => {
    if (planRaf) {
      cancelAnimationFrame(planRaf);
      planRaf = 0;
    }
  };
  try {
    planUnlisten = await listenEvent("op-progress", (ev) => {
      if (seq !== gdPlanSeq) return;
      const p = ev.payload;
      if (p.op !== "plan") return;
      planCur = p.current;
      planTot = p.total;
      planItem = p.item || "";
      if (planRaf) return;
      planRaf = requestAnimationFrame(() => {
        planRaf = 0;
        if (seq !== gdPlanSeq) return;
        $("gd-plan-line").textContent = t("gd.checking", { i: planCur, n: planTot });
        $("gd-plan-sub").textContent = rtlPath(planItem);
      });
    });
    if (seq !== gdPlanSeq) return;
    plan = await invokeCommand("game_plan", { target: dir });
  } catch (e) {
    if (seq !== gdPlanSeq) return;
    const ce = asCmdError(e);
    if (ce && ce.kind === "cancelled") return;
    if ($("gd-modal").classList.contains("hidden")) return;
    $("gd-err-msg").textContent = errText(e);
    $("btn-gd-retry").classList.add("hidden");
    gdStage("err");
    return;
  } finally {
    cancelPlanRaf();
    planUnlisten = runUnlisten(planUnlisten);
    releaseBusy(busy);
  }

  if (seq !== gdPlanSeq || $("gd-modal").classList.contains("hidden")) return;
  gd.bytes = plan.bytes;
  const disk = (plan.diskBytes / GB).toFixed(1);
  $("gd-summary").textContent =
    plan.cachedBytes > 0
      ? t("gd.confirmResume", {
          have: (plan.cachedBytes / GB).toFixed(1),
          gb: (plan.bytes / GB).toFixed(1),
          disk,
          dir,
        })
      : t("gd.confirm", { gb: (plan.bytes / GB).toFixed(1), n: plan.files, disk, dir });

  applySpaceCheck(plan.freeBytes, plan.needBytes + SPACE_MARGIN, plan.needBytes, false);
  $("btn-gd-go").textContent = t("btn.download");
  $("gd-pristine").hidden = false;
  gdStage("confirm");
}

export async function mvPlan(origin: GdOrigin, dir: string): Promise<void> {
  const busy = acquireBusy();
  if (busy == null) return;
  const seq = ++gdPlanSeq;
  gd.mode = "move";
  gd.origin = origin;
  gd.dir = dir;
  gdStage("plan");
  $("gd-plan-line").textContent = t("mv.planning");
  $("gd-plan-sub").textContent = "";

  let plan: MovePlanView;
  try {
    plan = await invokeCommand("move_plan", { target: dir });
  } catch (e) {
    if (seq !== gdPlanSeq) return;
    if ($("gd-modal").classList.contains("hidden")) return;
    $("gd-err-msg").textContent = errText(e);
    $("btn-gd-retry").classList.add("hidden");
    gdStage("err");
    return;
  } finally {
    releaseBusy(busy);
  }

  if (seq !== gdPlanSeq || $("gd-modal").classList.contains("hidden")) return;
  gd.bytes = plan.bytes;
  $("gd-summary").textContent = [
    t("mv.confirm", { gb: (plan.bytes / GB).toFixed(1), n: plan.files, dir }),
    t(plan.sameVolume ? "mv.sameDrive" : "mv.otherDrive"),
  ].join("\n");

  const need = plan.bytes + SPACE_MARGIN;
  applySpaceCheck(plan.freeBytes, need, need, plan.sameVolume);
  $("btn-gd-go").textContent = t("btn.moveGo");
  $("gd-pristine").hidden = true;
  gdStage("confirm");
}

export function onGdProgress(ev: TauriEvent<OpProgressView>): void {
  if (gdStopping) return;
  const p = ev.payload;
  if (p.op === "game") {
    if (p.phase === "plan") {
      if (gd.phase === "fetch") return;
      gdPendingOp = "game-plan";
      gdPendingCurrent = p.current;
      gdPendingTotal = p.total;
      gdPendingItem = p.item || "";
    } else {
      gd.phase = "fetch";
      const item = p.item ?? "";
      const bytesDone = p.bytesDone ?? 0;
      const perFile = gd.perFile ?? (gd.perFile = new Map<string, number>());
      gd.sum += bytesDone - (perFile.get(item) ?? 0);
      perFile.set(item, bytesDone);
      gdPendingOp = "game-fetch";
      if (p.phase !== "have") {
        gdPace(performance.now());
        gdPendingItem = p.item || "";
        gdPendingLine2 = true;
      }
    }
  } else if (p.op === "move") {
    gd.sum = p.bytesDone ?? 0;
    gd.bytes = p.bytesTotal ?? 0;
    gdPace(performance.now());
    gdPendingOp = "move";
    gdPendingItem = p.item || "";
  } else if (p.op === "install") {
    gdPendingOp = "install";
    gdPendingItem = p.item || "";
  } else {
    return;
  }
  if (!gdRaf) gdRaf = requestAnimationFrame(flushGdProgress);
}

export async function gdRun(): Promise<void> {
  const busy = acquireBusy();
  if (busy == null) return;
  cancelGdProgressRaf();
  resetGdCancelBtn();
  gdStage("run");
  gd.perFile = new Map();
  gd.sum = 0;
  gd.phase = "plan";
  gd.samples = [];
  gd.rateText = "";
  gd.etaText = "";
  gd.paceAt = 0;
  $("gd-fill").style.transform = "scaleX(0)";
  $("gd-line1").textContent = t(gd.mode === "move" ? "mv.moving" : "gd.starting");
  $("gd-line2").textContent = "";
  gd.unlisten = runUnlisten(gd.unlisten);

  let moveResult: MoveView | null = null;
  let installResult: GameInstallView | null = null;
  let failed = false;
  try {
    gd.unlisten = await listenEvent("op-progress", onGdProgress);
    if (gd.mode === "repair") {
      installResult = await invokeCommand("game_repair", {
        restore: gd.restore,
        keep: gd.keep,
      });
    } else if (gd.mode === "move") {
      if (!gd.dir) throw new Error("Missing move target");
      moveResult = await invokeCommand("game_move", { target: gd.dir });
    } else {
      if (!gd.dir) throw new Error("Missing install target");
      installResult = await invokeCommand("game_install", { target: gd.dir });
    }
  } catch (e) {
    failed = true;
    const ce = asCmdError(e);
    if (ce && ce.kind === "cancelled") {
      gdClose();
      return;
    }
    cancelGdProgressRaf();
    resetGdCancelBtn();
    gd.unlisten = runUnlisten(gd.unlisten);
    gdStage("err");
    $("gd-err-msg").textContent = errText(e);
    $("btn-gd-retry").classList.toggle("hidden", gd.mode === "move");
    return;
  } finally {
    cancelGdProgressRaf();
    releaseBusy(busy);
    if (!failed) {
      gdClose();
    }
  }

  if (gd.mode === "move" && moveResult) {
    gdAdoptDir(gd.origin, moveResult.dir);
    void doCheck();
    if (moveResult.leftover) {
      gdNotice(
        t("mv.title"),
        t("mv.leftover", { dir: moveResult.dir, old: moveResult.leftover }),
      );
    }
    return;
  }

  if (gd.mode === "repair" && installResult) {
    for (const p of gd.restore) {
      state.missingGameFiles.delete(p);
    }
    renderPrimary();
    const notice =
      installResult.written > 0
        ? t("gv.repaired", { n: installResult.written })
        : gd.keep.length
          ? t("gv.keptOnly", { n: gd.keep.length })
          : t("gv.repaired", { n: 0 });
    const phx = gd.thenPhoenix?.length ? gd.thenPhoenix : null;
    gd.thenPhoenix = null;
    const fromGv = currentView() === "gv";
    if (fromGv) {
      showView("main");
      $("view-main").classList.add("revealed");
    }
    if (phx) {
      state.pendingNotice = notice;
      void doApply({ restore: phx });
    } else if (fromGv) {
      state.pendingNotice = notice;
      void doCheck();
    } else if (installResult.written > 0) {
      setStatus(t("status.gvOk"), "ok", notice);
    } else if (gd.keep.length) {
      setStatus(t("status.yourFiles"), "ok", notice);
    } else {
      setStatus(t("status.gvOk"), "ok", notice);
    }
    return;
  }

  state.missingGameFiles.clear();
  if (gd.dir) gdAdoptDir(gd.origin, gd.dir);
  showView("main");
  $("view-main").classList.add("revealed");
  void doCheck();
}

export function startGameRepair(
  v: Pick<GameVerifyView, "files">,
  restore: Array<string>,
  keep: Array<string>,
  thenPhoenix?: Array<string> | null,
): void {
  gd.mode = "repair";
  gd.origin = null;
  gd.restore = restore;
  gd.keep = keep;
  gd.thenPhoenix = thenPhoenix || null;
  const byPath = new Map<string, FileStateView>();
  for (const f of v.files) byPath.set(f.path, f);
  const keys = new Map<string, number>();
  for (const p of restore) {
    const f = byPath.get(p);
    if (f && f.wireKey) keys.set(f.wireKey, f.wire);
  }
  let bytes = 0;
  for (const b of keys.values()) bytes += b;
  gd.bytes = bytes;
  $("gd-title").textContent = t("gd.repairTitle");
  $("gd-modal").classList.remove("hidden");
  void gdRun();
}
