import type { Lang, WireLabel } from "../types";
import { EN } from "./en";
import { RU } from "./ru";

export type I18nKey = keyof typeof EN;
export type I18nVars = Record<string, string | number>;

const I18N: Record<Lang, Record<I18nKey, string>> = {
  en: EN,
  ru: RU,
};

let currentLang: Lang = "en";

export function getLang(): Lang {
  return currentLang;
}

export function detectLang(): Lang {
  return (navigator.language || "").toLowerCase().startsWith("ru") ? "ru" : "en";
}

export function setLang(l: string): void {
  currentLang = l === "ru" ? "ru" : "en";
  document.documentElement.lang = currentLang;
}

function interpolate(template: string, vars?: I18nVars): string {
  if (!vars) return template;
  let out = template;
  for (const [k, v] of Object.entries(vars)) {
    out = out.replaceAll(`{${k}}`, String(v));
  }
  return out;
}

export function t(key: I18nKey, vars?: I18nVars): string {
  const s = I18N[currentLang][key] ?? EN[key] ?? key;
  return interpolate(s, vars);
}

export function tDynamic(key: string, vars?: I18nVars): string {
  const activeTable: Record<string, string> = I18N[currentLang];
  const fallbackTable: Record<string, string> = EN;
  const s = activeTable[key] ?? fallbackTable[key] ?? key;
  return interpolate(s, vars);
}

export function mlabel(v: WireLabel | null | undefined): string {
  if (v == null) return "";
  if (typeof v === "string") return v;
  return v[currentLang] ?? v.en ?? Object.values(v)[0] ?? "";
}

export function inlineCode(s: string): DocumentFragment | null {
  const parts = s.split("`");
  if (parts.length < 3 || parts.length % 2 === 0) return null;
  const frag = document.createDocumentFragment();
  parts.forEach((p, i) => {
    if (i % 2 === 1) {
      const c = document.createElement("code");
      c.textContent = p;
      frag.append(c);
    } else if (p) {
      frag.append(document.createTextNode(p));
    }
  });
  return frag;
}

export function applyStatic(): void {
  for (const el of document.querySelectorAll<HTMLElement>("[data-i18n]")) {
    const key = el.dataset.i18n;
    if (!key) continue;
    const s = tDynamic(key);
    const frag = inlineCode(s);
    if (frag) el.replaceChildren(frag);
    else el.textContent = s;
  }
  for (const el of document.querySelectorAll<HTMLInputElement>("[data-i18n-ph]")) {
    const key = el.dataset.i18nPh;
    if (key) el.placeholder = tDynamic(key);
  }
  for (const el of document.querySelectorAll<HTMLElement>("[data-i18n-title]")) {
    const key = el.dataset.i18nTitle;
    if (!key) continue;
    const s = tDynamic(key);
    el.title = s;
    el.setAttribute("aria-label", s);
  }
}
