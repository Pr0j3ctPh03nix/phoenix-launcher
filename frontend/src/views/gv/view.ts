import type {
  CheckView,
  FileStateView,
  GameVerifyView,
  GvFileEntry,
  GvFlatItem,
  GvMode,
  GvNode,
  GvPageKind,
  ViewName,
} from "../../types";
import type { I18nKey } from "../../i18n/index";
import {
  $,
  createSvg,
  createSvgEl,
  currentView,
  fmtAge,
  fmtBytes,
  setMsgPlate,
  showView,
} from "../../dom";
import { t, tDynamic } from "../../i18n/index";
import { gv, state } from "../../state";
import {
  GV_STATE_KEY,
  gvBuild,
  gvCompute,
  gvDefaultPage,
  gvEachLeaf,
  gvFlatten,
  gvPageCounts,
  gvPagesPresent,
  gvRestorable,
  gvTally,
  singleVisibleChild,
} from "./tree";

const GV_OPEN_ALL_UNDER = 40;

const GV_HEAD_KEY: Record<GvMode, I18nKey> = {
  update: "head.update",
  yours: "head.yours",
  verify: "head.files",
};

export const GV_ICON_FAMILY: Record<string, string> = {
  vpk: "pak",
  pak: "pak",
  bin: "pak",
  zip: "pak",
  gcf: "pak",
  phxb: "pak",
  cfg: "txt",
  txt: "txt",
  res: "txt",
  vdf: "txt",
  json: "txt",
  lst: "txt",
  ini: "txt",
  log: "txt",
  inf: "txt",
  md: "txt",
  xml: "txt",
  kv3: "txt",
  vcfg: "txt",
  dll: "bin",
  exe: "bin",
  so: "bin",
  asi: "bin",
  sys: "bin",
  dylib: "bin",
  png: "img",
  jpg: "img",
  jpeg: "img",
  tga: "img",
  dds: "img",
  bmp: "img",
  ico: "img",
  svg: "img",
  vtex: "img",
  vtex_c: "img",
};

export function gvIconRef(path: string): string {
  const base = path.slice(path.lastIndexOf("/") + 1);
  const dot = base.lastIndexOf(".");
  const fam = dot > 0 ? GV_ICON_FAMILY[base.slice(dot + 1).toLowerCase()] : null;
  return fam ? "#ic-file-" + fam : "#ic-file";
}

export function gvRowEl(): HTMLDivElement {
  const el = document.createElement("div");
  el.className = "gv-row";
  el.tabIndex = -1;

  const twist = document.createElement("span");
  twist.className = "gv-twist";
  const twistSvg = createSvg(undefined, "0 0 12 12", false);
  twistSvg.append(createSvgEl("polyline", { points: "4,2 8,6 4,10" }));
  twist.append(twistSvg);

  const box = document.createElement("span");
  box.className = "gv-box";

  const ic = createSvg("gv-ic");
  ic.append(createSvgEl("use", { href: "#ic-file" }));

  const name = document.createElement("span");
  name.className = "gv-name";

  const badge = document.createElement("span");
  badge.className = "gv-badge hidden";

  const meta = document.createElement("span");
  meta.className = "gv-meta";

  el.append(twist, box, ic, name, badge, meta);
  return el;
}

function dirCheckState(sel: number, vis: number): { boxState: string; ariaChecked: string } {
  if (sel === 0) return { boxState: "off", ariaChecked: "false" };
  if (sel === vis) return { boxState: "on", ariaChecked: "true" };
  return { boxState: "part", ariaChecked: "mixed" };
}

export function gvEvidence(f: GvFileEntry): string {
  if (f.state === "extraDir") {
    return t("gv.nFiles", { n: f.files }) + " · " + fmtBytes(f.localSize);
  }
  if (f.state === "extra") {
    return fmtBytes(f.localSize) + " · " + fmtAge(f.mtime);
  }
  if (f.state === "missing") return fmtBytes(f.size);
  const size =
    f.size && f.localSize != null && f.localSize !== f.size
      ? t("gv.sizeOf", { have: fmtBytes(f.localSize), want: fmtBytes(f.size) })
      : fmtBytes(f.localSize);
  const age = fmtAge(f.mtime);
  return age ? size + " · " + age : size;
}

export function gvFill(el: HTMLDivElement, item: GvFlatItem, idx: number): void {
  el.dataset.i = String(idx);
  el.tabIndex = idx === gv.cursor ? 0 : -1;
  el.style.setProperty("--d", String(item.depth));
  const twist = el.children[0] as HTMLSpanElement;
  const box = el.children[1] as HTMLSpanElement;
  const ic = el.children[2] as SVGSVGElement;
  const name = el.children[3] as HTMLSpanElement;
  const badge = el.children[4] as HTMLSpanElement;
  const meta = el.children[5] as HTMLSpanElement;
  const use = ic.firstElementChild as SVGUseElement;

  if (item.node) {
    const n = item.node;
    const a = n.agg;
    const open = Boolean(n.open) || Boolean(gv.filter);
    el.classList.add("dir");
    el.classList.toggle("open", open);
    el.classList.remove("doomed");
    twist.classList.remove("leaf");
    twist.classList.remove("hidden");
    use.setAttribute("href", open ? "#ic-folder-open" : "#ic-folder");

    const label = item.label || n.name;
    const cut = label.lastIndexOf("/");
    name.textContent = "";
    if (cut >= 0) {
      const lead = document.createElement("span");
      lead.className = "gv-lead";
      lead.textContent = label.slice(0, cut + 1);
      name.append(lead, label.slice(cut + 1));
    } else {
      name.textContent = label;
    }

    const { boxState, ariaChecked } = dirCheckState(a.sel, a.vis);
    box.className = "gv-box";
    box.dataset.s = boxState;
    el.setAttribute("role", "checkbox");
    el.setAttribute("aria-checked", ariaChecked);
    el.setAttribute("aria-expanded", String(open));
    el.setAttribute("aria-label", label);
    badge.classList.add("hidden");
    meta.className = "gv-count";
    meta.textContent = t("gv.dirCount", { n: a.vis, sel: a.sel });
    return;
  }

  const f = item.file;
  const picked = gv.sel.has(f.path);
  const restorable = gvRestorable(f);
  el.classList.remove("dir", "open");
  el.classList.toggle("doomed", picked && !restorable);
  twist.classList.add("leaf");
  use.setAttribute("href", f.state === "extraDir" ? "#ic-folder-sum" : gvIconRef(f.path));
  name.textContent = f.path.slice(f.path.lastIndexOf("/") + 1);
  box.className = "gv-box" + (restorable ? "" : " del");
  box.dataset.s = picked ? "on" : "off";
  el.setAttribute("role", "checkbox");
  el.setAttribute("aria-checked", String(picked));
  el.removeAttribute("aria-expanded");
  const stateKey = GV_STATE_KEY[f.state] ?? "gv.state.modified";
  el.setAttribute("aria-label", f.path + ", " + t(stateKey));
  badge.className = "gv-badge phx" + (f.owner === "phoenix" ? "" : " hidden");
  badge.textContent = "PHOENIX";

  meta.className = "gv-meta";
  meta.textContent = "";
  const st = document.createElement("span");
  st.className = "gv-state " + f.state;
  st.textContent = t(stateKey);
  meta.append(st);
  if (f.updateAvailable) {
    const up = document.createElement("span");
    up.className = "gv-upd";
    up.textContent = t("gv.state.update");
    meta.append(up);
  }
  const ev = document.createElement("span");
  ev.className = "gv-evidence";
  ev.textContent = gvEvidence(f);
  meta.append(ev);
}

export function renderGv(): void {
  const area = $("gv-area");
  const list = $("gv-list");
  const h = gv.rowH;
  list.style.height = gv.flat.length * h + "px";
  const empty = gv.flat.length === 0;
  $("gv-empty").classList.toggle("hidden", !empty);
  let emptyText = "";
  if (empty) {
    emptyText = gv.data?.files.length ? t("gv.emptyFiltered") : t("gv.emptyAll");
  }
  $("gv-empty").textContent = emptyText;

  const first = Math.max(0, Math.floor(area.scrollTop / h) - 6);
  const last = Math.min(gv.flat.length, Math.ceil((area.scrollTop + area.clientHeight) / h) + 6);
  const need = Math.max(0, last - first);
  while (gv.pool.length < need) {
    const el = gvRowEl();
    list.append(el);
    gv.pool.push(el);
  }
  for (let i = 0; i < gv.pool.length; i++) {
    const el = gv.pool[i];
    const idx = first + i;
    if (i >= need || idx >= gv.flat.length) {
      el.classList.add("hidden");
      continue;
    }
    el.classList.remove("hidden");
    el.style.top = idx * h + "px";
    gvFill(el, gv.flat[idx], idx);
  }
}

export function renderGvLegend(): void {
  let text = "";
  if (gv.page === "extra") {
    text = t("gv.legendExtras");
  } else if (gv.page) {
    text = t(gv.mode === "update" ? "gv.legendUpdate" : "gv.legendRestore");
  }
  const el = $("gv-legend");
  el.replaceChildren();
  for (const [j, chunk] of text.split("**").entries()) {
    if (j % 2 === 1) {
      const b = document.createElement("b");
      b.textContent = chunk;
      el.append(b);
    } else if (chunk) {
      el.append(chunk);
    }
  }
}

export function gvMsg(extra?: string): void {
  const text = [gv.warn, extra].filter(Boolean).join(" · ");
  setMsgPlate("gv-msg", text || null);
}

export function gvWorking(text: string | null): void {
  gv.working = Boolean(text);
  $("gv-work-text").textContent = text || "";
  $("gv-work").classList.toggle("hidden", !gv.working);
  $("gv-total").classList.toggle("hidden", gv.working);
  renderGvFooter();
}

export function renderGvFooter(): void {
  const tally = gvTally();
  const restoreBtn = $<HTMLButtonElement>("btn-gv-restore");
  const delBtn = $<HTMLButtonElement>("btn-gv-delete");
  const update = gv.mode === "update";
  const canRestore = update || tally.restore > 0 || tally.keep.length > 0;
  restoreBtn.classList.toggle("hidden", !canRestore);
  if (update) {
    restoreBtn.textContent = t("gv.done");
  } else if (tally.restore > 0) {
    restoreBtn.textContent = t("gv.restoreN", { n: tally.restore });
  } else {
    restoreBtn.textContent = t("gv.keepN", { n: tally.keep.length });
  }
  restoreBtn.disabled = state.busy || gv.working;
  restoreBtn.classList.toggle(
    "danger",
    !update && Boolean(gv.data?.foreignBuild) && tally.restore > 0,
  );

  const canDelete = tally.del.length > 0 && !gv.data?.phoenixUnknown;
  delBtn.classList.toggle("hidden", !canDelete);
  delBtn.textContent = t("gv.deleteN", { n: tally.del.length });
  delBtn.disabled = state.busy || gv.working;

  const parts: Array<string> = [];
  if (update) {
    parts.push(t("gv.totalOverwrite", { n: tally.restore }));
    if (tally.keep.length) parts.push(t("gv.totalKeep", { n: tally.keep.length }));
  } else {
    if (tally.restore) {
      parts.push(t("gv.totalRestore", { n: tally.restore, size: fmtBytes(tally.bytes) }));
    }
    if (tally.keep.length) parts.push(t("gv.totalKeep", { n: tally.keep.length }));
    if (tally.del.length) parts.push(t("gv.totalDelete", { n: tally.del.length }));
  }

  let totalText = "";
  if (parts.length) {
    totalText = parts.join(" · ");
  } else if (gv.flat.length) {
    totalText = gv.page === "extra" ? t("gv.hintPickExtras") : t("gv.hintPick");
  }
  $("gv-total").textContent = totalText;
}

export function syncGvTabs(): void {
  const counts = gvPageCounts();
  for (const b of $("gv-tabs").querySelectorAll<HTMLButtonElement>(".tab")) {
    const kind = b.dataset.kind as GvPageKind | undefined;
    const on = kind === gv.page;
    b.classList.toggle("active", on);
    b.setAttribute("aria-selected", String(on));
    const num = b.querySelector(".tab-n");
    if (num) num.textContent = String((kind ? counts[kind] : 0) ?? 0);
  }
}

export function renderGvTabs(): void {
  const box = $("gv-tabs");
  box.replaceChildren();
  for (const k of gvPagesPresent()) {
    const b = document.createElement("button");
    b.className = "tab";
    b.dataset.kind = k;
    b.setAttribute("role", "tab");
    const dot = document.createElement("span");
    dot.className = "tab-dot";
    const num = document.createElement("span");
    num.className = "tab-n";
    b.append(dot, tDynamic("gv.page." + k), num);
    box.append(b);
  }
  box.classList.toggle("hidden", box.children.length === 0);
  syncGvTabs();
}

export function gvRebuild(): void {
  if (!gv.root) return;
  gvCompute(gv.root);
  gv.flat = [];
  gvFlatten(gv.root, 0, gv.flat);
  gv.cursor = Math.max(0, Math.min(gv.cursor, gv.flat.length - 1));
  syncGvTabs();
  renderGv();
  renderGvLegend();
  renderGvFooter();
}

export function gvToggleNode(n: GvNode): void {
  const on = n.agg.sel < n.agg.vis;
  gvEachLeaf(n, (f) => {
    if (on) gv.sel.add(f.path);
    else gv.sel.delete(f.path);
  });
  gvRebuild();
}

export function gvToggleFile(path: string): void {
  if (gv.sel.has(path)) gv.sel.delete(path);
  else gv.sel.add(path);
  gvRebuild();
}

export function gvToggleItem(item: GvFlatItem): void {
  if (item.node) gvToggleNode(item.node);
  else gvToggleFile(item.file.path);
}

export function gvAutoOpen(): void {
  if (!gv.root) return;
  if (gv.root.agg.vis <= GV_OPEN_ALL_UNDER) {
    const openAll = (n: GvNode): void => {
      for (const k of n.kids.values()) {
        k.open = true;
        openAll(k);
      }
    };
    openAll(gv.root);
    return;
  }
  let n = gv.root;
  for (;;) {
    const only = singleVisibleChild(n);
    if (!only) break;
    only.open = true;
    n = only;
  }
}

export function gvGoPage(k: GvPageKind | undefined): void {
  if (gv.working || !k || k === gv.page) return;
  gv.page = k;
  gv.cursor = 0;
  $("gv-area").scrollTop = 0;
  if (!gv.seen.has(k) && gv.root) {
    gv.seen.add(k);
    gvCompute(gv.root);
    gvAutoOpen();
  }
  gvRebuild();
}

export function renderGvChrome(): void {
  const v = gv.data;
  if (!v) return;
  $("gv-head").textContent = t(GV_HEAD_KEY[gv.mode]);
  if (gv.mode === "yours") {
    if (!v.files.length) {
      $("gv-summary").textContent = t("gv.yoursNone");
      return;
    }
    const bits: Array<string> = [t("gv.summaryYours", { n: v.files.length })];
    if (v.kept) bits.push(t("gv.summaryKept", { n: v.kept }));
    const extras = v.files.filter((f) => !gvRestorable(f)).length;
    if (extras) bits.push(t("gv.summaryExtras", { n: extras }));
    $("gv-summary").textContent = bits.join(" · ");
    return;
  }
  if (gv.mode === "update") {
    $("gv-summary").textContent = t("gv.summaryUpdate", {
      n: v.files.filter((f) => f.state === "modified" || f.updateAvailable).length,
      kept: v.files.filter((f) => f.state === "kept").length,
    });
    return;
  }
  const bits: Array<string> = [t("gv.summary", { total: v.total, ok: v.ok })];
  if (v.kept) bits.push(t("gv.summaryKept", { n: v.kept }));
  if (v.skipped) bits.push(t("gv.summarySkipped", { n: v.skipped }));
  $("gv-summary").textContent = bits.join(" · ");
}

export function gvMeasureRow(): void {
  const probe = document.createElement("div");
  probe.className = "gv-row";
  probe.style.visibility = "hidden";
  $("gv-list").append(probe);
  const h = probe.offsetHeight;
  probe.remove();
  if (h > 0) gv.rowH = h;
}

export function gvFocus(i: number): void {
  if (!gv.flat.length) return;
  gv.cursor = Math.max(0, Math.min(gv.flat.length - 1, i));
  const top = gv.cursor * gv.rowH;
  const area = $("gv-area");
  if (top < area.scrollTop) area.scrollTop = top;
  else if (top + gv.rowH > area.scrollTop + area.clientHeight) {
    area.scrollTop = top + gv.rowH - area.clientHeight;
  }
  renderGv();
  $("gv-list").querySelector<HTMLElement>(`.gv-row[data-i="${gv.cursor}"]`)?.focus();
}

export function openFilesView(v: GameVerifyView, origin?: ViewName, mode?: GvMode): void {
  const entries: Array<GvFileEntry> = v.files.map((f) => ({
    ...f,
    lc: f.path.toLowerCase(),
  }));
  gv.data = { ...v, files: entries };
  gv.mode = mode || "verify";
  gv.origin = origin || "main";
  gv.root = gvBuild(entries);
  gv.sel = new Set();
  gv.filter = "";
  gv.cursor = 0;
  gvWorking(null);
  $<HTMLInputElement>("gv-filter").value = "";

  if (gv.mode !== "yours") {
    for (const f of entries) {
      if (gvRestorable(f) && f.state !== "kept") gv.sel.add(f.path);
    }
  }
  gv.page = gvDefaultPage();
  gv.seen = new Set<GvPageKind>(gv.page ? [gv.page] : []);

  renderGvChrome();

  const warn: Array<string> = [];
  if (v.foreignBuild) warn.push(t("gv.warnForeign", { version: v.version }));
  if (v.phoenixUnknown) warn.push(t("gv.warnPhoenix"));
  if (v.extrasTruncated) warn.push(t("gv.warnTruncated"));
  gv.warn = warn.join(" ");
  gvMsg("");

  renderGvTabs();
  gvCompute(gv.root);
  gvAutoOpen();
  showView("gv");
  gvMeasureRow();
  $("gv-area").scrollTop = 0;
  gvRebuild();
}

export function openUpdateMenu(c: CheckView): void {
  const files: Array<FileStateView> = c.files
    .filter((f) => (f.status === "modified" || f.status === "kept") && !f.yours)
    .map((f) => ({
      path: f.dest,
      owner: "phoenix",
      state: f.status,
      size: 0,
      localSize: f.localSize ?? null,
      mtime: f.mtime ?? null,
      updateAvailable: Boolean(f.updateAvailable),
      wireKey: null,
      wire: 0,
      files: 0,
    }));
  openFilesView(
    {
      version: c.version,
      total: c.files.length,
      ok: 0,
      skipped: 0,
      kept: files.filter((f) => f.state === "kept").length,
      files,
      damagedBytes: 0,
      extrasTruncated: false,
      foreignBuild: false,
      phoenixUnknown: false,
    },
    currentView() ?? "main",
    "update",
  );
}
