import type { SourceRowView, SourcesView } from "../types";
import { $, fmtSpeed } from "../dom";
import { t } from "../i18n/index";
import { state } from "../state";
import { invokeCommand } from "../tauri";

interface SourceMeta {
  text: string;
  cls: string;
}

export function srcAge(unixSeconds: number): string {
  const mins = Math.max(0, Math.round(Date.now() / 1000 - unixSeconds) / 60);
  if (mins < 1) return t("src.ageNow");
  if (mins < 60) return t("src.ageMin", { n: Math.round(mins) });
  if (mins < 60 * 24) return t("src.ageHour", { n: Math.round(mins / 60) });
  return t("src.ageDay", { n: Math.round(mins / 60 / 24) });
}

export function srcMeta(r: SourceRowView): SourceMeta {
  if (r.measuring) return { text: t("src.measuring"), cls: "" };
  if (r.measuredAt == null) return { text: t("src.untested"), cls: "" };
  if (!r.healthy) {
    const why = t("src.unusable");
    return { text: r.error ? `${why} · ${r.error}` : why, cls: "bad" };
  }
  const bits: Array<string> = [r.bytesPerSec ? fmtSpeed(r.bytesPerSec) : "—"];
  if (r.latencyMs != null) bits.push(`${r.latencyMs} ms`);
  if (r.tag) bits.push(r.tag);
  if (!r.rangeOk) bits.push(t("src.noResume"));
  bits.push(srcAge(r.measuredAt));
  return { text: bits.join(" · "), cls: r.rangeOk ? "good" : "" };
}

export function srcName(r: SourceRowView): string {
  if (r.builtin) return t("src.github");
  return r.name || t("src.mirror");
}

export function srcDown(r: SourceRowView): boolean {
  return r.failed || (r.measuredAt != null && !r.healthy);
}

export function srcLineState(r: SourceRowView, rows: Array<SourceRowView>): SourceMeta | null {
  if (r.measuring) return { text: t("src.measuring"), cls: "warn" };
  if (rows.every(srcDown)) return { text: t("src.allDown"), cls: "bad" };
  if (srcDown(r)) return { text: r.failed ? t("src.failed") : t("src.unusable"), cls: "bad" };
  if (r.measuredAt == null) return { text: t("src.untested"), cls: "" };
  const down = rows.filter(srcDown).length;
  return down ? { text: t("src.nDown", { n: down }), cls: "" } : null;
}

export function renderSourceLine(v: SourcesView): void {
  const rows = v.sources || [];
  const r = rows.find((s) => s.active) || rows[0];
  if (!r) return;
  $("src-line").classList.remove("hidden");
  $("src-line-name").textContent = srcName(r);
  const bits: Array<string> = [];
  if (r.healthy && r.bytesPerSec) bits.push(fmtSpeed(r.bytesPerSec));
  const lineState = srcLineState(r, rows);
  if (lineState) bits.push(lineState.text);
  const meta = $("src-line-meta");
  meta.textContent = bits.join(" · ");
  meta.className = "src-line-meta" + (lineState && lineState.cls ? " " + lineState.cls : "");
}

export function renderSourceList(v: SourcesView): void {
  const list = $("src-list");
  list.replaceChildren();
  for (const r of v.sources || []) {
    const row = document.createElement("div");
    row.className = "src-row" + (r.active ? " current" : "");

    const text = document.createElement("div");
    text.className = "src-text";
    const name = document.createElement("span");
    name.className = "src-name";
    name.textContent = srcName(r);
    const info =
      r.failed && !r.measuring ? { text: t("src.failed"), cls: "bad" } : srcMeta(r);
    const meta = document.createElement("span");
    meta.className = "src-meta" + (info.cls ? " " + info.cls : "");
    meta.textContent = info.text;
    text.append(name, meta);
    row.append(text);

    if (r.active) {
      const tag = document.createElement("span");
      tag.className = "tag current";
      tag.textContent = t("src.inUse");
      row.append(tag);
    }
    list.append(row);
  }
  $("src-note").textContent = v.refreshError
    ? `${t("src.refreshFailed")} · ${v.refreshError}`
    : t("src.auto");
  $("src-note").classList.toggle("bad", Boolean(v.refreshError));
}

export function renderSources(v: SourcesView): void {
  renderSourceLine(v);
  renderSourceList(v);
}

export async function refreshSources(): Promise<void> {
  try {
    state.sourcesView = await invokeCommand("download_sources");
    renderSources(state.sourcesView);
  } catch {
  }
}
