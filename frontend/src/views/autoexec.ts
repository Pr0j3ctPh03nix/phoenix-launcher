import { $, escHtml, setMsgPlate, showView } from "../dom";
import { t } from "../i18n/index";
import { confirmDialog } from "../modals/confirm";
import { state } from "../state";
import { errText, invokeCommand } from "../tauri";

export function setAeMsg(text: string | null): void {
  setMsgPlate("ae-msg", text);
}

export function setAeDirty(d: boolean): void {
  state.aeDirty = d;
  $("ae-dirty").classList.toggle("hidden", !d);
}

export function aeSetsPinned(code: string): boolean {
  return code.split(";").some((s) => {
    const tok = s.trim().split(/\s+/)[0]?.replace(/^"+|"+$/g, "").toLowerCase();
    return tok ? state.aePinned.includes(tok) : false;
  });
}

export function hlAutoexec(text: string): { html: string; pins: number } {
  let pins = 0;
  const lines = text.split(/\r?\n/).map((line) => {
    let ci = -1;
    let quoted = false;
    for (let i = 0; i < line.length - 1; i++) {
      if (line[i] === '"') quoted = !quoted;
      else if (!quoted && line[i] === "/" && line[i + 1] === "/") {
        ci = i;
        break;
      }
    }
    const code = ci >= 0 ? line.slice(0, ci) : line;
    const com = ci >= 0 ? `<span class="hl-com">${escHtml(line.slice(ci))}</span>` : "";
    const m = code.match(/^(\s*)(\S*)([\s\S]*)$/);
    let html = m ? m[1] : "";
    if (m && m[2]) html += `<span class="hl-cmd">${escHtml(m[2])}</span>`;
    if (m && m[3]) {
      for (const part of m[3].matchAll(/("[^"]*"?)|([^"]+)/g)) {
        if (part[1]) html += `<span class="hl-str">${escHtml(part[1])}</span>`;
        else if (part[2]) html += escHtml(part[2]);
      }
    }
    if (aeSetsPinned(code)) {
      pins++;
      return `<span class="hl-pin">${html + com}</span>`;
    }
    return html + com;
  });
  return { html: lines.join("\n") + "\n", pins };
}

export function refreshAeHl(): void {
  const ta = $<HTMLTextAreaElement>("ae-text");
  const hl = $("ae-hl");
  const { html, pins } = hlAutoexec(ta.value);
  hl.innerHTML = html;
  hl.scrollTop = ta.scrollTop;
  hl.scrollLeft = ta.scrollLeft;
  const note = $("ae-pin-note");
  note.hidden = pins === 0;
  if (pins) note.textContent = t("ae.pinned", { names: state.aePinned.join(", ") });
}

export async function openAutoexec(): Promise<void> {
  let msg: string | null = null;
  let readOnly = false;
  state.aePinned = [];
  const ta = $<HTMLTextAreaElement>("ae-text");
  try {
    const r = await invokeCommand("read_autoexec");
    ta.value = r.content;
    state.aePinned = r.pinned || [];
    if (r.lossy) {
      readOnly = true;
      msg = t("ae.lossy");
    }
  } catch (e) {
    ta.value = "";
    readOnly = true;
    msg = errText(e);
  }
  state.aeReadOnly = readOnly;
  ta.readOnly = readOnly;
  $<HTMLButtonElement>("btn-ae-save").disabled = readOnly;
  refreshAeHl();
  setAeDirty(false);
  setAeMsg(msg);
  showView("autoexec");
}

export async function saveAutoexec(): Promise<void> {
  if (state.aeReadOnly) return;
  try {
    await invokeCommand("save_autoexec", { content: $<HTMLTextAreaElement>("ae-text").value });
    setAeDirty(false);
    setAeMsg(null);
    showView("settings");
  } catch (e) {
    setAeMsg(errText(e));
  }
}

export async function maybeCloseAutoexec(): Promise<void> {
  if (state.aeDirty) {
    const ok = await confirmDialog({
      title: t("cf.discardTitle"),
      text: t("cf.discardText"),
      confirm: t("cf.discardConfirm"),
    });
    if (!ok) return;
    setAeDirty(false);
  }
  showView("settings");
}
