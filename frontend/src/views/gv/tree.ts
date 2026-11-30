import type {
  FileStateView,
  GvAgg,
  GvFileEntry,
  GvFlatItem,
  GvNode,
  GvPageKind,
  GvTally,
} from "../../types";
import type { I18nKey } from "../../i18n/index";
import { gv } from "../../state";

export const GV_KINDS: ReadonlyArray<GvPageKind> = [
  "missing",
  "unreadable",
  "modified",
  "kept",
  "extra",
];

export const GV_STATE_KEY: Record<string, I18nKey> = {
  missing: "gv.state.missing",
  modified: "gv.state.modified",
  unreadable: "gv.state.unreadable",
  kept: "gv.state.kept",
  extra: "gv.state.extra",
  extraDir: "gv.state.extraDir",
};

export function gvKind(f: Pick<FileStateView, "state">): GvPageKind {
  if (f.state === "extraDir" || f.state === "extra") return "extra";
  if (f.state === "missing") return "missing";
  if (f.state === "unreadable") return "unreadable";
  if (f.state === "kept") return "kept";
  return "modified";
}

export function gvRestorable(f: Pick<FileStateView, "owner">): boolean {
  return f.owner !== "extra";
}

function makeDirNode(name: string, path: string, open: boolean): GvNode {
  return {
    name,
    path,
    dir: true,
    kids: new Map(),
    files: [],
    open,
    order: [],
    visFiles: [],
    agg: { vis: 0, sel: 0, extras: 0 },
  };
}

export function gvBuild(files: Array<GvFileEntry>): GvNode {
  const root = makeDirNode("", "", true);
  for (const f of files) {
    const parts = f.path.split("/");
    let n = root;
    for (let i = 0; i < parts.length - 1; i++) {
      const seg = parts[i];
      let k = n.kids.get(seg);
      if (!k) {
        k = makeDirNode(seg, n.path ? n.path + "/" + seg : seg, false);
        n.kids.set(seg, k);
      }
      n = k;
    }
    n.files.push(f);
  }
  gvCompress(root);
  gvSort(root);
  return root;
}

const gvCollator = new Intl.Collator();

export function gvSort(n: GvNode): void {
  n.order = [...n.kids.values()].sort((a, b) => gvCollator.compare(a.name, b.name));
  n.files.sort((a, b) => gvCollator.compare(a.path, b.path));
  for (const k of n.order) gvSort(k);
}

export function gvCompress(n: GvNode): void {
  for (const k of n.kids.values()) gvCompress(k);
  if (n.path && n.kids.size === 1 && n.files.length === 0) {
    const [only] = n.kids.values();
    n.name += "/" + only.name;
    n.path = only.path;
    n.kids = only.kids;
    n.files = only.files;
  }
}

export function gvPass(f: GvFileEntry): boolean {
  if (gvKind(f) !== gv.page) return false;
  if (gv.filter && !f.lc.includes(gv.filter)) return false;
  return true;
}

export function gvCompute(n: GvNode): GvAgg {
  const a: GvAgg = { vis: 0, sel: 0, extras: 0 };
  for (const k of n.kids.values()) {
    const ka = gvCompute(k);
    a.vis += ka.vis;
    a.sel += ka.sel;
    a.extras += ka.extras;
  }
  n.visFiles = n.files.filter(gvPass);
  for (const f of n.visFiles) {
    a.vis++;
    if (gv.sel.has(f.path)) a.sel++;
    if (!gvRestorable(f)) a.extras++;
  }
  n.agg = a;
  return a;
}

export function gvRecomputeSel(n: GvNode): number {
  let sel = 0;
  for (const k of n.order) {
    if (k.agg.vis > 0) sel += gvRecomputeSel(k);
  }
  for (const f of n.visFiles) {
    if (gv.sel.has(f.path)) sel++;
  }
  n.agg.sel = sel;
  return sel;
}

export function singleVisibleChild(node: GvNode): GvNode | null {
  if (node.visFiles.length > 0) return null;
  let only: GvNode | null = null;
  let count = 0;
  for (const c of node.order) {
    if (c.agg.vis > 0) {
      count++;
      if (count === 1) only = c;
      else return null;
    }
  }
  return count === 1 ? only : null;
}

export function gvFlatten(n: GvNode, depth: number, out: Array<GvFlatItem>): void {
  for (const k of n.order) {
    if (k.agg.vis === 0) continue;
    let node = k;
    let label = k.name;
    for (;;) {
      const only = singleVisibleChild(node);
      if (!only) break;
      node = only;
      label += "/" + node.name;
    }
    out.push({ node, label, depth });
    if (node.open || gv.filter) gvFlatten(node, depth + 1, out);
  }
  for (const f of n.visFiles) out.push({ file: f, depth });
}

export function gvEachLeaf(n: GvNode, fn: (f: GvFileEntry) => void): void {
  for (const k of n.order) {
    if (k.agg.vis > 0) gvEachLeaf(k, fn);
  }
  for (const f of n.visFiles) fn(f);
}

export function gvTally(): GvTally {
  const keys = new Map<string, number>();
  let restore = 0;
  const del: Array<string> = [];
  const keep: Array<GvFileEntry> = [];
  if (!gv.data) return { restore, keep, del, bytes: 0 };
  for (const f of gv.data.files) {
    const picked = gv.sel.has(f.path);
    if (!gvRestorable(f)) {
      if (picked) del.push(f.path);
      continue;
    }
    if (picked) {
      restore++;
      if (f.wireKey) keys.set(f.wireKey, f.wire);
    } else if (f.state === "modified" || f.state === "kept") {
      keep.push(f);
    }
  }
  let bytes = 0;
  for (const v of keys.values()) bytes += v;
  return { restore, keep, del, bytes };
}

export function gvPageCounts(): Partial<Record<GvPageKind, number>> {
  const counts: Partial<Record<GvPageKind, number>> = {};
  if (!gv.data) return counts;
  for (const f of gv.data.files) {
    if (gv.filter && !f.lc.includes(gv.filter)) continue;
    const kind = gvKind(f);
    counts[kind] = (counts[kind] ?? 0) + 1;
  }
  return counts;
}

export function gvPagesPresent(): Array<GvPageKind> {
  if (!gv.data) return [];
  const kinds = new Set(gv.data.files.map(gvKind));
  return GV_KINDS.filter((k) => kinds.has(k));
}

export function gvDefaultPage(): GvPageKind | null {
  const pages = gvPagesPresent();
  return pages.find((k) => k !== "extra") ?? pages[0] ?? null;
}
