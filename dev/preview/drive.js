window.addEventListener("load", () => {
  setTimeout(async () => {
    const P = window.__PHOENIX_PREVIEW__;
    if (!P) return;
    const h = decodeURIComponent((location.hash || "#main").slice(1));
    P.$("loader").style.display = "none";
    P.$("view-main").classList.add("revealed");
    const settle = document.createElement("style");
    settle.textContent =
      ".rise { opacity: 1 !important; transform: none !important; animation: none !important; }" +
      "*, *::before, *::after { transition: none !important; }";
    document.head.append(settle);
    P.suppressIdleStatus();

    const lang = new URLSearchParams(location.search).get("lang");
    if (lang) await P.switchLang(lang);

    try {
      const info = await P.invoke("launcher_info");
      P.state.launcherVersion = info.version;
    } catch {
    }
    await P.doCheck();

    if (h.startsWith("settings")) {
      await P.openSettings();
      const tab = h.split(":")[1] || "general";
      P.setSettingsTab(tab);
    } else if (h === "autoexec") {
      await P.openAutoexec();
    } else if (h === "setup") {
      P.showView("setup");
    } else if (h === "options") {
      P.renderOptions();
      P.showView("options");
    } else if (h === "sources") {
      P.showView("sources");
    } else if (h.startsWith("whatsnew")) {
      P.openWhatsNew();
      P.setWnTab(h.split(":")[1] || "phoenix");
    } else if (h === "confirm:restore2") {
      P.openFilesView({
        ...GV,
        files: GV.files.filter(
          (f) =>
            f.path === "game/dota/cfg/autoexec.cfg" || f.path === "game/core/pak01_dir.vpk",
        ),
      });
      P.gv.sel.clear();
      P.gv.sel.add("game/core/pak01_dir.vpk");
      P.gvRebuild();
      P.$("btn-gv-restore").click();
    } else if (h === "confirm:restore") {
      P.openFilesView({
        ...GV,
        files: GV.files.filter((f) => f.path === "game/dota/cfg/autoexec.cfg"),
      });
      P.gv.sel.clear();
      P.gvRebuild();
      P.$("btn-gv-restore").click();
    } else if (h === "confirm:keep") {
      void P.confirmDialog({
        title: P.t("cf.keepTitle"),
        text: P.t("cf.keepText", { n: 1 }),
        confirm: P.t("cf.keepConfirm"),
        cancel: P.t("cf.keepDiscard"),
        defaultCancel: true,
      });
    } else if (h === "confirm") {
      P.$("btn-uninstall").click();
    } else if (h === "verify" || h === "verify:stopping") {
      await P.openSettings();
      P.setSettingsTab("files");
      void P.doGameVerify("settings");
      P.$("vf-line1").textContent = P.t("gv.progress", { i: 1342, n: 4635 });
      P.$("vf-line2").textContent = P.t("gv.progressBytes", {
        item: "game/dota/pak01_dir.vpk",
        done: "240 MB",
        total: "340 MB",
      });
      if (h.endsWith("stopping")) P.$("btn-vf-stop").click();
    } else if (h.startsWith("files")) {
      const mode = h.split(":")[1];
      P.openFilesView(
        mode === "onlyextras"
          ? { ...GV, files: GV.files.filter((f) => f.owner === "extra") }
          : GV,
      );
      if (mode === "open") {
        for (const n of P.gv.root.kids.values()) n.open = true;
        const dota = [...P.gv.root.kids.values()][0];
        if (dota) for (const k of dota.kids.values()) k.open = true;
        P.gvRebuild();
      } else if (mode === "extras" || mode === "doomed") {
        P.gvGoPage("extra");
        for (const n of P.gv.root.kids.values()) n.open = true;
        const dota = [...P.gv.root.kids.values()][0];
        if (dota) for (const k of dota.kids.values()) k.open = true;
        if (mode === "doomed") {
          for (const f of GV.files) if (f.owner === "extra") P.gv.sel.add(f.path);
        }
        P.gvRebuild();
      } else if (mode === "modified") {
        P.gvGoPage("modified");
        for (const n of P.gv.root.kids.values()) n.open = true;
        const dota = [...P.gv.root.kids.values()][0];
        if (dota) for (const k of dota.kids.values()) k.open = true;
        P.gvRebuild();
      } else if (mode === "kept") {
        P.gvGoPage("kept");
        for (const n of P.gv.root.kids.values()) n.open = true;
        P.gvRebuild();
      } else if (mode === "onlyextras") {
        for (const n of P.gv.root.kids.values()) n.open = true;
        P.gvRebuild();
      } else if (mode === "filter") {
        P.$("gv-filter").value = "panorama";
        P.gv.filter = "panorama";
        P.gvRebuild();
      }
    } else if (h === "main:open") {
      for (const id of ["__core", "gfx", "tree:/1"]) P.state.filesOpen.add(id);
      if (P.state.filesShown) P.renderFiles(P.state.filesShown);
    } else if (h === "yours") {
      const yours = await P.invoke("your_files");
      P.openFilesView(yours, "settings", "yours");
      for (const n of P.gv.root.kids.values()) n.open = true;
      P.gvRebuild();
    } else if (h === "manage") {
      P.applyCheck({
        ...CHECK,
        changes: 0,
        userChanged: 2,
        primaryAction: "manage",
        canPlay: true,
        files: CHECK.files.filter((f) => f.status === "modified" || f.status === "kept"),
      });
    } else if (h === "update") {
      P.openUpdateMenu(CHECK);
      for (const n of P.gv.root.kids.values()) n.open = true;
      P.gvRebuild();
    } else if (h === "nogame") {
      P.applyCheck({
        ...CHECK,
        gamePresent: false,
        pendingBaseBytes: 5.2 * P.GB,
        installed: false,
        changes: 0,
        files: [],
        options: [],
        canPlay: false,
        canUninstall: false,
      });
    } else if (h === "gd:run") {
      P.$("gd-title").textContent = P.t("gd.title");
      P.$("gd-modal").classList.remove("hidden");
      P.gdStage("run");
      P.gd.perFile = new Map();
      P.gd.sum = 2.9 * P.GB;
      P.gd.bytes = 7.92 * P.GB;
      P.gd.samples = [{ t: performance.now() - 20000, b: 2.4 * P.GB }];
      P.gd.rateText = "";
      P.gd.etaText = "";
      P.gd.paceAt = 0;
      P.onGdProgress({
        payload: {
          op: "game",
          phase: "fetch",
          item: "b002-txt-736453e4cf3c.phxb",
          current: 12,
          total: 146,
          bytesDone: 12 * 1024 * 1024,
          bytesTotal: 200 * 1024 * 1024,
          done: false,
        },
      });
    } else if (h.startsWith("dest")) {
      const mode = h.split(":")[1];
      const view = {
        prefix: "D:\\Games\\",
        path: "D:\\Games\\dota2_688f",
        nameError: null,
        badBase: false,
        defaultName: "dota2_688f",
        occupied: false,
        baseOccupied: false,
        foreignEntries: 0,
      };
      await P.gdDestOpen(null, "D:\\Games", "download");
      if (mode === "flat") {
        P.gdDest.nest = false;
        P.gdDestRender({ ...view, prefix: "D:\\Games", path: "D:\\Games", foreignEntries: 12 });
      } else if (mode === "warn") {
        P.gdDestRender({ ...view, baseOccupied: true });
      } else if (mode === "bad") {
        P.$("gd-path-name").value = "dota:2";
        P.gdDest.name = "dota:2";
        P.gdDestRender({ ...view, path: null, nameError: "chars" });
      } else if (mode === "long") {
        const base = "D:\\SteamLibrary\\steamapps\\common\\dota 2 beta\\downloads";
        P.gdDestRender({ ...view, prefix: base + "\\", path: base + "\\dota2_688f" });
      }
    } else if (h === "gd" || h === "gd:resume") {
      P.$("gd-title").textContent = P.t("gd.title");
      const dir = "D:\\Games\\Dota 2 6.88";
      P.$("gd-summary").textContent =
        h === "gd:resume"
          ? P.t("gd.confirmResume", { have: "3.2", gb: "7.9", disk: "14.8", dir })
          : P.t("gd.confirm", { gb: "7.9", disk: "14.8", n: 4635, dir });
      P.$("btn-gd-go").textContent = P.t("btn.download");
      P.$("gd-modal").classList.remove("hidden");
      P.gdStage("confirm");
    } else if (h.startsWith("move")) {
      const mode = h.split(":")[1];
      const view = {
        prefix: "D:\\Games\\",
        path: "D:\\Games\\fresh-game",
        nameError: null,
        badBase: false,
        issue: null,
        defaultName: "fresh-game",
        baseEmpty: false,
        sameVolume: false,
      };
      if (mode === "confirm") {
        P.$("gd-title").textContent = P.t("mv.title");
        P.$("gd-summary").textContent = [
          P.t("mv.confirm", { gb: "14.8", n: 4815, dir: "D:\\Games\\fresh-game" }),
          P.t("mv.otherDrive"),
        ].join("\n");
        P.$("btn-gd-go").textContent = P.t("btn.moveGo");
        P.$("gd-pristine").hidden = true;
        P.$("gd-modal").classList.remove("hidden");
        P.gdStage("confirm");
      } else if (mode === "run") {
        P.$("gd-title").textContent = P.t("mv.title");
        P.$("gd-modal").classList.remove("hidden");
        P.gdStage("run");
        P.gd.samples = [{ t: performance.now() - 20000, b: 2.4 * P.GB }];
        P.gd.rateText = "";
        P.gd.etaText = "";
        P.gd.paceAt = 0;
        P.onGdProgress({
          payload: {
            op: "move",
            phase: "copy",
            item: "game/dota/pak01_012.vpk",
            current: 40,
            total: 4815,
            bytesDone: 5.1 * P.GB,
            bytesTotal: 14.8 * P.GB,
            done: false,
          },
        });
      } else if (mode === "exe") {
        P.gdNotice(P.t("mv.title"), P.t("mv.exeInside"));
      } else {
        await P.gdDestOpen(null, "D:\\Games", "move");
        if (mode === "bad") P.gdDestRender({ ...view, path: null, issue: "notEmpty" });
        if (mode === "same") P.gdDestRender({ ...view, sameVolume: true });
      }
    }

    if (new URLSearchParams(location.search).has("measure")) {
      const box = document.createElement("pre");
      box.id = "measure";
      const rect = (sel) => {
        const el = document.querySelector(sel);
        if (!el) return sel + ": absent";
        const r = el.getBoundingClientRect();
        return (
          sel +
          ": L=" +
          r.left.toFixed(1) +
          " R=" +
          r.right.toFixed(1) +
          " W=" +
          r.width.toFixed(1)
        );
      };
      box.textContent = [
        "root-font-size: " + getComputedStyle(document.documentElement).fontSize,
        rect(".app"),
        rect("#gv-summary"),
        rect(".gv-legend"),
        rect("#gv-area"),
        rect("#gv-list"),
        rect(".gv-row"),
        rect(".gv-row .gv-twist"),
        rect(".gv-row .gv-count"),
        rect("#gv-total"),
      ].join("\n");
      document.body.append(box);
    }
  }, 900);
});
