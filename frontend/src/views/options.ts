import type { SelectionValue } from "../types";
import { doReplan } from "../actions/check";
import { $, setMsgPlate } from "../dom";
import { mlabel } from "../i18n/index";
import { state } from "../state";
import { errText, invokeCommand } from "../tauri";

let selChain: Promise<void> = Promise.resolve();
let selPending = 0;
const pendingOpts = new Map<string, SelectionValue>();

export function setOptsMsg(text: string | null): void {
  setMsgPlate("opts-msg", text);
}

export function queueSelection(id: string, value: SelectionValue): void {
  selPending++;
  pendingOpts.set(id, value);
  selChain = selChain.then(async () => {
    try {
      if (state.busy) {
        if (pendingOpts.get(id) === value) pendingOpts.delete(id);
        renderOptions();
        return;
      }
      await invokeCommand("set_selection", { id, value });
      const opt = state.lastCheck?.options.find((x) => x.id === id);
      if (opt) opt.value = value;
      setOptsMsg(null);
      await doReplan({ silentError: true });
    } catch (e) {
      if (pendingOpts.get(id) === value) pendingOpts.delete(id);
      renderOptions();
      setOptsMsg(errText(e));
    } finally {
      selPending--;
      if (selPending === 0) pendingOpts.clear();
    }
  });
}

export function renderOptions(): void {
  const wrap = $("opts");
  wrap.replaceChildren();
  for (const o of state.lastCheck?.options ?? []) {
    const optId = o.id;
    const currentVal = pendingOpts.has(optId) ? pendingOpts.get(optId)! : o.value;
    const g = document.createElement("div");
    g.className = "opt-group";

    const head = document.createElement("div");
    head.className = "opt-head";
    const title = document.createElement("span");
    title.className = "opt-title";
    title.textContent = mlabel(o.label);
    head.append(title);

    if (o.kind === "toggle") {
      const sw = document.createElement("button");
      sw.className = "switch" + (currentVal === true ? " on" : "");
      sw.setAttribute("role", "switch");
      sw.setAttribute("aria-checked", String(currentVal === true));
      sw.addEventListener("click", () => {
        if (state.busy) return;
        const cur = state.lastCheck?.options.find((x) => x.id === optId);
        if (!cur) return;
        const curVal = pendingOpts.has(optId) ? pendingOpts.get(optId)! : cur.value;
        const next = curVal !== true;
        sw.classList.toggle("on", next);
        sw.setAttribute("aria-checked", String(next));
        queueSelection(optId, next);
      });
      head.append(sw);
    }
    g.append(head);

    if (o.description) {
      const d = document.createElement("div");
      d.className = "hint";
      d.textContent = mlabel(o.description);
      g.append(d);
    }

    if (o.kind === "choice") {
      const list = document.createElement("div");
      list.className = "opt-variants";
      for (const v of o.variants) {
        const row = document.createElement("button");
        row.className = "variant" + (currentVal === v.id ? " active" : "");
        const dot = document.createElement("span");
        dot.className = "radio";
        const lb = document.createElement("span");
        lb.textContent = mlabel(v.label);
        row.append(dot, lb);
        row.addEventListener("click", () => {
          if (state.busy) return;
          const cur = state.lastCheck?.options.find((x) => x.id === optId);
          if (!cur) return;
          const curVal = pendingOpts.has(optId) ? pendingOpts.get(optId)! : cur.value;
          if (curVal === v.id) return;
          for (const r of list.children) r.classList.toggle("active", r === row);
          queueSelection(optId, v.id);
        });
        list.append(row);
      }
      g.append(list);
    }

    wrap.append(g);
  }
}
