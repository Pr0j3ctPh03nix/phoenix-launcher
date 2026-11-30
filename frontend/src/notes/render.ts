import { escHtml } from "../dom";
import { NOTE_SECTIONS, NOTE_SECTION_ALIASES } from "./sections";

interface NoteSegment {
  rank: number;
  html: string;
}

function renderInline(input: string): string {
  let s = escHtml(input);
  const codes: Array<string> = [];
  s = s.replace(/`([^`]+)`/g, (_match, code: string) => {
    codes.push(code);
    return `\x00${codes.length - 1}\x00`;
  });
  s = s.replace(/\[([^\]]+)\]\(([^)\s]+)\)/g, (_match, txt: string, url: string) =>
    /^https?:\/\//i.test(url) ? `<a href="#" data-url="${url}">${txt}</a>` : txt,
  );
  s = s.replace(/\*\*(.+?)\*\*/g, "<strong>$1</strong>");
  s = s.replace(/(^|[^*])\*([^*\n]+)\*/g, "$1<em>$2</em>");
  return s.replace(/\x00(\d+)\x00/g, (_match, idx: string) => `<code>${codes[Number(idx)]}</code>`);
}

export function renderNotes(md: string): string {
  const segs: Array<NoteSegment> = [{ rank: -1, html: "" }];
  let cur = segs[0];
  const ctx: { items: Array<string> | null; listTag: "ul" | "ol"; para: string | null } = {
    items: null,
    listTag: "ul",
    para: null,
  };
  let fence: Array<string> | null = null;

  const flushList = (): void => {
    if (ctx.items) {
      cur.html += `<${ctx.listTag}>${ctx.items.map((item) => `<li>${renderInline(item)}</li>`).join("")}</${ctx.listTag}>`;
      ctx.items = null;
    }
  };
  const flushPara = (): void => {
    if (ctx.para != null) {
      cur.html += `<p>${renderInline(ctx.para)}</p>`;
      ctx.para = null;
    }
  };
  const flushAll = (): void => {
    flushList();
    flushPara();
  };
  const openList = (tag: "ul" | "ol"): Array<string> => {
    if (!ctx.items || ctx.listTag !== tag) {
      flushList();
      ctx.items = [];
      ctx.listTag = tag;
    }
    return ctx.items;
  };

  for (const raw of md.split(/\r?\n/)) {
    if (fence !== null) {
      if (/^```/.test(raw.trim())) {
        cur.html += `<pre><code>${escHtml(fence.join("\n"))}</code></pre>`;
        fence = null;
      } else {
        fence.push(raw);
      }
      continue;
    }
    const line = raw.trim();
    if (/^```/.test(line)) {
      flushAll();
      fence = [];
      continue;
    }
    if (!line) {
      flushAll();
      continue;
    }
    const headingMatch = line.match(/^#{1,6}\s+(.*)$/);
    if (headingMatch) {
      flushAll();
      const aliasKey = NOTE_SECTION_ALIASES[headingMatch[1].trim().toLowerCase()];
      const sec = aliasKey ? NOTE_SECTIONS[aliasKey] : undefined;
      cur = { rank: sec ? sec.rank : 3, html: "" };
      segs.push(cur);
      cur.html += sec
        ? `<h4 class="sec ${sec.cls}"><svg class="sec-ic" viewBox="0 0 12 12" aria-hidden="true"><path d="${sec.iconPath}"/></svg>${renderInline(headingMatch[1])}</h4>`
        : `<h4>${renderInline(headingMatch[1])}</h4>`;
      continue;
    }
    const ulMatch = line.match(/^[-*]\s+(.*)$/);
    if (ulMatch) {
      flushPara();
      openList("ul").push(ulMatch[1]);
      continue;
    }
    const olMatch = line.match(/^\d+[.)]\s+(.*)$/);
    if (olMatch) {
      flushPara();
      openList("ol").push(olMatch[1]);
      continue;
    }
    if (ctx.items && ctx.items.length > 0) {
      ctx.items[ctx.items.length - 1] += " " + line;
    } else {
      ctx.para = ctx.para == null ? line : ctx.para + " " + line;
    }
  }
  if (fence !== null) {
    cur.html += `<pre><code>${escHtml(fence.join("\n"))}</code></pre>`;
  }
  flushAll();
  return segs
    .sort((a, b) => a.rank - b.rank)
    .map((s) => s.html)
    .join("");
}
