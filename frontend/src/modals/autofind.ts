import type { AutofindTarget, CandidateView } from "../types";
import { doCheck } from "../actions/check";
import { $, runUnlisten, setMsgPlate, setStage, showView } from "../dom";
import { t } from "../i18n/index";
import { state } from "../state";
import { errText, invokeCommand, listenEvent } from "../tauri";
import { setIdleStatus } from "../views/main_status";

const AF_STAGES = ["af-warn", "af-run", "af-results"] as const;

let afSeq = 0;

export function setSetupMsg(text: string | null): void {
  setMsgPlate("setup-msg", text);
}

export function afStage(stage: "warn" | "run" | "results"): void {
  setStage(AF_STAGES, "af-" + stage);
}

export function openAutofind(target: AutofindTarget): void {
  state.afTarget = target;
  afStage("warn");
  $("af-modal").classList.remove("hidden");
}

export function closeAutofind(): void {
  $("af-modal").classList.add("hidden");
  state.afUnlisten = runUnlisten(state.afUnlisten);
}

export async function adoptGameDir(path: string): Promise<void> {
  try {
    await invokeCommand("set_game_dir", { path });
  } catch (e) {
    if (!$("af-modal").classList.contains("hidden")) {
      setMsgPlate("af-msg", errText(e));
    } else {
      setSetupMsg(errText(e));
    }
    return;
  }
  setSetupMsg(null);
  closeAutofind();
  state.gameDamaged = 0;
  showView("main");
  setIdleStatus();
  void doCheck();
}

export async function setupBrowse(): Promise<void> {
  try {
    const dir = await invokeCommand("browse_folder", { title: t("dlg.pickGame") });
    if (dir) void adoptGameDir(dir);
  } catch (e) {
    setSetupMsg(errText(e));
  }
}

export function renderCandidates(found: Array<CandidateView>): void {
  const ul = $("cands");
  ul.replaceChildren();
  $("cands-empty").classList.toggle("hidden", found.length > 0);
  for (const c of found) {
    const li = document.createElement("li");
    const info = document.createElement("div");
    info.className = "cand-info";
    const p = document.createElement("div");
    p.className = "cand-path";
    p.textContent = c.path;
    p.title = c.path;
    const v = document.createElement("div");
    v.className = "cand-build";
    v.textContent = t("setup.build", { v: c.clientVersion || "?" });
    if (!c.usable) {
      v.textContent += " · " + t("af.badPath");
      v.classList.add("bad");
    }
    info.append(p, v);
    const use = document.createElement("button");
    use.className = "btn ghost inline";
    use.textContent = t("setup.use");
    use.disabled = !c.usable;
    use.addEventListener("click", () => {
      if (state.afTarget === "settings") {
        $<HTMLInputElement>("in-game").value = c.path;
        closeAutofind();
      } else {
        void adoptGameDir(c.path);
      }
    });
    li.append(info, use);
    ul.append(li);
  }
}

export async function runAutofind(): Promise<void> {
  if (state.afBusy) {
    afStage("run");
    $("af-count").textContent = t("af.scanning");
    return;
  }
  state.afBusy = true;
  const seq = ++afSeq;
  afStage("run");
  $("af-count").textContent = t("af.scanning");
  $("af-current").textContent = "";
  state.afUnlisten = runUnlisten(state.afUnlisten);

  let found: Array<CandidateView> | null = null;
  let err: unknown = null;
  try {
    state.afUnlisten = await listenEvent("autofind-progress", (ev) => {
      const p = ev.payload;
      $("af-count").textContent = t("af.scanned", { n: p.scanned });
      $("af-current").textContent = p.current;
    });
    found = await invokeCommand("autofind_start");
  } catch (e) {
    err = e;
  } finally {
    state.afBusy = false;
    state.afUnlisten = runUnlisten(state.afUnlisten);
  }

  if ($("af-modal").classList.contains("hidden")) return;
  if (seq !== afSeq) return;
  renderCandidates(found ?? []);
  setMsgPlate("af-msg", err ? errText(err) : null);
  if (err) {
    $("cands-empty").classList.add("hidden");
  }
  afStage("results");
}

export function cancelAutofind(): void {
  invokeCommand("autofind_cancel").catch(() => {});
}
