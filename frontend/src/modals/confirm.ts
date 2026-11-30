import type { ConfirmOptions } from "../types";
import { $ } from "../dom";
import { t } from "../i18n/index";

let cfResolve: ((value: boolean) => void) | null = null;

export function confirmDialog({
  title,
  text,
  confirm,
  cancel,
  danger,
  defaultCancel,
}: ConfirmOptions): Promise<boolean> {
  if (cfResolve) {
    const prev = cfResolve;
    cfResolve = null;
    prev(false);
  }
  $("cf-title").textContent = title;
  $("cf-text").textContent = text;
  $("btn-cf-ok").textContent = confirm;
  $("btn-cf-cancel").textContent = cancel || t("btn.cancel");
  $("btn-cf-ok").classList.toggle("danger", Boolean(danger));
  const modal = $("cf-modal");
  modal.classList.remove("hidden");
  modal.inert = false;
  const focusBtn = defaultCancel ? $("btn-cf-cancel") : $("btn-cf-ok");
  focusBtn.focus();
  return new Promise((resolve) => {
    cfResolve = resolve;
  });
}

export function settleConfirm(v: boolean): void {
  if ($("cf-modal").classList.contains("hidden")) return;
  $("cf-modal").classList.add("hidden");
  const r = cfResolve;
  cfResolve = null;
  if (r) r(v);
}
