import type { GvFileEntry, GvPageKind } from "../../types";
import { doApply, doCheck, doReplan } from "../../actions/check";
import { fmtBytes, showView } from "../../dom";
import { t } from "../../i18n/index";
import { confirmDialog } from "../../modals/confirm";
import { startGameRepair } from "../../modals/gd";
import { acquireBusy, gv, releaseBusy, state } from "../../state";
import { errText, invokeCommand } from "../../tauri";
import {
  gvBuild,
  gvCompute,
  gvDefaultPage,
  gvPagesPresent,
  gvRestorable,
  gvTally,
} from "./tree";
import {
  gvAutoOpen,
  gvMsg,
  gvRebuild,
  gvWorking,
  renderGvChrome,
  renderGvTabs,
} from "./view";

export async function withGvWorking(
  text: string,
  fn: () => Promise<void>,
): Promise<boolean> {
  const busy = acquireBusy();
  if (busy == null) return false;
  gvWorking(text);
  try {
    await fn();
    return true;
  } catch (e) {
    gvMsg(errText(e));
    return false;
  } finally {
    releaseBusy(busy);
    gvWorking(null);
  }
}

export async function gvApply(): Promise<void> {
  if (gv.working || !gv.data) return;
  const data = gv.data;
  const tally = gvTally();
  const byPath = new Map(data.files.map((f): [string, GvFileEntry] => [f.path, f]));
  const game: Array<string> = [];
  const phx: Array<string> = [];
  for (const p of gv.sel) {
    const f = byPath.get(p);
    if (!f || !gvRestorable(f)) continue;
    if (f.owner === "phoenix") phx.push(p);
    else game.push(p);
  }
  const keepGame = tally.keep.filter((f) => f.owner === "game").map((f) => f.path);
  const keepPhx = tally.keep.filter((f) => f.owner === "phoenix").map((f) => f.path);

  const foreign = Boolean(data.foreignBuild) && tally.restore > 0;
  const lines: Array<string> = [];
  if (foreign) lines.push(t("cf.foreignText", { n: tally.restore, version: data.version }));
  else if (tally.restore) {
    lines.push(t("cf.restoreText", { n: tally.restore, size: fmtBytes(tally.bytes) }));
  }
  if (tally.keep.length) lines.push(t("cf.restoreKeep", { keep: tally.keep.length }));

  let title: string;
  if (foreign) title = t("cf.foreignTitle");
  else if (tally.restore) title = t("cf.restoreTitle");
  else title = t("cf.keepTitle");

  const ok = await confirmDialog({
    title,
    text: lines.join("\n"),
    confirm: foreign ? t("cf.foreignConfirm") : t("gv.confirmGo"),
    danger: foreign,
    defaultCancel: !foreign && !tally.restore,
  });
  if (!ok) return;

  if (keepPhx.length || (keepGame.length && !game.length)) {
    const keptOk = await withGvWorking(t("gv.keeping"), async () => {
      if (keepPhx.length) await invokeCommand("phoenix_keep", { keep: keepPhx });
      if (keepGame.length && !game.length) {
        await invokeCommand("game_repair", { restore: [], keep: keepGame });
      }
    });
    if (!keptOk) return;
  }

  if (game.length) {
    startGameRepair(data, game, keepGame, phx);
    return;
  }
  if (phx.length) {
    showView("main");
    void doApply({ restore: phx });
    return;
  }
  showView("main");
  state.pendingNotice = t("gv.keptOnly", { n: tally.keep.length });
  void doCheck();
}

export async function gvDelete(): Promise<void> {
  if (gv.working || !gv.data) return;
  const paths = gvTally().del;
  if (!paths.length) return;
  const ok = await confirmDialog({
    title: t("cf.deleteTitle"),
    text: t("cf.deleteText", { n: paths.length }),
    confirm: t("cf.deleteConfirm"),
    danger: true,
  });
  if (!ok) return;

  let deletedCount = 0;
  const ran = await withGvWorking(t("gv.deleting", { n: paths.length }), async () => {
    const deleted = await invokeCommand("game_delete_extras", { paths });
    deletedCount = deleted.length;
    if (!gv.data) return;
    if (deleted.length > 0) {
      const gone = new Set(deleted.map((p) => p.toLowerCase()));
      gv.data.files = gv.data.files.filter((f) => !gone.has(f.lc));
      for (const p of gv.sel) {
        if (gone.has(p.toLowerCase())) gv.sel.delete(p);
      }
      gv.root = gvBuild(gv.data.files);
      if (gv.page == null || !gvPagesPresent().includes(gv.page)) {
        gv.page = gvDefaultPage();
      }
      renderGvTabs();
      renderGvChrome();
      gv.seen = new Set<GvPageKind>(gv.page ? [gv.page] : []);
      gvCompute(gv.root);
      gvAutoOpen();
      gvRebuild(true);
    }
    gvMsg(t("gv.deleted", { n: deleted.length }));
  });
  if (ran && deletedCount > 0 && state.lastCheck && !state.lastCheck.local) {
    void doReplan({ silentError: true });
  }
}

export async function gvBack(): Promise<void> {
  if (gv.working) return;
  const pending = gvTally().keep.filter((f) => f.state === "modified" || f.updateAvailable);
  if (!pending.length) {
    showView(gv.origin);
    return;
  }
  const ok = await confirmDialog({
    title: t("cf.keepTitle"),
    text: t("cf.keepText", { n: pending.length }),
    confirm: t("cf.keepConfirm"),
    cancel: t("cf.keepDiscard"),
    defaultCancel: true,
  });
  if (ok) {
    const game = pending.filter((f) => f.owner === "game").map((f) => f.path);
    const phx = pending.filter((f) => f.owner === "phoenix").map((f) => f.path);
    const keptOk = await withGvWorking(t("gv.keeping"), async () => {
      if (game.length) await invokeCommand("game_repair", { restore: [], keep: game });
      if (phx.length) await invokeCommand("phoenix_keep", { keep: phx });
    });
    if (!keptOk) return;
    if (phx.length) {
      if (gv.origin === "main") {
        state.pendingNotice = t("gv.keptOnly", { n: pending.length });
      }
      void doCheck();
    }
  }
  showView(gv.origin);
}

export async function gvUpdateApply(): Promise<void> {
  if (gv.working) return;
  const tally = gvTally();
  const keep = tally.keep.map((f) => f.path);
  const auto = (state.lastCheck ? state.lastCheck.files : [])
    .filter((f) => f.status === "update" || f.status === "install" || f.status === "remove")
    .map((f) => f.dest);

  if (keep.length) {
    const keptOk = await withGvWorking(t("gv.keeping"), async () => {
      await invokeCommand("phoenix_keep", { keep });
    });
    if (!keptOk) return;
  }
  showView("main");
  const picked = [...gv.sel];
  if (!auto.length && !picked.length && state.lastCheck?.installed) {
    if (keep.length) state.pendingNotice = t("gv.keptOnly", { n: keep.length });
    void doCheck();
    return;
  }
  void doApply({ overwrite: picked });
}
