import fs from "node:fs";
import path from "node:path";

const root = path.resolve(import.meta.dir, "..");
const frontendDir = path.join(root, "frontend");
const outDir = path.join(root, "dist");
const previewEnabled = process.env.PHOENIX_PREVIEW === "1";

function minifyCss(css: string): string {
  const strings: Array<string> = [];
  let out = css.replace(/"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|\/\*[\s\S]*?\*\//g, (m) => {
    if (m.startsWith("/*")) return "";
    strings.push(m);
    return `\x00${strings.length - 1}\x00`;
  });
  out = out
    .replace(/\s+/g, " ")
    .replace(/\s*([{};,])\s*/g, "$1")
    .replace(/:\s+/g, ":")
    .replace(/;}/g, "}")
    .trim();
  return out.replace(/\x00(\d+)\x00/g, (_m, i: string) => strings[Number(i)]);
}

fs.rmSync(outDir, { recursive: true, force: true });
fs.mkdirSync(outDir, { recursive: true });

const result = await Bun.build({
  entrypoints: [path.join(frontendDir, "src", "main.ts")],
  outdir: outDir,
  target: "browser",
  format: "iife",
  naming: "app.js",
  minify: true,
  sourcemap: "none",
  define: {
    __PHOENIX_PREVIEW_ENABLED__: JSON.stringify(previewEnabled),
  },
});

if (!result.success) {
  for (const log of result.logs) {
    console.error(log);
  }
  throw new Error("Frontend bundle build failed");
}

const html = fs
  .readFileSync(path.join(frontendDir, "index.html"), "utf8")
  .replace(/<!--[\s\S]*?-->/g, "")
  .replace(/^\s*\r?\n/gm, "");
fs.writeFileSync(path.join(outDir, "index.html"), html, "utf8");

const css = minifyCss(fs.readFileSync(path.join(frontendDir, "style.css"), "utf8"));
fs.writeFileSync(path.join(outDir, "style.css"), css, "utf8");

fs.cpSync(path.join(frontendDir, "fonts"), path.join(outDir, "fonts"), { recursive: true });
