import type {
  CheckView,
  FileRowElement,
  FilesPayload,
  FileView,
  PrimaryMode,
  StatusKind,
  WireLabel,
} from "../types";
import type { I18nKey, I18nVars } from "../i18n/index";
import { $, bareVer, createSvg, createSvgEl, GB } from "../dom";
import { mlabel, t, tDynamic } from "../i18n/index";
import { renderNotes } from "../notes/render";
import { state } from "../state";
import { asCmdError, errText } from "../tauri";

const FILES_CORE = "__core";
const FILES_YOURS = "__yours";

const FILE_STATUS_RANK: Record<string, number> = {
  ok: 0,
  kept: 1,
  remove: 2,
  install: 3,
  update: 4,
  modified: 5,
};

export const ERR_WORDS: Partial<Record<string, I18nKey>> = {
  network: "status.offline",
  auth: "status.noAccess",
  tooOld: "status.tooOld",
  gameRunning: "status.gameLocked",
};

export const ERR_HINTS: Partial<Record<string, I18nKey>> = {
  network: "err.network",
  auth: "err.auth",
  tooOld: "err.tooOld",
  gameRunning: "err.gameRunning",
};

type StatusParts = [word: string, kind: StatusKind, detail: string | Node];

let idleStatusSuppressed = false;
let luRenderedTag: string | null = null;

export function suppressIdleStatus(): void {
  idleStatusSuppressed = true;
}

export function setStatus(
  word: string,
  kind?: StatusKind,
  detail?: string | Node | null,
): void {
  $("status").dataset.kind = kind || "idle";
  $("status-word").textContent = word;
  const d = $("status-detail");
  if (detail instanceof Node) d.replaceChildren(detail);
  else d.textContent = detail || "";
}

export function detailVer(key: I18nKey, params: I18nVars & { version: string }): DocumentFragment {
  const frag = document.createDocumentFragment();
  const parts = t(key, { ...params, version: "\x00" }).split("\x00");
  parts.forEach((p, i) => {
    if (i) {
      const c = document.createElement("span");
      c.className = "dver";
      c.textContent = params.version;
      frag.append(c);
    }
    if (p) frag.append(p);
  });
  return frag;
}

export function setIdleStatus(): void {
  if (idleStatusSuppressed) return;
  setStatus(t("status.notChecked"), "idle", t("status.checkHint"));
}

export function launcherStatusParts(): StatusParts {
  const lu = state.launcherUpdate;
  if (!lu) return [t("status.launcherUpdate"), "update", ""];
  return [
    t("status.launcherUpdate"),
    "update",
    t("detail.launcherUpdate", { from: lu.current, to: lu.version }),
  ];
}

export function statusFor(v: CheckView): StatusParts {
  if (v.local) {
    const detail =
      v.changes === 0
        ? detailVer("detail.localOk", { version: v.version })
        : detailVer("detail.localChanged", { version: v.version, n: v.changes });
    return [t("status.unverified"), "error", detail];
  }
  if (!v.gamePresent) {
    const detail =
      v.pendingBaseBytes > 0
        ? t("detail.resumeDl", { gb: (v.pendingBaseBytes / GB).toFixed(1) })
        : t("detail.noGame");
    return [t("status.noGame"), "update", detail];
  }
  if (v.changes === 0) {
    if (!v.installed) {
      return [t("status.repair"), "update", detailVer("detail.repair", { version: v.version })];
    }
    if (v.userChanged > 0) {
      return [t("status.yourFiles"), "update", detailVer("detail.okMeta", { version: v.version })];
    }
    return [t("status.upToDate"), "ok", detailVer("detail.okMeta", { version: v.version })];
  }
  const word = v.installed ? t("status.updateAvail") : t("status.notInstalled");
  return [word, "update", detailVer("detail.changes", { version: v.version, n: v.changes })];
}

function primaryLabel(): I18nKey {
  switch (state.primaryMode) {
    case "check":
      return "btn.check";
    case "play":
      return "btn.play";
    case "updateLauncher":
      return "btn.updateLauncher";
    case "manage":
      return "btn.manage";
    case "downloadGame":
      return (state.lastCheck?.pendingBaseBytes ?? 0) > 0 ? "btn.resumeDl" : "btn.downloadGame";
    case "apply": {
      const c = state.lastCheck;
      if (c && c.changes === 0 && !c.installed) return "btn.repair";
      if (c?.installed) return "btn.update";
      return "btn.install";
    }
  }
}

export function renderLauncherUpdate(): void {
  const lu = state.launcherUpdate;
  const show = Boolean(lu && lu.notes);
  $("lu-banner").classList.toggle("hidden", !show);
  if (!show || !lu || !lu.notes) {
    luRenderedTag = null;
    return;
  }
  if (luRenderedTag === lu.tag) return;
  luRenderedTag = lu.tag;
  $("lu-ver").textContent = `${lu.current} → ${lu.version}`;
  $("lu-notes").innerHTML = renderNotes(lu.notes);
}

export function renderPrimary(): void {
  const p = $<HTMLButtonElement>("btn-primary");
  const c = $<HTMLButtonElement>("btn-check");
  if (state.busy) {
    p.textContent = t("status.working");
    p.disabled = true;
    c.disabled = true;
  } else if (
    state.gameRunning &&
    state.primaryMode !== "check" &&
    state.primaryMode !== "updateLauncher"
  ) {
    p.textContent = t("btn.ingame");
    p.disabled = true;
    c.disabled = false;
  } else {
    p.textContent = t(primaryLabel());
    p.disabled = false;
    c.disabled = false;
  }
  p.classList.remove("ghost");
  c.classList.toggle("hidden", state.primaryMode === "check");

  $<HTMLButtonElement>("btn-customize").disabled = state.busy;
  $<HTMLButtonElement>("btn-settings").disabled = state.busy;
  $<HTMLButtonElement>("btn-whatsnew").disabled = state.busy;
  $<HTMLButtonElement>("btn-save").disabled = state.busy;
  $<HTMLButtonElement>("src-line").disabled = state.busy;

  const locked = state.busy || state.gameRunning;
  $<HTMLButtonElement>("btn-verify").disabled = locked;
  $<HTMLButtonElement>("btn-yours").disabled = locked;
  $<HTMLButtonElement>("btn-fresh").disabled = locked;
  $<HTMLButtonElement>("btn-move").disabled = locked;
  $<HTMLButtonElement>("btn-uninstall").disabled = locked || !state.lastCheck?.canUninstall;
  renderLauncherUpdate();
}

export function renderHeadVer(): void {
  const vv = (s: string): string => "v" + bareVer(s);
  const parts: Array<string> = [];
  if (state.launcherVersion) parts.push(t("head.launcherVer", { v: vv(state.launcherVersion) }));
  const c = state.lastCheck;
  if (c?.installed && c.version && (c.local || c.changes === 0)) {
    parts.push(t("head.modVer", { v: vv(c.version) }));
  }
  $("app-ver").textContent = parts.join(" · ");
}

function buildCategoryIcon(option: boolean, catId: string): SVGSVGElement {
  const svg = createSvg("fgroup-ic", "0 0 12 12");
  if (option) {
    svg.append(
      createSvgEl("path", { d: "M6 1.5 10.5 4 6 6.5 1.5 4Z" }),
      createSvgEl("path", { d: "M1.5 6.5 6 9l4.5-2.5" }),
    );
    return svg;
  }
  if (catId === FILES_YOURS) {
    svg.append(createSvgEl("path", { d: "M3.25 1.75h5.5v8.5L6 8.05 3.25 10.25z" }));
    return svg;
  }
  svg.append(
    createSvgEl("circle", { cx: "6", cy: "6", r: "4.5" }),
    createSvgEl("circle", { cx: "6", cy: "6", r: "1.05" }),
  );
  return svg;
}

function filesCountText(v: FilesPayload, yours: number): string {
  if (!v.files.length) return "";
  if (v.changes > 0) return t("files.toChange", { n: v.changes });
  if (yours > 0) return t("files.yours", { n: yours });
  return t("files.allCurrent");
}

interface FileCategoryBucket {
  id: string;
  option: boolean;
  group?: WireLabel;
  variant?: WireLabel;
  files: Array<FileView>;
}

export function renderFiles(v: FilesPayload): void {
  state.filesShown = v;
  const ul = $("files");
  const frag = document.createDocumentFragment();
  state.fileEls.clear();

  const bind = (dest: string, li: FileRowElement): void => {
    const cur = state.fileEls.get(dest);
    if (cur) cur.push(li);
    else state.fileEls.set(dest, [li]);
  };

  const mkRow = (main: HTMLElement, status: string, upd: boolean, cls: string): FileRowElement => {
    const li = document.createElement("li") as FileRowElement;
    li.className = cls;
    const st = document.createElement("span");
    st.className = "fstate " + status;
    st.textContent =
      tDynamic("fstate." + status) + (upd ? " / " + t("fstate.updateAvail") : "");
    const bar = document.createElement("span");
    bar.className = "fbar";
    const fill = document.createElement("span");
    fill.className = "fbar-fill";
    bar.append(fill);
    li._fill = fill;
    li._state = st;
    li.append(main, st, bar);
    frag.append(li);
    return li;
  };

  const cats = new Map<string, FileCategoryBucket>();
  for (const f of v.files) {
    let id: string;
    if (f.groupId) id = f.groupId;
    else if (f.yours) id = FILES_YOURS;
    else id = FILES_CORE;
    let c = cats.get(id);
    if (!c) {
      c = {
        id,
        option: Boolean(f.groupId) && !f.treeGroup,
        group: f.group,
        variant: f.variant,
        files: [],
      };
      cats.set(id, c);
    }
    c.files.push(f);
  }

  for (const c of cats.values()) {
    const open = state.filesOpen.has(c.id);
    const status = c.files.reduce(
      (a, m) => ((FILE_STATUS_RANK[m.status] ?? 0) > (FILE_STATUS_RANK[a] ?? 0) ? m.status : a),
      "ok",
    );
    const name = document.createElement("span");
    name.className = "fgroup";
    const chev = createSvg("fchev", "0 0 12 12");
    chev.append(createSvgEl("path", { d: "M4.5 2 8.5 6l-4 4" }));
    const icon = buildCategoryIcon(c.option, c.id);
    name.append(chev, icon);

    const label = document.createElement("span");
    label.className = "fgroup-name";
    if (c.group) {
      label.textContent = mlabel(c.group) || c.id;
    } else {
      label.textContent = t(c.id === FILES_YOURS ? "files.catYours" : "files.catCore");
    }
    name.append(label);

    if (c.variant) {
      const va = document.createElement("span");
      va.className = "fvariant";
      va.textContent = mlabel(c.variant);
      name.append(va);
    }
    if (c.files.length > 1) {
      const count = document.createElement("span");
      count.className = "fcount";
      count.textContent = "× " + c.files.length;
      name.append(count);
    }

    const li = mkRow(
      name,
      status,
      c.files.some((m) => m.updateAvailable),
      "fcat" + (open ? " open" : ""),
    );
    li.dataset.cat = c.id;
    li.setAttribute("role", "button");
    li.setAttribute("aria-expanded", String(open));
    li.tabIndex = 0;
    li._pending = c.files.filter(
      (m) =>
        m.status !== "remove" &&
        (state.applyWrites.has(m.dest) || m.status === "update" || m.status === "install"),
    ).length;
    for (const f of c.files) bind(f.dest, li);
    for (const f of c.files) {
      const pathEl = document.createElement("span");
      pathEl.className = "fpath";
      pathEl.textContent = f.dest;
      const kid = mkRow(
        pathEl,
        f.status,
        Boolean(f.updateAvailable),
        open ? "fkid" : "fkid hidden",
      );
      kid.dataset.dest = f.dest;
      bind(f.dest, kid);
    }
  }

  ul.replaceChildren(frag);
  $("files-empty").style.display = v.files.length ? "none" : "flex";
  const yours = v.files.filter((f) => f.status === "modified" || f.status === "kept").length;
  $("files-count").textContent = filesCountText(v, yours);
}

function pickMainStatus(v: CheckView): StatusParts {
  if (state.launcherUpdate) return launcherStatusParts();
  if (state.gameRunning) return [t("status.ingame"), "ok", t("detail.ingame")];
  return statusFor(v);
}

export function resolvePrimaryMode(v: CheckView): PrimaryMode {
  if (state.launcherUpdate) return "updateLauncher";
  if (!v.gamePresent) return "downloadGame";
  if (v.primaryAction === "apply") return "apply";
  if (v.primaryAction === "manage") return "manage";
  if (v.canPlay) return "play";
  return "check";
}

export function applyCheck(v: CheckView): void {
  state.lastCheck = v;
  renderHeadVer();

  let [word, kind, detail] = pickMainStatus(v);
  if (state.justUpdated) {
    const f = document.createDocumentFragment();
    f.append(
      t("detail.justUpdated", { version: state.launcherVersion }) + " · ",
      detail instanceof Node ? detail : detail || "",
    );
    detail = f;
    state.justUpdated = false;
  }
  if (state.pendingNotice) {
    const f = document.createDocumentFragment();
    f.append(
      state.pendingNotice,
      detail ? " · " : "",
      detail instanceof Node ? detail : detail || "",
    );
    detail = f;
    state.pendingNotice = null;
  }
  if (v.userChanged > 0 && !state.launcherUpdate) {
    const f = document.createDocumentFragment();
    f.append(
      detail instanceof Node ? detail : detail || "",
      " · " + t("status.userChanged", { n: v.userChanged }),
    );
    detail = f;
  }
  setStatus(word, kind, detail);

  renderFiles(v.gamePresent ? v : { files: [], changes: 0 });

  const pl = $("game-path");
  pl.textContent = v.gameDir;
  pl.title = v.gameDir;

  $("btn-whatsnew").classList.remove("hidden");
  $("btn-customize").classList.toggle("hidden", !(v.options && v.options.length) || !v.gamePresent);

  state.primaryMode = resolvePrimaryMode(v);
  renderPrimary();
}

export function onError(e: unknown): void {
  const ce = asCmdError(e);
  const kind = ce ? ce.kind : null;
  const wordKey = (kind ? ERR_WORDS[kind] : undefined) ?? "status.error";
  const word = t(wordKey);
  if (kind === "tooOld" && ce?.schema) {
    setStatus(
      word,
      "error",
      t("err.tooOldSchema", { found: ce.schema.found, supported: ce.schema.supported }),
    );
    return;
  }
  const hintKey = kind ? ERR_HINTS[kind] : undefined;
  const hint = hintKey ? t(hintKey) + " · " : "";
  setStatus(word, "error", hint + errText(e));
}

export function toggleFileCat(id: string): void {
  if (state.busy || !state.filesShown) return;
  const open = !state.filesOpen.has(id);
  if (open) state.filesOpen.add(id);
  else state.filesOpen.delete(id);
  const cat = $("files").querySelector<HTMLElement>(`li.fcat[data-cat="${CSS.escape(id)}"]`);
  if (!cat) return;
  cat.classList.toggle("open", open);
  cat.setAttribute("aria-expanded", String(open));
  let el = cat.nextElementSibling;
  while (el && el.classList.contains("fkid")) {
    el.classList.toggle("hidden", !open);
    el = el.nextElementSibling;
  }
}
