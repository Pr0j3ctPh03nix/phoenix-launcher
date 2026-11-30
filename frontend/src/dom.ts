import type { UnlistenFn, ViewName } from "./types";
import { t } from "./i18n/index";

export const GB = 1024 * 1024 * 1024;
export const SVG_NS = "http://www.w3.org/2000/svg";

export const VIEWS: ReadonlyArray<ViewName> = [
  "main",
  "setup",
  "settings",
  "options",
  "autoexec",
  "whatsnew",
  "gv",
  "sources",
];

export function $<T extends HTMLElement = HTMLElement>(id: string): T {
  const el = document.getElementById(id);
  if (!el) throw new Error(`Missing element #${id}`);
  return el as T;
}

export function createSvgEl<K extends keyof SVGElementTagNameMap>(
  tag: K,
  attrs?: Record<string, string>,
): SVGElementTagNameMap[K] {
  const el = document.createElementNS(SVG_NS, tag);
  if (attrs) {
    for (const [k, v] of Object.entries(attrs)) {
      el.setAttribute(k, v);
    }
  }
  return el;
}

export function createSvg(cls?: string, viewBox?: string, ariaHidden = true): SVGSVGElement {
  const attrs: Record<string, string> = {};
  if (cls) attrs.class = cls;
  if (viewBox) attrs.viewBox = viewBox;
  if (ariaHidden) attrs["aria-hidden"] = "true";
  return createSvgEl("svg", attrs);
}

export function escHtml(s: string): string {
  return s
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

export function fmtBytes(n: number | null | undefined): string {
  if (n == null) return "";
  const units = ["B", "KB", "MB", "GB"] as const;
  let value = n;
  let i = 0;
  while (value >= 1024 && i < units.length - 1) {
    value /= 1024;
    i++;
  }
  let formatted: string;
  if (i === 0) formatted = String(value);
  else if (value < 10) formatted = value.toFixed(1);
  else formatted = value.toFixed(0);
  return `${formatted} ${units[i]}`;
}

export function fmtDuration(sec: number): string {
  const m = Math.round(sec / 60);
  if (m >= 60) return t("time.hm", { h: Math.floor(m / 60), m: m % 60 });
  if (m >= 1) return t("time.m", { m });
  return t("time.s", { s: Math.max(1, Math.round(sec)) });
}

export function fmtSpeed(bps: number): string {
  const mb = bps / (1024 * 1024);
  if (mb >= 1) return t("unit.mbs", { v: mb.toFixed(1) });
  return t("unit.kbs", { v: bps > 0 ? Math.max(1, Math.round(bps / 1024)) : 0 });
}

export function fmtAge(mtime: number | null | undefined): string {
  if (!mtime) return "";
  const days = Math.floor((Date.now() / 1000 - mtime) / 86400);
  if (days < 1) return t("gv.age.today");
  if (days < 30) return t("gv.age.d", { n: days });
  if (days < 365) return t("gv.age.mo", { n: Math.floor(days / 30) });
  return t("gv.age.y", { n: Math.floor(days / 365) });
}

export function bareVer(s: string): string {
  return String(s).replace(/^v/i, "");
}

export function sameVer(a: string | null | undefined, b: string | null | undefined): boolean {
  return Boolean(a && b && bareVer(a) === bareVer(b));
}

export function showView(name: ViewName): void {
  for (const v of VIEWS) {
    $("view-" + v).classList.toggle("hidden", v !== name);
  }
}

export function currentView(): ViewName | undefined {
  return VIEWS.find((v) => !$("view-" + v).classList.contains("hidden"));
}

export function rtlPath(s: string): string {
  return s ? `\u200E${s}\u200E` : "";
}

export function openModal(): HTMLElement | null {
  const modals = document.querySelectorAll<HTMLElement>(".modal:not(.hidden)");
  return modals.length ? modals[modals.length - 1] : null;
}

export function syncModalLayer(): void {
  const all = document.querySelectorAll<HTMLElement>(".modal");
  const openModals: Array<HTMLElement> = [];
  for (const m of all) {
    if (!m.classList.contains("hidden")) openModals.push(m);
    else m.inert = false;
  }
  const modal = openModals.length ? openModals[openModals.length - 1] : null;
  const stage = document.querySelector<HTMLElement>(".stage");
  if (stage) stage.inert = modal !== null;
  for (const m of openModals) {
    m.inert = m !== modal;
  }
  if (!modal) return;
  const card = modal.querySelector<HTMLElement>(".modal-card");
  if (card && !card.contains(document.activeElement)) {
    const buttons = card.querySelectorAll<HTMLElement>("button:not(.hidden):not(:disabled)");
    let focusTarget: HTMLElement = card;
    for (const btn of buttons) {
      if (btn.closest(".hidden") === null) {
        focusTarget = btn;
        break;
      }
    }
    focusTarget.focus();
  }
}

export function setMsgPlate(id: string, text: string | null | undefined): void {
  const m = $(id);
  if (text) {
    m.textContent = text;
    m.hidden = false;
  } else {
    m.textContent = "";
    m.hidden = true;
  }
}

export function setStage(ids: ReadonlyArray<string>, activeId: string): void {
  for (const id of ids) {
    $(id).classList.toggle("hidden", id !== activeId);
  }
}

export function setSeg(seg: HTMLElement, value: string): void {
  for (const b of seg.querySelectorAll<HTMLElement>(".seg-btn")) {
    b.classList.toggle("active", b.dataset.value === value);
  }
}

export function segValue(seg: HTMLElement): string | undefined {
  return seg.querySelector<HTMLElement>(".seg-btn.active")?.dataset.value;
}

export function wireSeg(seg: HTMLElement, onPick?: (value: string) => void): void {
  seg.addEventListener("click", (e) => {
    if (!(e.target instanceof Element)) return;
    const b = e.target.closest<HTMLElement>(".seg-btn");
    if (!b || b.dataset.value == null) return;
    setSeg(seg, b.dataset.value);
    onPick?.(b.dataset.value);
  });
}

export function runUnlisten(fn: UnlistenFn | null): null {
  if (fn) fn();
  return null;
}
