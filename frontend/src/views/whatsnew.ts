import type { WnPaneState, WnTab } from "../types";
import { $, bareVer, sameVer, showView } from "../dom";
import { t } from "../i18n/index";
import { renderNotes } from "../notes/render";
import { state } from "../state";
import { errText, invokeCommand } from "../tauri";

export const WN: Record<WnTab, WnPaneState> = {
  phoenix: {
    body: "notes-body",
    msg: "wn-msg-phoenix",
    cmd: "release_notes",
    seq: 0,
    loaded: false,
    loadedHere: null,
    atTop: false,
    seed: () =>
      state.lastCheck?.notes
        ? { version: state.lastCheck.version, notes: state.lastCheck.notes }
        : null,
    here: () => {
      const c = state.lastCheck;
      return c?.installed && c.version && (c.local || c.changes === 0) ? c.version : null;
    },
  },
  launcher: {
    body: "wn-launcher-body",
    msg: "wn-msg-launcher",
    cmd: "launcher_notes",
    seq: 0,
    loaded: false,
    loadedHere: null,
    atTop: false,
    seed: () =>
      state.launcherUpdate?.notes
        ? { version: state.launcherUpdate.version, notes: state.launcherUpdate.notes }
        : null,
    here: () => state.launcherVersion || null,
  },
};

export function wnMsg(name: WnTab, text: string): void {
  const m = $(WN[name].msg);
  m.textContent = text || "";
  m.classList.toggle("hidden", !text);
}

export function notesSection(version: string, notes: string, current: boolean): DocumentFragment {
  const frag = document.createDocumentFragment();
  const h = document.createElement("div");
  h.className = "whatsnew-version";
  h.append("v" + bareVer(version));
  if (current) {
    const tag = document.createElement("span");
    tag.className = "tag current";
    tag.textContent = t("wn.current");
    h.append(tag);
  }
  const n = document.createElement("div");
  n.className = "notes";
  n.innerHTML = renderNotes(notes);
  frag.append(h, n);
  return frag;
}

export async function loadWnPane(name: WnTab): Promise<void> {
  const p = WN[name];
  const here = p.here();
  if (p.loaded && p.loadedHere === here) return;
  const seq = ++p.seq;
  const body = $(p.body);
  if (!p.loaded) {
    body.replaceChildren();
    const s = p.seed();
    if (s) body.append(notesSection(s.version, s.notes, sameVer(s.version, here)));
    wnMsg(name, t("wn.loading"));
  }
  try {
    const all = await invokeCommand(p.cmd);
    if (seq !== p.seq) return;
    if (all.length) {
      const currentHere = p.here();
      const frag = document.createDocumentFragment();
      for (const e of all) {
        frag.append(notesSection(e.version, e.notes, sameVer(e.version, currentHere)));
      }
      body.replaceChildren(frag);
      p.loaded = true;
      p.loadedHere = currentHere;
      wnMsg(name, "");
    } else {
      if (p.loaded) {
        body.replaceChildren();
        p.loaded = false;
        p.loadedHere = null;
      }
      wnMsg(name, body.firstChild ? "" : t("wn.none"));
    }
  } catch (e) {
    if (seq === p.seq) wnMsg(name, errText(e));
  }
}

export function setWnTab(name: WnTab): void {
  state.wnTab = name;
  for (const b of $("wn-tabs").querySelectorAll<HTMLElement>(".tab")) {
    const on = b.dataset.wn === name;
    b.classList.toggle("active", on);
    b.setAttribute("aria-selected", String(on));
  }
  for (const p of $("view-whatsnew").querySelectorAll<HTMLElement>("[data-wn-pane]")) {
    const on = p.dataset.wnPane === name;
    p.classList.toggle("hidden", !on);
    if (on && !WN[name].atTop) {
      p.scrollTop = 0;
      WN[name].atTop = true;
    }
  }
  void loadWnPane(name);
}

export function openWhatsNew(): void {
  WN.phoenix.atTop = false;
  WN.launcher.atTop = false;
  showView("whatsnew");
  setWnTab(state.wnTab);
}

export function invalidateWhatsNew(): void {
  WN.phoenix.loaded = false;
  WN.phoenix.loadedHere = null;
  WN.launcher.loaded = false;
  WN.launcher.loadedHere = null;
}
