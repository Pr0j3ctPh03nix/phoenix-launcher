import type { GdOrigin, SettingsSnapshot, SettingsTab } from "../types";
import { $, segValue, setMsgPlate, setSeg, showView } from "../dom";
import { getLang, t, tDynamic } from "../i18n/index";
import { confirmDialog } from "../modals/confirm";
import { state } from "../state";
import { errText, invokeCommand } from "../tauri";
import { onError } from "./main_status";

export const SHOW_ADVANCED = false;

export function applyAnimations(on: boolean): void {
  document.documentElement.classList.toggle("anim-off", !on);
}

export function setSettingsTab(name: SettingsTab): void {
  state.settingsTab = name;
  for (const b of $("settings-tabs").querySelectorAll<HTMLElement>(".tab")) {
    const on = b.dataset.tab === name;
    b.classList.toggle("active", on);
    b.setAttribute("aria-selected", String(on));
  }
  for (const p of $("settings-panels").querySelectorAll<HTMLElement>("[data-panel]")) {
    p.classList.toggle("hidden", p.dataset.panel !== name);
  }
  $("settings-panels").scrollTop = 0;
}

export function setSettingsMsg(text: string | null): void {
  setMsgPlate("settings-msg", text);
}

export function updateTokenPlaceholder(): void {
  const input = $<HTMLInputElement>("in-token");
  if (state.tokenClear) input.placeholder = t("ph.tokenCleared");
  else if (state.hasToken) input.placeholder = t("ph.tokenSaved");
  else input.placeholder = t("ph.tokenEmpty");
}

export function renderLaunchFlags(): void {
  const list = $("flag-list");
  list.replaceChildren();
  $("launch-flags").classList.toggle("hidden", state.launchFlags.length === 0);
  for (const f of state.launchFlags) {
    const row = document.createElement("button");
    row.type = "button";
    row.className = "flag-row" + (f.enabled ? " on" : "");
    row.setAttribute("role", "switch");
    row.setAttribute("aria-checked", String(f.enabled));

    const text = document.createElement("span");
    text.className = "flag-text";
    const name = document.createElement("span");
    name.className = "flag-name";
    const key = "set.flag." + f.id;
    const label = tDynamic(key);
    name.textContent = label === key ? f.args : label;
    const args = document.createElement("span");
    args.className = "flag-args";
    args.textContent = f.args;
    text.append(name, args);

    const sw = document.createElement("span");
    sw.className = "switch" + (f.enabled ? " on" : "");
    sw.setAttribute("aria-hidden", "true");

    row.addEventListener("click", () => {
      f.enabled = !f.enabled;
      row.classList.toggle("on", f.enabled);
      sw.classList.toggle("on", f.enabled);
      row.setAttribute("aria-checked", String(f.enabled));
    });

    row.append(text, sw);
    list.append(row);
  }
}

export function settingsSnapshot(): SettingsSnapshot {
  return {
    repo: $<HTMLInputElement>("in-repo").value,
    game: $<HTMLInputElement>("in-game").value,
    launch: $<HTMLInputElement>("in-launch").value,
    renderer: segValue($("seg-renderer")) ?? "",
    flags: state.launchFlags.map((f): [string, boolean] => [f.id, f.enabled]),
    token: $<HTMLInputElement>("in-token").value,
    clear: state.tokenClear,
  };
}

export function snapshotsEqual(a: SettingsSnapshot, b: SettingsSnapshot): boolean {
  if (
    a.repo !== b.repo ||
    a.game !== b.game ||
    a.launch !== b.launch ||
    a.renderer !== b.renderer ||
    a.token !== b.token ||
    a.clear !== b.clear ||
    a.flags.length !== b.flags.length
  ) {
    return false;
  }
  for (let i = 0; i < a.flags.length; i++) {
    if (a.flags[i][0] !== b.flags[i][0] || a.flags[i][1] !== b.flags[i][1]) {
      return false;
    }
  }
  return true;
}

export async function openSettings(): Promise<void> {
  let s;
  try {
    s = await invokeCommand("get_settings");
  } catch (e) {
    onError(e);
    return;
  }
  $<HTMLInputElement>("in-repo").value = s.sourceRepo || "";
  $<HTMLInputElement>("in-game").value = s.gameDir || "";
  $<HTMLInputElement>("in-token").value = "";
  $<HTMLInputElement>("in-launch").value = s.launchExtra || "";
  state.hasToken = s.hasToken;
  state.tokenClear = false;
  state.renderer = s.renderer || "dx11";
  state.launchFlags = (s.launchFlags || []).map((f) => ({ ...f }));
  renderLaunchFlags();
  updateTokenPlaceholder();
  $("btn-token-clear").classList.toggle("hidden", !state.hasToken);
  setSeg($("seg-renderer"), state.renderer);
  setSeg($("seg-lang"), getLang());
  setSeg($("seg-anim"), s.animations === false ? "off" : "on");
  const adv = $<HTMLDetailsElement>("advanced");
  adv.classList.toggle("hidden", !SHOW_ADVANCED);
  adv.open = false;
  setSettingsTab(state.settingsTab);
  setSettingsMsg(null);
  state.settingsLoaded = { repo: s.sourceRepo || "", game: s.gameDir || "" };
  state.settingsSnap = settingsSnapshot();
  showView("settings");
}

export async function maybeCloseSettings(): Promise<boolean> {
  if (state.settingsSnap !== null && !snapshotsEqual(settingsSnapshot(), state.settingsSnap)) {
    const ok = await confirmDialog({
      title: t("cf.discardTitle"),
      text: t("cf.discardSettingsText"),
      confirm: t("cf.discardConfirm"),
    });
    if (!ok) return false;
  }
  state.tokenClear = false;
  state.settingsSnap = null;
  showView("main");
  return true;
}

export async function browseInto(input: HTMLInputElement): Promise<void> {
  try {
    const dir = await invokeCommand("browse_folder", {
      title: t("dlg.pickGame"),
      start: input.value,
    });
    if (dir) input.value = dir;
  } catch (e) {
    setSettingsMsg(errText(e));
  }
}

export function gdAdoptDir(origin: GdOrigin, dir: string): void {
  if (origin !== "settings") return;
  $<HTMLInputElement>("in-game").value = dir;
  if (state.settingsLoaded) state.settingsLoaded.game = dir;
  if (state.settingsSnap !== null) {
    state.settingsSnap.game = dir;
  }
}
