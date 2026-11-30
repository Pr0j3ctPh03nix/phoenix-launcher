import type { SelectionValue } from "../types";
import { doReplan } from "../actions/check";
import { $, setMsgPlate } from "../dom";
import { mlabel } from "../i18n/index";
import { state } from "../state";
import { errText, invokeCommand } from "../tauri";

let selChain: Promise<void> = Promise.resolve();

export function setOptsMsg(text: string | null): void {
  setMsgPlate("opts-msg", text);
}

export function queueSelection(
  id: string,
  value: SelectionValue,
  revert?: () => void,
): void {
  selChain = selChain.then(async () => {
    try {
      await invokeCommand("set_selection", { id, value });
      setOptsMsg(null);
      await doReplan();
    } catch (e) {
      revert?.();
      setOptsMsg(errText(e));
    }
  });
}

export function renderOptions(): void {
  const wrap = $("opts");
  wrap.replaceChildren();
  for (const o of state.lastCheck?.options ?? []) {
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
      sw.className = "switch" + (o.value === true ? " on" : "");
      sw.setAttribute("role", "switch");
      sw.setAttribute("aria-checked", String(o.value === true));
      sw.addEventListener("click", () => {
        if (state.busy) return;
        const was = o.value === true;
        const next = !was;
        o.value = next;
        sw.classList.toggle("on", next);
        sw.setAttribute("aria-checked", String(next));
        queueSelection(o.id, next, () => {
          o.value = was;
          sw.classList.toggle("on", was);
          sw.setAttribute("aria-checked", String(was));
        });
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
        row.className = "variant" + (o.value === v.id ? " active" : "");
        const dot = document.createElement("span");
        dot.className = "radio";
        const lb = document.createElement("span");
        lb.textContent = mlabel(v.label);
        row.append(dot, lb);
        row.addEventListener("click", () => {
          if (state.busy || o.value === v.id) return;
          const was = o.value;
          o.value = v.id;
          for (const r of list.children) r.classList.toggle("active", r === row);
          queueSelection(o.id, v.id, () => {
            o.value = was;
            for (const [i, r] of [...list.children].entries()) {
              r.classList.toggle("active", o.variants[i]?.id === was);
            }
          });
        });
        list.append(row);
      }
      g.append(list);
    }

    wrap.append(g);
  }
}
